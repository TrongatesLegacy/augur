//! Auto betting: when to bet on a call by itself, the one-bet-per-fight record that makes sure it never bets twice,
//! how it knows the bet landed (Kick's chat), and which of your bets it placed.
//!
//! The rules that keep it safe:
//! - a fight is claimed (a row in `auto_bets`, one per call) before anything is sent, so a crash, a restart or a
//!   second look at the same fight can never send again;
//! - nothing is ever retried: a send that can't be confirmed is marked unconfirmed, not sent again;
//! - it stands down when you've bet on the fight yourself (your own bet command in chat, or in your picks list).

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::kick::{self, Line};
use crate::site::Pick;
use crate::stake::{self, Stake, StakeSettings};

/// Settings › Auto bet. Kept on each computer (not synced): only one computer should bet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoBetSettings {
    /// shows the stream's chat on Live and lets auto betting be armed (arming lasts until Augur quits)
    pub enabled: bool,
    /// the stream's Kick channel
    pub channel: String,
    /// type the bets into your own channel's chat instead: everything runs but no bet is placed
    pub test_mode: bool,
    /// sit out calls under this chance
    pub min_chance: f64,
    pub max_bets_per_day: u32,
    pub max_credits_per_day: u64,
    /// bet on a call made while some stats are still hidden (they show only at the bell, after picks close) from this
    /// chance up, at the default stake (None: never)
    pub hidden_stats_from: Option<f64>,
    /// the call must stay the same this long before betting (it can change while picks are open)
    pub hold_secs: u64,
    /// the countdown on Live, with Cancel, before the bet goes in
    pub countdown_secs: u64,
    /// never bet later than this after picks opened, so a slow call doesn't miss the lock
    pub latest_secs: u64,
    /// arm it each time Augur starts (once it can: signed in, a channel set, no other computer betting), instead of
    /// on Live or from the tray each session
    pub arm_at_start: bool,
    /// watch the stream (logged out) for the stats the site hides until the bell, and call those fights on them
    pub read_stream: bool,
    /// after a bet is confirmed, call the fight's length against the bot's line (`!t u` / `!t o`): a right call
    /// doubles the bet's fixed-rate profit, a wrong one halves it, and a lost bet pays nothing either way
    pub time_call: bool,
    pub time_side: TimeSide,
    /// also on bets whose reply offers the time call "for a bigger fixed rate" (those with a pool share), whose
    /// rules the bot doesn't spell out
    pub time_on_pool_bets: bool,
    /// seconds to wait on top of the chat's slow mode before the time call
    pub time_gap_secs: u64,
    /// the wait when Kick can't be asked about slow mode
    pub time_unknown_gap_secs: u64,
    /// no time call later than this after picks opened
    pub time_latest_secs: u64,
}

impl AutoBetSettings {
    /// The chances a call is held to: the lowest chance, and the one for hidden stats when that's set.
    pub fn bars(&self) -> Vec<f64> {
        std::iter::once(self.min_chance).chain(self.hidden_stats_from).collect()
    }
}

/// The credits a day auto bet stakes at most, by default: 40 bets (the bets-a-day limit) at the 5,000 max, so the
/// count decides first. It was 100,000 until auto bet staked 91,500 on 29 Nov 2026, about 18 bets at the max.
pub const MAX_CREDITS_PER_DAY: u64 = 200_000;
/// The default before that: a copy still at it hasn't chosen it, so it moves to the new one (`settings::load`).
pub const OLD_MAX_CREDITS_PER_DAY: u64 = 100_000;

impl Default for AutoBetSettings {
    fn default() -> Self {
        AutoBetSettings {
            enabled: false,
            channel: String::new(),
            test_mode: true,
            min_chance: 0.65,
            max_bets_per_day: 40,
            max_credits_per_day: MAX_CREDITS_PER_DAY,
            // the guess runs about 8 points high (calls at 80%+ fell from 89% to 81% once the stats showed), so the bar
            // sits 10 above the usual minimum
            hidden_stats_from: Some(0.75),
            hold_secs: 10,
            countdown_secs: 5,
            // picks stay open about five minutes (the median of the calls seen open and close): four still beats the
            // lock, where three gave up on calls that were ready with two minutes to go
            latest_secs: 240,
            arm_at_start: false,
            read_stream: true,
            time_call: true,
            time_side: TimeSide::Auto,
            time_on_pool_bets: true,
            time_gap_secs: 2,
            time_unknown_gap_secs: 6,
            // picks stay open about five minutes: half a minute short of that
            time_latest_secs: 270,
        }
    }
}

/// What auto betting does about the call that's up, right now.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// not yet, or not this call as it stands (it may still change while picks are open): why, as Live says it now,
    /// and as the record says it if the fight goes before it's bet on
    Wait { now: String, was: String },
    /// never on this fight: why (recorded, so it isn't looked at again)
    Skip(String),
    /// start the countdown
    Go,
}

/// The call that's up, as auto betting sees it.
#[derive(Clone, Debug, Default)]
pub struct Moment {
    pub picks_open: bool,
    pub prob: f64,
    /// the stake Augur suggests (0: sit it out)
    pub amount: u64,
    /// some stats were hidden when the call was made
    pub estimated: bool,
    /// how long the call has stayed the same, and how long picks have been open (ms)
    pub held_ms: u64,
    pub open_ms: u64,
    /// today's auto bets so far: how many, and how many credits
    pub today: (u32, u64),
    pub signed_in: bool,
    /// you've bet on this fight yourself
    pub already_bet: bool,
    /// the stream is being read for the stats the site hides, and may still show them
    pub stream_pending: bool,
}

/// How long before the latest time to bet auto betting stops waiting for the stream and goes by the hidden-stats rule
/// (the streamer can be opening eggs or the like while picks are open, so the stats can come late or not at all).
pub const STREAM_FALLBACK_MS: u64 = 30_000;

pub fn decide(s: &AutoBetSettings, m: &Moment) -> Decision {
    if m.already_bet {
        return Decision::Skip("you bet on it yourself".into());
    }
    if !m.signed_in {
        return Decision::Skip("signed out of Kick".into());
    }
    let waiting = waiting_on(s, m);
    if m.open_ms > s.latest_secs * 1000 {
        // lead with what held it up: "too late" alone reads as a missed bet even when the call never qualified
        return Decision::Skip(match waiting {
            Some((_, was)) => format!("{was} {}s into picks, too late to bet", s.latest_secs),
            None => format!("too late: picks had been open over {}s", s.latest_secs),
        });
    }
    if m.today.0 >= s.max_bets_per_day || m.today.1 + m.amount > s.max_credits_per_day {
        return Decision::Skip("today's auto bet limit".into());
    }
    waiting.map_or(Decision::Go, |(now, was)| Decision::Wait { now, was })
}

/// The stake auto betting puts on a call: Staking's suggestion, but no more than the default bet while some stats are
/// hidden, since the guess can be wrong.
pub fn stake_for(stake: &Stake, pick: &str, estimated: bool, s: &StakeSettings) -> Stake {
    if !estimated || stake.amount <= s.default_bet {
        return stake.clone();
    }
    Stake {
        amount: s.default_bet,
        command: stake::command(pick, s.default_bet, s),
        why: "Default bet: some stats are hidden".into(),
        edge: stake.edge,
    }
}

/// How a fight auto betting was still waiting on went without a bet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ended {
    PicksClosed,
    NextFight,
    /// the site stopped showing it before picks were seen to close
    Gone,
}

/// The skip's reason: what it was waiting for, then how the fight went ("… when picks closed").
pub fn sat_out(was: &str, ended: Ended) -> String {
    let how = match ended {
        Ended::PicksClosed => "picks closed",
        Ended::NextFight => "the next fight came up",
        Ended::Gone => "the fight left the site",
    };
    format!("{was} when {how}")
}

/// What the call has to change before it can be bet on, as Live says it while waiting and as the skip says it after.
/// These can change while picks are open, so they wait rather than skip.
fn waiting_on(s: &AutoBetSettings, m: &Moment) -> Option<(String, String)> {
    let (now, was) = if m.amount == 0 {
        ("Augur says sit it out".into(), "Augur still said sit it out".into())
    } else if m.prob < s.min_chance {
        let (p, min) = (chance_text(m.prob, &s.bars()), s.min_chance * 100.0);
        (format!("{p} is under your {min:.0}% minimum"), format!("{p} was still under your {min:.0}% minimum"))
    } else if m.estimated && m.stream_pending && m.open_ms + STREAM_FALLBACK_MS < s.latest_secs * 1000 {
        ("waiting for the stream to show the hidden stats".into(), "the stream hadn't shown the hidden stats".into())
    } else if m.estimated && s.hidden_stats_from.is_none_or(|from| m.prob < from) {
        match s.hidden_stats_from {
            None => ("some stats are still hidden".into(), "some stats were still hidden".into()),
            Some(from) => {
                let (p, from) = (chance_text(m.prob, &s.bars()), from * 100.0);
                (
                    format!("{p} with hidden stats is under your {from:.0}% for hidden stats"),
                    format!("{p} with hidden stats was still under your {from:.0}% for hidden stats"),
                )
            }
        }
    } else if m.held_ms < s.hold_secs * 1000 {
        ("letting the call settle".into(), "the call was still changing".into())
    } else {
        return None;
    };
    Some((now, was))
}

/// A chance as Augur shows it: a whole percent, or to a tenth when it's within `NEAR_BAR` of one of `bars` (the
/// chances auto bet compares it with). The tenth is rounded down, so a call just under a bar never shows as the bar:
/// 74.96% shows as 74.9%, not 75%. `ui/lib/format.js` has the same rule as `chanceText`.
pub fn chance_text(p: f64, bars: &[f64]) -> String {
    if bars.iter().any(|b| (p - b).abs() < NEAR_BAR) {
        // a hair over, so 0.29 (28.999… in floating point) stays 29.0
        format!("{:.1}%", ((p * 1000.0) + 1e-6).floor() / 10.0)
    } else {
        format!("{:.0}%", p * 100.0)
    }
}

/// How near a bar a chance has to be to show its tenth: half a point, where a whole percent could land either side.
pub const NEAR_BAR: f64 = 0.005;

// --- the time call ---

/// Which way to call the fight's length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeSide {
    /// the side that was right on more of the last `TIME_RECORD` lines on fights auto bet won
    #[default]
    Auto,
    Under,
    Over,
}

/// How many past lines `TimeSide::Auto` goes by. On the 168 lines of 16 Nov to 2 Dec on bets that won, the last 30,
/// 50 or 100 all called it as well as "always under" (64%), and a fight-length model from the stats did worse (56%):
/// the site's line has nothing to do with the fight (correlation with the K.O. time 0.00), and favourites win fast.
pub const TIME_RECORD: usize = 50;

/// The time call the bot offers in its reply to a bet.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeOffer {
    /// the line, in seconds of fight
    pub line: u32,
    /// offered "for a bigger fixed rate" (the bet has a pool share) rather than "doubles … halves"
    pub pool: bool,
}

/// Reads the offer from the bot's reply: "… | you can pick !time over or !time under (20s line): a right call
/// doubles your fixed-rate profit, a wrong one halves it", "… (22s line) for a bigger fixed rate", or the short
/// "| time call: !t o / !t u (16s)".
pub fn time_offer(reply: &str) -> Option<TimeOffer> {
    let lower = reply.to_lowercase();
    let at = lower.find("!time").or_else(|| lower.find("time call"))?;
    let re = regex::Regex::new(r"\((\d+)s(?: line)?\)").ok()?;
    let line = re.captures(&lower[at..])?[1].parse().ok()?;
    Some(TimeOffer { line, pool: lower.contains("bigger fixed rate") })
}

/// The command for a side.
pub fn time_command(under: bool) -> &'static str {
    if under {
        "!t u"
    } else {
        "!t o"
    }
}

/// Seconds to wait after the bet before the time call: the chat's slow mode (None: Kick couldn't be asked; Some(None):
/// slow mode is off) and the gap on top.
pub fn time_wait_secs(s: &AutoBetSettings, slow: Option<Option<u64>>) -> u64 {
    match slow {
        None => s.time_unknown_gap_secs,
        Some(slow) => slow.unwrap_or(0) + s.time_gap_secs,
    }
}

/// Whether to call the fight's length on a confirmed bet, given the bot's reply: the side (true: under), or why not.
pub fn time_decide(s: &AutoBetSettings, reply: &str, record: (usize, usize)) -> std::result::Result<(bool, u32), String> {
    if !s.time_call {
        return Err("time calls are off".into());
    }
    let Some(offer) = time_offer(reply) else { return Err("the bot didn't offer a time call".into()) };
    if offer.pool && !s.time_on_pool_bets {
        return Err("a pool-share bet, and time calls on those are off".into());
    }
    let under = match s.time_side {
        TimeSide::Under => true,
        TimeSide::Over => false,
        // a tie (or no record yet) goes under: favourites win fast
        TimeSide::Auto => record.0 >= record.1,
    };
    Ok((under, offer.line))
}

/// The last `TIME_RECORD` lines on fights auto bet won (from its replies and the K.O. times): how many went under and
/// how many over. A K.O. on the line counts for neither.
pub fn time_record(conn: &Connection) -> Result<(usize, usize)> {
    let mut st = conn.prepare(
        "SELECT a.reply, d.ko FROM auto_bets a JOIN predictions p ON p.id = a.prediction_id JOIN duels d ON d.id = p.duel_id
         WHERE a.status = 'confirmed' AND a.test = 0 AND d.winner = a.side AND d.ko IS NOT NULL AND a.reply IS NOT NULL
         ORDER BY a.claimed_at DESC LIMIT 400",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let (mut under, mut over) = (0, 0);
    for (reply, ko) in rows {
        let (Some(offer), Some(secs)) = (time_offer(&reply), ko_secs(&ko)) else { continue };
        match secs.partial_cmp(&(offer.line as f64)) {
            Some(std::cmp::Ordering::Less) => under += 1,
            Some(std::cmp::Ordering::Greater) => over += 1,
            _ => continue,
        }
        if under + over >= TIME_RECORD {
            break;
        }
    }
    Ok((under, over))
}

/// A K.O. time ("0:18") in seconds.
pub fn ko_secs(ko: &str) -> Option<f64> {
    let (m, s) = ko.trim().split_once(':')?;
    Some(m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?)
}

/// Records the time call on its bet: the command, the line, how it went ("sent", "confirmed", "unconfirmed",
/// "failed", "skipped"), and why or the bot's answer.
pub fn set_time(conn: &Connection, id: i64, command: Option<&str>, line: Option<u32>, status: &str, note: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE auto_bets SET time_command = COALESCE(?2, time_command), time_line = COALESCE(?3, time_line), time_status = ?4,
                              time_note = COALESCE(?5, time_note) WHERE id = ?1",
        params![id, command, line, status, note],
    )?;
    Ok(())
}

/// Scores the time calls whose fights have settled: right, wrong, level or bet lost, and what each added. What the
/// site said (your picks panel after the fight, `pool::stated_time`) is taken as it is. Otherwise, once your picks
/// list has the payout, the rule (`time_rule`) is checked against it where nothing else is in it; a pool share hides
/// it, so what it added is then the rule's. Returns what's worth a line in Augur's log: a payout short of the rule
/// (the time call not paid as the bot said), and what a K.O. on the line paid (the bot never said).
pub fn score_time_calls(conn: &Connection) -> Result<Vec<String>> {
    apply_stated(conn)?;
    let mut st = conn.prepare(
        "SELECT a.id, a.side, a.amount, a.reply, a.time_command, a.time_line, d.winner, d.ko, a.home_pal, a.away_pal,
                (SELECT b.result FROM bets b WHERE b.duel_id = p.duel_id AND b.backed = a.side AND b.result IS NOT NULL
                 ORDER BY b.seq LIMIT 1),
                a.time_note, a.claimed_at, CASE a.side WHEN 'home' THEN a.home_owner ELSE a.away_owner END,
                COALESCE(a.time_logged, 0)
         FROM auto_bets a JOIN predictions p ON p.id = a.prediction_id JOIN duels d ON d.id = p.duel_id
         WHERE a.time_status IN ('confirmed', 'sent', 'unconfirmed') AND a.time_outcome IS NULL AND d.winner IS NOT NULL
           AND d.ko IS NOT NULL",
    )?;
    let rows: Vec<TimeRow> = st
        .query_map([], |r| {
            Ok(TimeRow {
                id: r.get(0)?,
                side: r.get(1)?,
                amount: r.get(2)?,
                reply: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                command: r.get(4)?,
                line: r.get(5)?,
                winner: r.get(6)?,
                ko: r.get(7)?,
                fight: format!("{} vs {}", r.get::<_, String>(8)?, r.get::<_, String>(9)?),
                result: r.get(10)?,
                note: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                claimed_at: r.get::<_, i64>(12)?.max(0) as u64,
                owner: r.get(13)?,
                logged: r.get::<_, i64>(14)? != 0,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut notes = vec![];
    for t in rows {
        let TimeRow { id, side, amount, reply, command, line, winner, ko, fight, result, note, claimed_at, owner, logged } = t;
        // a line for the log, once per bet: a store scored again under a newer rule logged the same payouts again
        let mut note_once = |line: String| -> Result<()> {
            if !logged {
                notes.push(line);
                conn.execute("UPDATE auto_bets SET time_logged = 1 WHERE id = ?1", [id])?;
            }
            Ok(())
        };
        let save = |outcome: &str, extra: i64, check: &str| {
            conn.execute(
                "UPDATE auto_bets SET time_outcome = ?2, time_extra = ?3, time_check = ?4 WHERE id = ?1",
                params![id, outcome, extra, check],
            )
        };
        if winner != side {
            save("bet lost", 0, "a lost bet pays nothing either way")?;
            continue;
        }
        let (Some(rate), Some(line), Some(secs)) = (fixed_rate(&reply), line, ko_secs(&ko)) else {
            continue; // the reply had no rate, or no line: nothing to score it on
        };
        let under = command.as_deref() == Some(time_command(true));
        let outcome = if secs == line as f64 {
            "level"
        } else if (secs < line as f64) == under {
            "right"
        } else {
            "wrong"
        };
        // what the site said it added or cost, when your picks panel was read after the fight: no payout needed
        if let Some((stated, words)) = crate::pool::stated_time(conn, claimed_at, &owner)? {
            save(outcome, stated, &format!("{STATED}: {words}"))?;
            continue;
        }
        let Some(result) = result else { continue }; // the payout isn't read yet: next time
        let fixed = (amount as f64 * (rate - 1.0)).round() as i64;
        let rule = time_rule(outcome, amount, rate, &note);
        // a pool share only ever adds, and it can come even when the reply showed none (the pool fills after the bet),
        // so a payout above the rule is a pool share and one below it is a time call not paid as the bot said
        let shared = reply.to_lowercase().contains("pool share");
        let paid = result - fixed;
        let (extra, check) = if paid < rule - 2 {
            note_once(format!(
                "time call on {fight}: {outcome}, paid {paid:+} over the fixed rate where the rule says {rule:+}{} ({result:+} on {amount} at {rate}x)",
                if shared { " even with its pool share" } else { "" }
            ))?;
            // with a pool share in it, what's over the fixed rate is mostly the share: the call added no more than a
            // loss shown, and nothing that shows
            (
                if shared { 0.min(paid) } else { paid },
                format!("paid {paid:+} where the rule says {rule:+}: the time call doesn't look paid"),
            )
        } else if (paid - rule).abs() <= 2 {
            if outcome == "level" {
                note_once(format!("time call on {fight}: a K.O. on the line ({ko}, {line}s) paid {paid:+} over the fixed rate"))?;
            }
            (paid, "paid as the rule says".to_string())
        } else if shared {
            (rule, "by the rule: a pool share hides the payout".to_string())
        } else {
            (rule, "by the rule: the payout has a pool share the reply didn't show (the pool filled after the bet)".to_string())
        };
        save(outcome, extra, &check)?;
    }
    Ok(notes)
}

/// How a time call's value was known when the site said it (your picks panel after the fight).
pub const STATED: &str = "stated by the site";

/// What a time call adds or costs by the rule: the rates in the bot's answer ("a right call pays 1.5x and a wrong one
/// 1.13x"), or else a right call doubles the fixed-rate profit and a wrong one halves it. A K.O. on the line is assumed
/// to change nothing.
pub fn time_rule(outcome: &str, amount: i64, rate: f64, answer: &str) -> i64 {
    let stated = regex::Regex::new(r"right call pays (\d+(?:\.\d+)?)x and a wrong one (\d+(?:\.\d+)?)x")
        .ok()
        .and_then(|re| re.captures(answer).and_then(|c| Some((c[1].parse::<f64>().ok()?, c[2].parse::<f64>().ok()?))));
    let fixed = amount as f64 * (rate - 1.0);
    let by = |to: f64| (amount as f64 * (to - rate)).round() as i64;
    match (outcome, stated) {
        ("right", Some((right, _))) => by(right),
        ("wrong", Some((_, wrong))) => by(wrong),
        ("right", None) => fixed.round() as i64,
        ("wrong", None) => -((fixed / 2.0).round() as i64),
        _ => 0,
    }
}

/// A scored time call the site has since said the value of (its panel is read after the fight, the payout can come
/// first): what it said replaces the rule's.
fn apply_stated(conn: &Connection) -> Result<()> {
    let mut st = conn.prepare(
        "SELECT id, claimed_at, CASE side WHEN 'home' THEN home_owner ELSE away_owner END FROM auto_bets
         WHERE time_outcome IN ('right', 'wrong', 'level') AND COALESCE(time_check, '') NOT LIKE ?1",
    )?;
    let rows: Vec<(i64, i64, String)> =
        st.query_map([format!("{STATED}%")], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    for (id, at, owner) in rows {
        if let Some((stated, words)) = crate::pool::stated_time(conn, at.max(0) as u64, &owner)? {
            conn.execute(
                "UPDATE auto_bets SET time_extra = ?2, time_check = ?3 WHERE id = ?1",
                params![id, stated, format!("{STATED}: {words}")],
            )?;
        }
    }
    Ok(())
}

/// A time call to score, as `score_time_calls` reads it.
struct TimeRow {
    id: i64,
    side: String,
    amount: i64,
    reply: String,
    command: Option<String>,
    line: Option<i64>,
    winner: String,
    ko: String,
    fight: String,
    /// your result on the bet, once your picks list has it
    result: Option<i64>,
    /// the bot's answer to the time call
    note: String,
    claimed_at: u64,
    /// whose pal the bet was on
    owner: String,
    /// its payout already had a line in Augur's log
    logged: bool,
}

/// The fixed rate in the bot's reply to a bet: "if it wins you get 6250 (1.25x)".
pub fn fixed_rate(reply: &str) -> Option<f64> {
    let re = regex::Regex::new(r"\((\d+(?:\.\d+)?)x\)").ok()?;
    re.captures(reply)?[1].parse().ok()
}

/// The bot's answer to a command of yours sent at `sent_at`: a reply from someone else to your line, found by your
/// line's id or, with your line gone, by who and what it answers.
pub fn bot_answer<'a>(lines: &'a [Line], user: &str, command: &str, sent_at: u64) -> Option<&'a Line> {
    let user = user.trim().to_lowercase();
    let mine = sent_line(lines, &user, command, sent_at).map(|l| l.id.as_str());
    lines.iter().find(|l| {
        l.at + SLACK_MS >= sent_at
            && l.user != user
            && (l.reply_to.is_some() && l.reply_to.as_deref() == mine
                || l.reply_to_user.as_deref() == Some(user.as_str())
                    && l.reply_to_content.as_deref().is_some_and(|c| c.trim().eq_ignore_ascii_case(command.trim())))
    })
}

// --- the record ---

/// An auto bet: claimed, then sent, then (with luck) confirmed. Or cancelled or skipped, never sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoBet {
    pub id: i64,
    pub prediction_id: Option<i64>,
    /// a row from another computer: which, and its id there
    pub device: Option<String>,
    pub remote_id: Option<i64>,
    pub home_owner: String,
    pub away_owner: String,
    pub home_pal: String,
    pub away_pal: String,
    pub side: String,
    pub amount: u64,
    pub command: String,
    pub prob: f64,
    pub channel: String,
    pub test: bool,
    /// "sending" (claimed, going in now), "sent" (typed in), "seen" (in the chat), "confirmed" (the bot took it),
    /// "unconfirmed" (typed in but never seen), "cancelled", "skipped" or "failed"
    pub status: String,
    pub reason: Option<String>,
    pub claimed_at: u64,
    pub sent_at: Option<u64>,
    pub done_at: Option<u64>,
    /// the chat line it went in as, and the bot's answer
    pub line_id: Option<String>,
    pub reply: Option<String>,
    pub duel_id: Option<u64>,
    /// the time call after it (`!t u`), the bot's line, how it went and why or the bot's answer (see `set_time`)
    #[serde(default)]
    pub time_command: Option<String>,
    #[serde(default)]
    pub time_line: Option<u32>,
    #[serde(default)]
    pub time_status: Option<String>,
    #[serde(default)]
    pub time_note: Option<String>,
    /// once its fight settles (`score_time_calls`): "right", "wrong", "level" (a K.O. on the line) or "bet lost"; the
    /// credits the time call added (paid, or by the rule where a pool share hides it); and how that was known
    #[serde(default)]
    pub time_outcome: Option<String>,
    #[serde(default)]
    pub time_extra: Option<i64>,
    #[serde(default)]
    pub time_check: Option<String>,
}

impl AutoBet {
    /// It may have gone into chat: typed in, or claimed and going in when Augur stopped.
    pub fn went_out(&self) -> bool {
        matches!(self.status.as_str(), "sending" | "sent" | "seen" | "confirmed" | "unconfirmed")
    }
}

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS auto_bets (   -- Augur's own bets, one per fight at most
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    prediction_id INTEGER UNIQUE,        -- the call it's for: the claim that makes a second bet impossible
    device TEXT, remote_id INTEGER,      -- synced in from another computer: which, and its id there
    home_owner TEXT, away_owner TEXT, home_pal TEXT, away_pal TEXT,
    side TEXT, amount INTEGER, command TEXT, prob REAL,
    channel TEXT, test INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL, reason TEXT,
    claimed_at INTEGER, sent_at INTEGER, done_at INTEGER,
    line_id TEXT, reply TEXT,
    duel_id INTEGER,
    time_command TEXT, time_line INTEGER, time_status TEXT, time_note TEXT,  -- the time call after the bet
    time_outcome TEXT, time_extra INTEGER, time_check TEXT                -- and how it went, once settled
);
CREATE UNIQUE INDEX IF NOT EXISTS auto_bets_remote ON auto_bets (device, remote_id);
"#;

/// Claims the fight for an auto bet, with `status` ("sending", or "cancelled"/"skipped" to rule it out). None when the
/// fight was already claimed: then nothing may be sent.
pub fn claim(conn: &Connection, b: &AutoBet) -> Result<Option<i64>> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO auto_bets (prediction_id, home_owner, away_owner, home_pal, away_pal, side, amount, command, prob,
                                         channel, test, status, reason, claimed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            b.prediction_id,
            b.home_owner,
            b.away_owner,
            b.home_pal,
            b.away_pal,
            b.side,
            b.amount as i64,
            b.command,
            b.prob,
            b.channel,
            b.test,
            b.status,
            b.reason,
            b.claimed_at as i64
        ],
    )?;
    Ok((n == 1).then(|| conn.last_insert_rowid()))
}

/// Moves an auto bet on. `sent_at` is kept once set.
pub fn update(conn: &Connection, id: i64, status: &str, reason: Option<&str>, now: u64) -> Result<()> {
    let sent = matches!(status, "sent").then_some(now as i64);
    let done = matches!(status, "confirmed" | "unconfirmed" | "failed" | "cancelled" | "skipped").then_some(now as i64);
    conn.execute(
        "UPDATE auto_bets SET status = ?2, reason = COALESCE(?3, reason), sent_at = COALESCE(sent_at, ?4), done_at = COALESCE(?5, done_at)
         WHERE id = ?1",
        params![id, status, reason, sent, done],
    )?;
    Ok(())
}

/// The chat line the bet went in as, and the bot's answer when it comes.
pub fn set_line(conn: &Connection, id: i64, line_id: &str, reply: Option<&str>) -> Result<()> {
    conn.execute("UPDATE auto_bets SET line_id = ?2, reply = COALESCE(?3, reply) WHERE id = ?1", params![id, line_id, reply])?;
    Ok(())
}

const COLS: &str = "a.id, a.prediction_id, a.device, a.remote_id, a.home_owner, a.away_owner, a.home_pal, a.away_pal, a.side,
                    a.amount, a.command, a.prob, a.channel, a.test, a.status, a.reason, a.claimed_at, a.sent_at, a.done_at,
                    a.line_id, a.reply, COALESCE(a.duel_id, p.duel_id), a.time_command, a.time_line, a.time_status, a.time_note,
                    a.time_outcome, a.time_extra, a.time_check";

fn row(r: &rusqlite::Row) -> rusqlite::Result<AutoBet> {
    let u = |v: Option<i64>| v.map(|v| v.max(0) as u64);
    Ok(AutoBet {
        id: r.get(0)?,
        prediction_id: r.get(1)?,
        device: r.get(2)?,
        remote_id: r.get(3)?,
        home_owner: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        away_owner: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        home_pal: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
        away_pal: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        side: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
        amount: u(r.get(9)?).unwrap_or(0),
        command: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
        prob: r.get::<_, Option<f64>>(11)?.unwrap_or(0.0),
        channel: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
        test: r.get(13)?,
        status: r.get(14)?,
        reason: r.get(15)?,
        claimed_at: u(r.get(16)?).unwrap_or(0),
        sent_at: u(r.get(17)?),
        done_at: u(r.get(18)?),
        line_id: r.get(19)?,
        reply: r.get(20)?,
        duel_id: u(r.get(21)?),
        time_command: r.get(22)?,
        time_line: r.get::<_, Option<i64>>(23)?.map(|v| v.max(0) as u32),
        time_status: r.get(24)?,
        time_note: r.get(25)?,
        time_outcome: r.get(26)?,
        time_extra: r.get(27)?,
        time_check: r.get(28)?,
    })
}

/// Every auto bet, newest first, with its duel once its call has settled.
pub fn all(conn: &Connection) -> Result<Vec<AutoBet>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM auto_bets a LEFT JOIN predictions p ON p.id = a.prediction_id ORDER BY a.claimed_at DESC, a.id DESC"
    ))?;
    let rows = st.query_map([], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Copies an auto bet from a backup in, tied to the call here it was for (or none), unless it's here already. Its
/// own bets come in marked as from `device` with their id there, so they're never sent out as this computer's.
/// Whether it was new.
pub fn insert_copy(conn: &Connection, b: &AutoBet, prediction_id: Option<i64>, device: &str) -> Result<bool> {
    let (device, remote_id) = match (&b.device, b.remote_id) {
        (Some(d), Some(r)) => (d.clone(), r),
        _ => (device.to_string(), b.id),
    };
    let n = conn.execute(
        "INSERT OR IGNORE INTO auto_bets (prediction_id, device, remote_id, home_owner, away_owner, home_pal, away_pal, side, amount,
                                          command, prob, channel, test, status, reason, claimed_at, sent_at, done_at, line_id,
                                          reply, duel_id, time_command, time_line, time_status, time_note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            prediction_id,
            device,
            remote_id,
            b.home_owner,
            b.away_owner,
            b.home_pal,
            b.away_pal,
            b.side,
            b.amount as i64,
            b.command,
            b.prob,
            b.channel,
            b.test,
            b.status,
            b.reason,
            b.claimed_at as i64,
            b.sent_at.map(|v| v as i64),
            b.done_at.map(|v| v as i64),
            b.line_id,
            b.reply,
            b.duel_id.map(|v| v as i64),
            b.time_command,
            b.time_line,
            b.time_status,
            b.time_note,
        ],
    )?;
    Ok(n > 0)
}

/// The auto bet on a call, if there is one.
pub fn for_call(conn: &Connection, prediction_id: i64) -> Result<Option<AutoBet>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM auto_bets a LEFT JOIN predictions p ON p.id = a.prediction_id WHERE a.prediction_id = ?1"),
            [prediction_id],
            row,
        )
        .optional()?)
}

/// Real auto bets that went out since `since` (ms): how many, and their credits. Test bets don't count.
pub fn spent_since(conn: &Connection, since: u64) -> Result<(u32, u64)> {
    let all = all(conn)?;
    let mine = all.iter().filter(|b| b.device.is_none() && !b.test && b.went_out() && b.claimed_at >= since);
    Ok(mine.fold((0, 0), |(n, c), b| (n + 1, c + b.amount)))
}

// --- what the chat says ---

/// Your own bet command in the chat since `since` (ms), other than the auto bet's own line.
pub fn own_bet<'a>(lines: &'a [Line], user: &str, since: u64, not: Option<&str>) -> Option<&'a Line> {
    let user = user.trim().to_lowercase();
    lines.iter().find(|l| l.user == user && l.at + SLACK_MS >= since && kick::bet_side(&l.content).is_some() && Some(l.id.as_str()) != not)
}

/// The line the auto bet went in as: yours, with its text, from just before it was sent (Kick's times are to the
/// second, and the two clocks differ a little).
pub fn sent_line<'a>(lines: &'a [Line], user: &str, command: &str, sent_at: u64) -> Option<&'a Line> {
    let user = user.trim().to_lowercase();
    lines.iter().find(|l| l.user == user && l.at + SLACK_MS >= sent_at && l.content.trim().eq_ignore_ascii_case(command.trim()))
}

/// The betting bot's answer to a line: a reply to it from someone else that takes the bet ("2300 on HOME ...").
pub fn bot_reply<'a>(lines: &'a [Line], line: &Line) -> Option<&'a Line> {
    lines.iter().find(|l| {
        l.reply_to.as_deref() == Some(line.id.as_str()) && l.user != line.user && {
            let c = l.content.to_uppercase();
            c.contains(" ON HOME") || c.contains(" ON AWAY")
        }
    })
}

/// The betting bot taking the bet, found by its reply alone: a reply to your line with the command's text, after
/// it was sent. The reply keeps what it answers, so this works even when your own line has gone (the stream's AI
/// moderator deletes some bet commands after the bot has taken them, or the chat moved on).
pub fn bot_took<'a>(lines: &'a [Line], user: &str, command: &str, sent_at: u64) -> Option<&'a Line> {
    let user = user.trim().to_lowercase();
    lines.iter().find(|l| {
        l.at + SLACK_MS >= sent_at
            && l.reply_to_user.as_deref() == Some(user.as_str())
            && l.reply_to_content.as_deref().is_some_and(|c| c.trim().eq_ignore_ascii_case(command.trim()))
            && {
                let c = l.content.to_uppercase();
                c.contains(" ON HOME") || c.contains(" ON AWAY")
            }
    })
}

/// Auto bets that went out unconfirmed but are in your picks list now (a bet of yours matched to them, as History's
/// Auto label does): confirmed. Returns how many.
pub fn confirm_from_picks(conn: &Connection, bets: &[Pick], bet_seen_at: &HashMap<u64, u64>, now: u64) -> Result<usize> {
    let autos = all(conn)?;
    let via = via(bets, &autos, bet_seen_at);
    let mut n = 0;
    for a in autos.iter().filter(|a| a.device.is_none() && !a.test && matches!(a.status.as_str(), "unconfirmed" | "sent" | "seen")) {
        let theirs = |b: &&Pick| b.home_owner == a.home_owner && b.away_owner == a.away_owner && b.backed == a.side;
        if bets.iter().filter(theirs).any(|b| via.get(&b.seq).is_some_and(|v| v.via == "auto")) {
            update(conn, a.id, "confirmed", Some("in your picks list"), now)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Kick's chat times are to the second, and its clock and this computer's differ a little.
const SLACK_MS: u64 = 5_000;

// --- sync: each computer's auto bets, so every computer can tell its bets apart ---

/// Writes this computer's own auto bets (not those synced in) to `path`, one JSON line each. Returns a mark of what was
/// written: the file only needs writing again when it changes.
pub fn export(conn: &Connection, path: &std::path::Path) -> Result<String> {
    let mine: Vec<AutoBet> = all(conn)?.into_iter().filter(|b| b.device.is_none()).collect();
    let mut out = String::new();
    for b in &mine {
        out.push_str(&serde_json::to_string(b)?);
        out.push('\n');
    }
    std::fs::write(path, out)?;
    Ok(mark(&mine))
}

/// What this computer's auto bets are now, to tell whether its file needs writing again.
pub fn mark_now(conn: &Connection) -> Result<String> {
    Ok(mark(&all(conn)?.into_iter().filter(|b| b.device.is_none()).collect::<Vec<_>>()))
}

fn mark(bets: &[AutoBet]) -> String {
    let time = |b: &AutoBet| b.time_status.clone().unwrap_or_default();
    bets.iter().map(|b| format!("{}:{}:{}:{}", b.id, b.status, b.duel_id.unwrap_or(0), time(b))).collect::<Vec<_>>().join(",")
}

/// Brings in another computer's auto bets from its file, updating the ones already here. Returns how many changed.
pub fn import(conn: &Connection, path: &std::path::Path, device: &str) -> Result<usize> {
    let text = std::fs::read_to_string(path)?;
    let mut changed = 0;
    for raw in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(b) = serde_json::from_str::<AutoBet>(raw) else { continue };
        changed += conn.execute(
            "INSERT INTO auto_bets (device, remote_id, home_owner, away_owner, home_pal, away_pal, side, amount, command, prob, channel,
                                    test, status, reason, claimed_at, sent_at, done_at, line_id, reply, duel_id, time_command,
                                    time_line, time_status, time_note)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)
             ON CONFLICT (device, remote_id) DO UPDATE SET status = excluded.status, reason = excluded.reason,
                 sent_at = excluded.sent_at, done_at = excluded.done_at, line_id = excluded.line_id, reply = excluded.reply,
                 duel_id = excluded.duel_id, time_command = excluded.time_command, time_line = excluded.time_line,
                 time_status = excluded.time_status, time_note = excluded.time_note
             WHERE status IS NOT excluded.status OR duel_id IS NOT excluded.duel_id OR reply IS NOT excluded.reply
                 OR time_status IS NOT excluded.time_status",
            params![
                device,
                b.id,
                b.home_owner,
                b.away_owner,
                b.home_pal,
                b.away_pal,
                b.side,
                b.amount as i64,
                b.command,
                b.prob,
                b.channel,
                b.test,
                b.status,
                b.reason,
                b.claimed_at as i64,
                b.sent_at.map(|v| v as i64),
                b.done_at.map(|v| v as i64),
                b.line_id,
                b.reply,
                b.duel_id.map(|v| v as i64),
                b.time_command,
                b.time_line,
                b.time_status,
                b.time_note
            ],
        )?;
    }
    // a bet that's now known to have gone in, or now knows its duel: Augur's stake on that call is what it bet
    if changed > 0 {
        crate::revisions::match_auto_stakes(conn)?;
    }
    Ok(changed)
}

// --- which of your bets Augur placed ---

/// How one of your bets was placed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Via {
    /// "auto" or "manual"
    pub via: String,
    /// the auto bet's status, for an auto bet
    pub status: Option<String>,
    /// you and Augur both bet on this fight
    pub double: bool,
}

/// Your bets (from the picks list) that auto bets placed, by their place in the picks list. A bet counts as Augur's
/// when it's on the same fight and side as an auto bet that went out (same duel, or the same owners and pals read
/// after it was claimed), preferring one with the same stake. Every other bet on a fight Augur bet on is yours, and
/// both are marked as a double bet.
pub fn via(bets: &[Pick], autos: &[AutoBet], bet_seen_at: &HashMap<u64, u64>) -> HashMap<u64, Via> {
    let mut out: HashMap<u64, Via> = bets.iter().map(|b| (b.seq, Via { via: "manual".into(), status: None, double: false })).collect();
    for a in autos.iter().filter(|a| a.went_out() && !a.test) {
        let same_fight = |b: &&Pick| match (b.duel_id, a.duel_id) {
            (Some(x), Some(y)) => x == y,
            _ => {
                b.home_owner == a.home_owner
                    && b.away_owner == a.away_owner
                    && b.home_pal == a.home_pal
                    && b.away_pal == a.away_pal
                    && bet_seen_at.get(&b.seq).is_some_and(|&t| t + 60_000 >= a.claimed_at && t < a.claimed_at + 12 * 3_600_000)
            }
        };
        let fight: Vec<&Pick> = bets.iter().filter(same_fight).collect();
        let free = |b: &&&Pick| b.backed == a.side && out.get(&b.seq).is_some_and(|v| v.via == "manual");
        let mine = fight.iter().filter(free).find(|b| b.stake == a.amount).or_else(|| fight.iter().find(free));
        let Some(mine) = mine else { continue };
        let double = fight.len() > 1;
        out.insert(mine.seq, Via { via: "auto".into(), status: Some(a.status.clone()), double });
        for b in fight.iter().filter(|b| b.seq != mine.seq) {
            out.insert(b.seq, Via { via: "manual".into(), status: None, double: true });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment() -> Moment {
        Moment { picks_open: true, prob: 0.72, amount: 2300, held_ms: 12_000, open_ms: 20_000, signed_in: true, ..Default::default() }
    }

    #[test]
    fn decides_when_to_bet() {
        let s = AutoBetSettings::default();
        assert_eq!(decide(&s, &moment()), Decision::Go);
        let wait = |m: Moment| matches!(decide(&s, &m), Decision::Wait { .. });
        let skip = |m: Moment| matches!(decide(&s, &m), Decision::Skip(_));
        // the call can still change while picks are open: these wait
        assert!(wait(Moment { held_ms: 3_000, ..moment() }), "the call hasn't settled");
        assert!(wait(Moment { amount: 0, ..moment() }), "Augur says sit it out");
        assert!(wait(Moment { prob: 0.55, ..moment() }), "under the minimum");
        assert!(wait(Moment { estimated: true, ..moment() }), "hidden stats under the bar");
        // these rule the fight out
        assert!(skip(Moment { already_bet: true, ..moment() }), "you bet yourself");
        assert!(skip(Moment { signed_in: false, ..moment() }));
        assert!(skip(Moment { open_ms: 241_000, ..moment() }), "too late");
        // a fight it was still waiting on when time ran out says why, so it doesn't read as a missed bet
        let late = Moment { open_ms: 241_000, ..moment() };
        assert_eq!(
            decide(&s, &Moment { estimated: true, ..late.clone() }),
            Decision::Skip("72% with hidden stats was still under your 75% for hidden stats 240s into picks, too late to bet".into())
        );
        assert_eq!(
            decide(&s, &Moment { prob: 0.61, ..late.clone() }),
            Decision::Skip("61% was still under your 65% minimum 240s into picks, too late to bet".into())
        );
        assert_eq!(decide(&s, &late), Decision::Skip("too late: picks had been open over 240s".into()));
        // the past-tense reason it keeps while waiting, for the record if the fight goes first
        let Decision::Wait { now, was } = decide(&s, &Moment { prob: 0.58, ..moment() }) else { panic!("waits") };
        assert_eq!(now, "58% is under your 65% minimum");
        assert_eq!(sat_out(&was, Ended::PicksClosed), "58% was still under your 65% minimum when picks closed");
        let Decision::Wait { now, was } = decide(&s, &Moment { estimated: true, ..moment() }) else { panic!("waits") };
        assert_eq!(now, "72% with hidden stats is under your 75% for hidden stats");
        assert_eq!(
            sat_out(&was, Ended::Gone),
            "72% with hidden stats was still under your 75% for hidden stats when the fight left the site"
        );
        assert_eq!(sat_out("Augur still said sit it out", Ended::NextFight), "Augur still said sit it out when the next fight came up");
        assert!(skip(Moment { today: (40, 0), ..moment() }), "bets a day");
        assert!(skip(Moment { today: (3, 198_000), ..moment() }), "credits a day");
        assert!(!skip(Moment { today: (19, 95_000), ..moment() }), "29 Nov's 91,500 is well inside the day's credits");
    }

    #[test]
    fn a_chance_near_a_bar_shows_its_tenth() {
        let bars = [0.65, 0.75];
        assert_eq!(chance_text(0.7496, &bars), "74.9%", "just under the bar never shows as the bar");
        assert_eq!(chance_text(0.75, &bars), "75.0%");
        assert_eq!(chance_text(0.7531, &bars), "75.3%");
        assert_eq!(chance_text(0.6461, &bars), "64.6%");
        assert_eq!(chance_text(0.744, &bars), "74%", "half a point off or more: a whole percent");
        assert_eq!(chance_text(0.81, &bars), "81%");
        assert_eq!(chance_text(0.29, &[0.29]), "29.0%", "floating point doesn't knock it down a tenth");
        assert_eq!(chance_text(0.7496, &[]), "75%", "no bars: whole percents");
        let s = AutoBetSettings { min_chance: 0.7, hidden_stats_from: Some(0.75), ..Default::default() };
        assert_eq!(s.bars(), [0.7, 0.75]);
        assert_eq!(AutoBetSettings { hidden_stats_from: None, ..s }.bars(), [0.7]);
    }

    #[test]
    fn hidden_stats_need_the_higher_bar() {
        let s = AutoBetSettings::default();
        let hidden = Moment { estimated: true, ..moment() };
        assert_eq!(decide(&s, &Moment { prob: 0.75, ..hidden.clone() }), Decision::Go, "at the bar");
        assert_eq!(decide(&s, &Moment { prob: 0.90, ..hidden.clone() }), Decision::Go);
        // the usual minimum still comes first
        let Decision::Wait { now, .. } = decide(&s, &Moment { prob: 0.60, ..hidden.clone() }) else { panic!("waits") };
        assert_eq!(now, "60% is under your 65% minimum");
        // just under the bar: the tenth shows, so it doesn't read "75% is under your 75%"
        let Decision::Wait { now, .. } = decide(&s, &Moment { prob: 0.7496, ..hidden.clone() }) else { panic!("waits") };
        assert_eq!(now, "74.9% with hidden stats is under your 75% for hidden stats");
        // never: hidden stats wait whatever the chance, and say so
        let never = AutoBetSettings { hidden_stats_from: None, ..s.clone() };
        let Decision::Wait { now, was } = decide(&never, &Moment { prob: 0.95, ..hidden.clone() }) else { panic!("waits") };
        assert_eq!((now.as_str(), was.as_str()), ("some stats are still hidden", "some stats were still hidden"));
        assert_eq!(
            decide(&never, &Moment { open_ms: 241_000, ..hidden }),
            Decision::Skip("some stats were still hidden 240s into picks, too late to bet".into())
        );
    }

    #[test]
    fn hidden_stats_wait_for_the_stream_then_go_by_the_bar() {
        let s = AutoBetSettings::default();
        let reading = Moment { estimated: true, stream_pending: true, prob: 0.80, ..moment() };
        let Decision::Wait { now, .. } = decide(&s, &reading) else { panic!("waits for the stream") };
        assert_eq!(now, "waiting for the stream to show the hidden stats");
        // 30 seconds before the latest time to bet it goes by the hidden-stats bar instead
        assert_eq!(decide(&s, &Moment { open_ms: 211_000, ..reading.clone() }), Decision::Go);
        // read: the call isn't estimated any more, so it's like any other
        assert_eq!(decide(&s, &Moment { estimated: false, ..reading }), Decision::Go);
    }

    #[test]
    fn hidden_stats_setting_round_trips() {
        // a settings file from before it had the old on/off switch: it takes the new default
        let old: AutoBetSettings = serde_json::from_str(r#"{"min_chance": 0.7, "skip_hidden_stats": true}"#).unwrap();
        assert_eq!((old.min_chance, old.hidden_stats_from), (0.7, Some(0.75)));
        // never is saved (and synced) as null, and stays never
        let never = AutoBetSettings { hidden_stats_from: None, ..AutoBetSettings::default() };
        let json = serde_json::to_value(&never).unwrap();
        assert!(json["hidden_stats_from"].is_null());
        assert_eq!(serde_json::from_value::<AutoBetSettings>(json).unwrap().hidden_stats_from, None);
    }

    #[test]
    fn hidden_stats_bet_the_default() {
        let s = StakeSettings { strategy: stake::Strategy::DefaultOrMax, ..StakeSettings::default() };
        let max = stake::suggest("away", 0.82, &s, &stake::Odds::default());
        assert_eq!((max.amount, max.command.as_str()), (5000, "!a all"));
        let capped = stake_for(&max, "away", true, &s);
        assert_eq!((capped.amount, capped.command.as_str()), (500, "!a"));
        assert_eq!(stake_for(&max, "away", false, &s), max, "shown stats keep Staking's stake");
        let small = stake::suggest("home", 0.66, &s, &stake::Odds::default());
        assert_eq!(stake_for(&small, "home", true, &s), small, "already at the default");
    }

    fn bet(prediction_id: i64) -> AutoBet {
        AutoBet {
            prediction_id: Some(prediction_id),
            home_owner: "player-01".into(),
            away_owner: "player-02".into(),
            home_pal: "Gumoss".into(),
            away_pal: "Mozzarina".into(),
            side: "home".into(),
            amount: 2300,
            command: "!h 2300".into(),
            prob: 0.72,
            channel: "the-stream".into(),
            status: "sending".into(),
            claimed_at: 1_000,
            ..Default::default()
        }
    }

    /// A fight is claimed once: the second claim, however it comes (a restart, a second look, a cancel after the
    /// bet), gets nothing, so nothing more can be sent.
    #[test]
    fn a_fight_is_claimed_once() {
        let conn = crate::db::open_memory().unwrap();
        let id = claim(&conn, &bet(7)).unwrap().expect("the first claim");
        assert_eq!(claim(&conn, &bet(7)).unwrap(), None);
        assert_eq!(claim(&conn, &AutoBet { status: "cancelled".into(), ..bet(7) }).unwrap(), None);
        update(&conn, id, "sent", None, 2_000).unwrap();
        update(&conn, id, "confirmed", Some("the bot took it"), 3_000).unwrap();
        let b = for_call(&conn, 7).unwrap().unwrap();
        assert_eq!(
            (b.status.as_str(), b.sent_at, b.done_at, b.reason.as_deref()),
            ("confirmed", Some(2_000), Some(3_000), Some("the bot took it"))
        );
        // a fight ruled out is claimed too
        assert!(claim(&conn, &AutoBet { status: "skipped".into(), ..bet(8) }).unwrap().is_some());
        assert_eq!(claim(&conn, &bet(8)).unwrap(), None);
    }

    #[test]
    fn counts_todays_real_bets() {
        let conn = crate::db::open_memory().unwrap();
        claim(&conn, &bet(1)).unwrap();
        claim(&conn, &AutoBet { claimed_at: 5_000, ..bet(2) }).unwrap();
        claim(&conn, &AutoBet { test: true, ..bet(3) }).unwrap();
        claim(&conn, &AutoBet { status: "cancelled".into(), ..bet(4) }).unwrap();
        assert_eq!(spent_since(&conn, 0).unwrap(), (2, 4600), "a claimed bet counts even before it's confirmed");
        assert_eq!(spent_since(&conn, 2_000).unwrap(), (1, 2300));
    }

    #[test]
    fn finds_the_bet_in_chat_and_the_bots_answer() {
        let lines =
            kick::parse_history(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/pages/kick-history.json")).unwrap())
                .unwrap();
        let at = lines.iter().find(|l| l.content == "!h 2300").unwrap().at;
        let line = sent_line(&lines, "Player-01", "!H 2300", at + 2_000).expect("sent a moment before Augur thought");
        assert_eq!(bot_reply(&lines, line).map(|l| &l.content[..12]), Some("2300 on HOME"));
        assert!(sent_line(&lines, "player-01", "!h 2300", at + 10_000).is_none(), "an older line isn't this bet");
        assert!(sent_line(&lines, "player-01", "!a 2300", at).is_none());
        // your own bet, before Augur's
        assert_eq!(own_bet(&lines, "player-02", at - 30_000, None).map(|l| l.content.as_str()), Some("!a"));
        assert!(own_bet(&lines, "player-01", at - 30_000, Some(&line.id)).is_none(), "Augur's own line isn't yours");
        assert!(own_bet(&lines, "player-03", 0, None).is_none(), "gg isn't a bet");
    }

    /// The other computer gets this one's auto bets, and their later changes, without doubling them.
    #[test]
    fn auto_bets_travel_to_the_other_computer() {
        let (mac, pc) = (crate::db::open_memory().unwrap(), crate::db::open_memory().unwrap());
        let id = claim(&mac, &bet(1)).unwrap().unwrap();
        let file = std::env::temp_dir().join(format!("augur-autobets-{}.jsonl", std::process::id()));
        let first = export(&mac, &file).unwrap();
        assert_eq!(import(&pc, &file, "mac").unwrap(), 1);
        assert_eq!(import(&pc, &file, "mac").unwrap(), 0, "nothing new");
        update(&mac, id, "confirmed", None, 5_000).unwrap();
        assert_ne!(mark_now(&mac).unwrap(), first, "a change needs the file written again");
        export(&mac, &file).unwrap();
        assert_eq!(import(&pc, &file, "mac").unwrap(), 1);
        let theirs = all(&pc).unwrap();
        assert_eq!(theirs.len(), 1);
        assert_eq!((theirs[0].status.as_str(), theirs[0].device.as_deref(), theirs[0].prediction_id), ("confirmed", Some("mac"), None));
        // the PC writes only its own: none
        export(&pc, &file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
        assert_eq!(spent_since(&pc, 0).unwrap(), (0, 0), "another computer's bets don't count against this one's limits");
        let _ = std::fs::remove_file(file);
    }

    /// The bot's reply alone confirms the bet: your line can be gone (the AI moderator deletes some bet commands
    /// after the bot has taken them).
    #[test]
    fn the_bots_reply_confirms_it_even_without_your_line() {
        let mut lines =
            kick::parse_history(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/pages/kick-history.json")).unwrap())
                .unwrap();
        let at = lines.iter().find(|l| l.content == "!h 2300").unwrap().at;
        lines.retain(|l| l.content != "!h 2300");
        assert!(sent_line(&lines, "player-01", "!h 2300", at).is_none(), "the line itself is gone");
        assert!(bot_took(&lines, "Player-01", "!H 2300", at - 1_000).is_some_and(|r| r.content.starts_with("2300 on HOME")));
        assert!(bot_took(&lines, "player-02", "!h 2300", at).is_none(), "someone else's bet isn't yours");
        assert!(bot_took(&lines, "player-01", "!h 2300", at + 60_000).is_none(), "an older reply isn't this bet");
    }

    /// An auto bet the chat couldn't confirm is confirmed once your picks list shows it.
    #[test]
    fn the_picks_list_confirms_an_unconfirmed_bet() {
        let conn = crate::db::open_memory().unwrap();
        let id = claim(&conn, &AutoBet { claimed_at: 1_000_000, ..bet(1) }).unwrap().unwrap();
        update(&conn, id, "unconfirmed", Some("not seen in the chat"), 1_030_000).unwrap();
        let seen = HashMap::from([(9, 1_200_000)]);
        assert_eq!(confirm_from_picks(&conn, &[pick(9, None, "away", 2300)], &seen, 2_000_000).unwrap(), 0, "the other side isn't it");
        assert_eq!(confirm_from_picks(&conn, &[pick(9, None, "home", 2300)], &seen, 2_000_000).unwrap(), 1);
        let b = for_call(&conn, 1).unwrap().unwrap();
        assert_eq!((b.status.as_str(), b.reason.as_deref()), ("confirmed", Some("in your picks list")));
    }

    fn pick(seq: u64, duel: Option<u64>, side: &str, stake: u64) -> Pick {
        Pick {
            seq,
            duel_id: duel,
            home_owner: "player-01".into(),
            away_owner: "player-02".into(),
            home_pal: "Gumoss".into(),
            away_pal: "Mozzarina".into(),
            backed: side.into(),
            stake,
            ..Default::default()
        }
    }

    #[test]
    fn tells_augurs_bets_from_yours() {
        let auto = AutoBet { id: 1, status: "confirmed".into(), duel_id: Some(50), claimed_at: 1_000_000, ..bet(1) };
        let seen: HashMap<u64, u64> = HashMap::new();
        // one bet on the fight, Augur's
        let v = via(&[pick(1, Some(50), "home", 2300), pick(2, Some(49), "home", 500)], std::slice::from_ref(&auto), &seen);
        assert_eq!((v[&1].via.as_str(), v[&1].double, v[&2].via.as_str()), ("auto", false, "manual"));
        assert_eq!(v[&1].status.as_deref(), Some("confirmed"));
        // you bet on the same fight too: the one with Augur's stake is Augur's, and both are a double bet
        let v = via(&[pick(3, Some(50), "home", 500), pick(4, Some(50), "home", 2300)], std::slice::from_ref(&auto), &seen);
        assert_eq!((v[&4].via.as_str(), v[&4].double, v[&3].via.as_str(), v[&3].double), ("auto", true, "manual", true));
        // an older bet with no duel link: matched by the fight, read after the claim
        let seen = HashMap::from([(5, 1_010_000), (6, 100_000)]);
        let unlinked = AutoBet { duel_id: None, ..auto.clone() };
        let v = via(&[pick(5, None, "home", 2300)], std::slice::from_ref(&unlinked), &seen);
        assert_eq!(v[&5].via, "auto");
        assert_eq!(via(&[pick(6, None, "home", 2300)], &[unlinked], &seen)[&6].via, "manual", "read long before Augur bet");
        // a test bet, or one that never went out, places nothing
        for a in [AutoBet { test: true, ..auto.clone() }, AutoBet { status: "cancelled".into(), ..auto }] {
            assert_eq!(via(&[pick(7, Some(50), "home", 2300)], &[a], &HashMap::new())[&7].via, "manual");
        }
    }

    // --- the time call ---

    const DOUBLES: &str = "5000 on AWAY (max for you: 5000) - if it wins you get 6250 (1.25x), if it loses you get 0 | you can pick \
                           !time over or !time under (20s line): a right call doubles your fixed-rate profit, a wrong one halves it";
    const POOL: &str = "500 on AWAY (no amount, used 500) - if it wins you get 625 (1.25x) +~55 pool share (680 total so far, moves \
                        until lock), if it loses you get 0 | you can pick !time over or !time under (22s line) for a bigger fixed rate";

    #[test]
    fn reads_the_time_offer_from_the_bots_reply() {
        assert_eq!(time_offer(DOUBLES), Some(TimeOffer { line: 20, pool: false }));
        assert_eq!(time_offer(POOL), Some(TimeOffer { line: 22, pool: true }));
        assert_eq!(
            time_offer("3000 on HOME - you get 3600 (1.2x) [own-pal rate] | time call: !t o / !t u (16s)").map(|o| o.line),
            Some(16)
        );
        assert_eq!(time_offer("2300 on HOME - if it wins you get 2760 (1.2x), if it loses you get 0"), None, "no offer");
        assert_eq!(time_offer("4000 on HOME (12s left) | nothing else"), None, "a number in brackets elsewhere isn't a line");
    }

    #[test]
    fn decides_the_time_call() {
        let s = AutoBetSettings::default();
        assert_eq!(time_decide(&s, DOUBLES, (0, 0)), Ok((true, 20)), "no record yet: under");
        assert_eq!(time_decide(&s, DOUBLES, (20, 30)), Ok((false, 20)), "the record says over");
        assert_eq!(time_decide(&s, DOUBLES, (25, 25)), Ok((true, 20)), "a tie goes under");
        assert_eq!(time_decide(&s, POOL, (0, 0)), Ok((true, 22)), "pool-share bets too, by default");
        let fixed = AutoBetSettings { time_side: TimeSide::Over, ..Default::default() };
        assert_eq!(time_decide(&fixed, DOUBLES, (40, 10)), Ok((false, 20)), "a fixed side ignores the record");
        assert!(time_decide(&AutoBetSettings { time_on_pool_bets: false, ..Default::default() }, POOL, (0, 0)).is_err());
        assert!(time_decide(&AutoBetSettings { time_call: false, ..Default::default() }, DOUBLES, (0, 0)).is_err());
        assert!(time_decide(&s, "2300 on HOME - you get 2760 (1.2x)", (0, 0)).is_err(), "nothing offered");
        assert_eq!((time_command(true), time_command(false)), ("!t u", "!t o"));
    }

    #[test]
    fn waits_out_slow_mode_before_the_time_call() {
        let s = AutoBetSettings::default();
        assert_eq!(time_wait_secs(&s, Some(Some(5))), 7, "slow mode and the gap");
        assert_eq!(time_wait_secs(&s, Some(None)), 2, "slow mode off: the gap");
        assert_eq!(time_wait_secs(&s, None), 6, "Kick couldn't say");
    }

    /// The record `TimeSide::Auto` goes by: lines on bets that won, against their K.O. times.
    #[test]
    fn the_time_record_counts_lines_on_won_bets() {
        let conn = crate::db::open_memory().unwrap();
        // (pick won, K.O., reply)
        let fights =
            [(true, "0:15", DOUBLES), (true, "0:19", POOL), (true, "0:25", DOUBLES), (false, "0:10", DOUBLES), (true, "0:20", DOUBLES)];
        for (i, (won, ko, reply)) in fights.iter().enumerate() {
            let n = i as i64 + 1;
            conn.execute("INSERT INTO duels (id, winner, ko) VALUES (?1, ?2, ?3)", params![n, if *won { "home" } else { "away" }, ko])
                .unwrap();
            conn.execute("INSERT INTO predictions (id, pick, status, duel_id) VALUES (?1, 'home', 'settled', ?1)", [n]).unwrap();
            let id = claim(&conn, &AutoBet { claimed_at: n as u64, ..bet(n) }).unwrap().unwrap();
            update(&conn, id, "confirmed", None, 10).unwrap();
            set_line(&conn, id, "line", Some(reply)).unwrap();
        }
        // under: 0:15 v 20, 0:19 v 22; over: 0:25 v 20; the lost bet and the K.O. on the line don't count
        assert_eq!(time_record(&conn).unwrap(), (2, 1));
        assert_eq!(ko_secs("1:05"), Some(65.0));
    }

    #[test]
    fn the_time_call_is_kept_and_travels_with_its_bet() {
        let (mac, pc) = (crate::db::open_memory().unwrap(), crate::db::open_memory().unwrap());
        let id = claim(&mac, &bet(1)).unwrap().unwrap();
        set_time(&mac, id, Some("!t u"), Some(18), "waiting", None).unwrap();
        set_time(&mac, id, None, None, "confirmed", Some("time call: UNDER 18s")).unwrap();
        let b = for_call(&mac, 1).unwrap().unwrap();
        assert_eq!(
            (b.time_command.as_deref(), b.time_line, b.time_status.as_deref(), b.time_note.as_deref()),
            (Some("!t u"), Some(18), Some("confirmed"), Some("time call: UNDER 18s"))
        );
        let file = std::env::temp_dir().join(format!("augur-timecall-{}.jsonl", std::process::id()));
        export(&mac, &file).unwrap();
        import(&pc, &file, "mac").unwrap();
        assert_eq!(all(&pc).unwrap()[0].time_command.as_deref(), Some("!t u"));
        let _ = std::fs::remove_file(file);
        // a file from before time calls still reads
        let old: AutoBet = serde_json::from_str(r#"{"id":1,"prediction_id":1,"device":null,"remote_id":null,"home_owner":"a","away_owner":"b","home_pal":"x","away_pal":"y","side":"home","amount":1,"command":"!h","prob":0.7,"channel":"c","test":false,"status":"confirmed","reason":null,"claimed_at":1,"sent_at":null,"done_at":null,"line_id":null,"reply":null,"duel_id":null}"#).unwrap();
        assert_eq!(old.time_status, None);
    }

    /// Settled time calls are scored, and the payout checks the rule where no pool share hides it.
    #[test]
    fn scores_settled_time_calls() {
        let conn = crate::db::open_memory().unwrap();
        // (winner, K.O., reply, command, line, your result on the bet)
        type Fight<'a> = (&'a str, &'a str, &'a str, &'a str, u32, Option<i64>);
        let fights: [Fight; 8] = [
            ("home", "0:15", DOUBLES, "!t u", 20, Some(2500)),  // right: 1,250 fixed doubled
            ("home", "0:25", DOUBLES, "!t u", 20, Some(625)),   // wrong: halved
            ("home", "0:20", DOUBLES, "!t u", 20, Some(1250)),  // on the line: paid as without
            ("away", "0:15", DOUBLES, "!t u", 20, Some(-5000)), // the bet lost
            ("home", "0:15", POOL, "!t u", 22, Some(3000)),     // a pool share hides it: the rule's 125
            ("home", "0:15", DOUBLES, "!t u", 20, Some(1800)),  // paid short of the rule
            ("home", "0:15", DOUBLES, "!t u", 20, Some(4295)),  // a pool share the reply didn't show: the rule's
            ("home", "0:15", POOL, "!t u", 22, Some(150)),      // short of the rule even with its share: not paid
        ];
        for (i, (winner, ko, reply, command, line, result)) in fights.iter().enumerate() {
            let n = i as i64 + 1;
            conn.execute("INSERT INTO duels (id, winner, ko) VALUES (?1, ?2, ?3)", params![n, winner, ko]).unwrap();
            conn.execute("INSERT INTO predictions (id, pick, status, duel_id) VALUES (?1, 'home', 'settled', ?1)", [n]).unwrap();
            let amount = if *reply == POOL { 500 } else { 5000 };
            let id = claim(&conn, &AutoBet { amount, ..bet(n) }).unwrap().unwrap();
            update(&conn, id, "confirmed", None, 10).unwrap();
            set_line(&conn, id, "line", Some(reply)).unwrap();
            set_time(&conn, id, Some(command), Some(*line), "confirmed", None).unwrap();
            conn.execute(
                "INSERT INTO bets (seq, duel_id, backed, stake, result) VALUES (?1, ?1, 'home', ?2, ?3)",
                params![n, amount as i64, result.unwrap()],
            )
            .unwrap();
        }
        let notes = score_time_calls(&conn).unwrap();
        assert_eq!(notes.len(), 3, "the K.O. on the line and the payouts short of the rule: {notes:?}");
        assert!(notes[0].contains("on the line") && notes[1].contains("where the rule says +1250"), "{notes:?}");
        assert!(notes[2].contains("even with its pool share"), "{notes:?}");
        let got: Vec<_> = (1..=8)
            .map(|n| {
                let b = for_call(&conn, n).unwrap().unwrap();
                (b.time_outcome.unwrap(), b.time_extra.unwrap())
            })
            .collect();
        let want = [
            ("right", 1250),
            ("wrong", -625),
            ("level", 0),
            ("bet lost", 0),
            ("right", 125),
            ("right", 550),
            ("right", 1250),
            ("right", 0),
        ];
        assert_eq!(got, want.map(|(o, x)| (o.to_string(), x)));
        assert!(for_call(&conn, 5).unwrap().unwrap().time_check.unwrap().contains("pool share hides"));
        assert!(for_call(&conn, 7).unwrap().unwrap().time_check.unwrap().contains("the reply didn't show"));
        assert!(for_call(&conn, 8).unwrap().unwrap().time_check.unwrap().contains("doesn't look paid"));
        assert_eq!(score_time_calls(&conn).unwrap(), Vec::<String>::new(), "each is scored once");
        // scored again under a newer rule (as the store's migration does): the same scores, but no repeat in the log
        conn.execute("UPDATE auto_bets SET time_outcome = NULL, time_extra = NULL, time_check = NULL", []).unwrap();
        assert_eq!(score_time_calls(&conn).unwrap(), Vec::<String>::new(), "each payout is logged once");
        assert_eq!(for_call(&conn, 2).unwrap().unwrap().time_outcome.as_deref(), Some("wrong"));
        assert_eq!(fixed_rate("you get 5650 (1.13x) [own-pal rate 1.13x not 1.25x]"), Some(1.13));
    }

    /// The bot's answer gives the rates ("1.5x and 1.13x" on a 1.25x bet), which the rule then uses; without it, a
    /// right call doubles the fixed-rate profit and a wrong one halves it.
    #[test]
    fn the_rule_takes_the_bots_rates() {
        let answer =
            "time call UNDER: a K.O. before 20s. If your pick wins, a right call pays 1.5x and a wrong one 1.13x (plus pool share).";
        assert_eq!(time_rule("right", 5000, 1.25, answer), 1250);
        assert_eq!(time_rule("wrong", 5000, 1.25, answer), -600);
        assert_eq!(time_rule("wrong", 5000, 1.25, ""), -625);
        assert_eq!(time_rule("level", 5000, 1.25, answer), 0);
    }

    /// What your picks panel said a time call cost stands, with or without the payout, and replaces the rule's.
    #[test]
    fn the_sites_word_on_a_time_call_stands() {
        let conn = crate::db::open_memory().unwrap();
        let opened = 1_796_402_694_934_u64;
        conn.execute("INSERT INTO duels (id, winner, ko) VALUES (1, 'home', '0:26')", []).unwrap();
        conn.execute("INSERT INTO predictions (id, pick, status, duel_id) VALUES (1, 'home', 'settled', 1)", []).unwrap();
        let b = AutoBet { amount: 5000, home_owner: "player-03".into(), claimed_at: opened + 37_000, ..bet(1) };
        let id = claim(&conn, &b).unwrap().unwrap();
        update(&conn, id, "confirmed", None, opened + 40_000).unwrap();
        set_line(&conn, id, "line", Some(POOL)).unwrap();
        set_time(&conn, id, Some("!t u"), Some(20), "confirmed", Some("a right call pays 1.5x and a wrong one 1.13x")).unwrap();
        // scored by the rule first (the payout came before the panel was read)
        conn.execute("INSERT INTO bets (seq, duel_id, backed, stake, result) VALUES (1, 1, 'home', 5000, 2699)", []).unwrap();
        score_time_calls(&conn).unwrap();
        let b = for_call(&conn, 1).unwrap().unwrap();
        assert_eq!((b.time_outcome.as_deref(), b.time_extra), (Some("wrong"), Some(-600)));
        let page = std::fs::read_to_string(format!("{}/tests/pages/pick-after.html", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let first = std::fs::read_to_string(format!("{}/tests/pages/pick-locked.html", env!("CARGO_MANIFEST_DIR"))).unwrap();
        for p in [first, page] {
            crate::pool::record(&conn, &crate::pool::parse_panel(&p).unwrap(), opened + 600_000).unwrap();
        }
        score_time_calls(&conn).unwrap();
        let b = for_call(&conn, 1).unwrap().unwrap();
        assert_eq!((b.time_outcome.as_deref(), b.time_extra), (Some("wrong"), Some(-601)), "the site's word replaces the rule's");
        assert!(b.time_check.unwrap().starts_with("stated by the site: K.O. 0:26"));
    }

    #[test]
    fn bot_answers_a_time_call() {
        let line = |id: &str, user: &str, content: &str, to: Option<(&str, &str)>| Line {
            id: id.into(),
            at: 100_000,
            user: user.into(),
            content: content.into(),
            reply_to: to.map(|_| "1".into()),
            reply_to_user: to.map(|(u, _)| u.into()),
            reply_to_content: to.map(|(_, c)| c.into()),
        };
        let lines =
            vec![line("1", "player-01", "!t u", None), line("2", "botty", "time call locked: UNDER 18s", Some(("player-01", "!t u")))];
        assert_eq!(bot_answer(&lines, "Player-01", "!T U", 99_000).map(|l| l.id.as_str()), Some("2"));
        assert!(bot_answer(&lines, "player-01", "!t o", 99_000).is_none(), "the other side isn't this call");
        assert!(bot_answer(&lines, "player-01", "!t u", 200_000).is_none(), "an older answer isn't this call");
        // by your line's id alone, when the reply doesn't say who it answers
        let by_id = vec![lines[0].clone(), Line { reply_to_user: None, reply_to_content: None, ..lines[1].clone() }];
        assert_eq!(bot_answer(&by_id, "player-01", "!t u", 99_000).map(|l| l.id.as_str()), Some("2"));
    }

    /// Kick's replies as they really come, from the history and the live connection: the bot's answer is found.
    #[test]
    fn finds_the_bots_answer_in_kicks_real_replies() {
        let page = |n: &str| std::fs::read_to_string(format!("{}/tests/pages/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        for lines in [kick::parse_history(&page("kick-history.json")).unwrap(), kick::parse_frames(&page("kick-frames.txt"))] {
            let sent = lines.iter().find(|l| l.content == "!t u").unwrap();
            let mut gone = lines.clone();
            gone.retain(|l| l.content != "!t u");
            for lines in [&lines, &gone] {
                let answer = bot_answer(lines, "Player-01", "!t u", sent.at).expect("the bot answered");
                assert!(answer.content.starts_with("time call UNDER"));
            }
        }
        let frames = kick::parse_frames(&page("kick-frames.txt"));
        assert!(bot_took(&frames, "player-01", "!h all", frames[0].at).is_some_and(|r| r.content.starts_with("5000 on HOME")));
    }
}
