//! What each page is sent, built from the store without the desktop app, so the app's commands, `augur ui-fixtures`
//! (the data the headless UI tests render) and anything else share one version.

use std::collections::HashMap;

use augur_engine::autobet;
use augur_engine::backfill::Progress;
use augur_engine::bets::{self, Comparison};
use augur_engine::history::{self, Backtest};
use augur_engine::predict::{self, Prediction};
use augur_engine::reroll::{self, Advice};
use augur_engine::revisions;
use augur_engine::site::{self, BoxPal, QueueItem, RerollPanel};
use augur_engine::stake::{Stake, StakeSettings};
use augur_engine::{db, learn, model, rusqlite};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use augur_engine::Result as R;

#[derive(Clone, Debug, Default, Serialize)]
pub struct LastResult {
    pub home_pal: String,
    pub away_pal: String,
    pub winner_pal: String,
    pub right: bool,
    pub prob: f64,
    pub ko: Option<String>,
    pub hp_left: Option<u32>,
}

/// What the Live tab and the popover show.
#[derive(Clone, Debug, Default, Serialize)]
pub struct LiveView {
    pub title: String,
    pub live: bool,
    pub picks_open: bool,
    pub prediction: Option<Prediction>,
    /// what to bet on the pick, and the chat command for it
    pub stake: Option<Stake>,
    pub queue: Vec<QueueItem>,
    pub last_result: Option<LastResult>,
    pub synced_at: u64,
    pub error: Option<String>,
    /// today's calls: (right, total)
    pub today: (usize, usize),
    /// what your bets settled today made (None: none settled yet)
    pub today_profit: Option<i64>,
    /// a fresh install that hasn't chosen yet: import a backup, or start fresh
    pub first_run: bool,
    /// between duels and off air: how the last stream went
    pub off_air: Option<OffAir>,
    /// the call on the duel that's up, broken down like a settled one in History (no fight yet)
    pub detail: Option<CallDetail>,
    /// the site's clock at the last check (ms), to tell how long picks have been open
    pub site_now: Option<u64>,
    /// the fight that's on (or just finished): its hits so far, for the "who's ahead" chart
    pub fight: Option<site::LiveFight>,
    /// the live loop stalled this session and was started again: when, for how long and on what (calls were missed)
    pub stalled: Option<String>,
}

/// What the popover and Live show when no duel is up.
#[derive(Clone, Debug, Default, Serialize)]
pub struct OffAir {
    /// the last stream day with calls: date, right, total, best run
    pub last_stream: Option<(String, usize, usize, usize)>,
    /// on that day's calls you bet: what you made, and what following Augur would have
    pub last_bets: Option<(i64, i64)>,
    /// what all your bets settled that day made (Live's pills when off air)
    pub last_profit: Option<i64>,
    /// every call: right, total
    pub all_time: (usize, usize),
    /// the latest calls, newest first: (pal called, the other pal, right, the chance it gave)
    pub recent: Vec<(String, String, bool, f64)>,
    /// the latest stream days, oldest first: (date, right, total)
    pub days: Vec<(String, usize, usize)>,
    /// what's stored: duels, fight tapes, species, your bets
    pub store: (i64, i64, i64, i64),
}

/// The call on the fight that has just ended, read from the HUD while the site's recent list catches up (a minute or
/// two, by which time the next duel is often up).
#[derive(Clone, Debug)]
pub struct JustFinished {
    pub call: i64,
    pub result: LastResult,
    /// the pal called and the other one
    pub pick: (String, String),
}

/// None once the call is settled, or if Augur didn't call the fight.
pub fn just_finished(conn: &Connection, f: &site::Finished) -> R<Option<JustFinished>> {
    let Some((call, pick, prob)) = db::waiting_call(conn, &f.home_owner, &f.away_owner)? else { return Ok(None) };
    let pal = |side: &str| if side == "home" { f.home_pal.clone() } else { f.away_pal.clone() };
    let other = if pick == "home" { "away" } else { "home" };
    Ok(Some(JustFinished {
        call,
        result: LastResult {
            home_pal: f.home_pal.clone(),
            away_pal: f.away_pal.clone(),
            winner_pal: pal(&f.winner),
            right: pick == f.winner,
            prob,
            ko: f.ko.clone(),
            hp_left: f.winner_hp_left,
        },
        pick: (pal(&pick), pal(other)),
    }))
}

impl OffAir {
    /// Counts in a call that has finished but isn't settled yet (`day`: today), so Live isn't a fight behind.
    pub fn with_finished(mut self, j: &JustFinished, day: &str) -> Self {
        let right = j.result.right as usize;
        self.recent.insert(0, (j.pick.0.clone(), j.pick.1.clone(), j.result.right, j.result.prob));
        self.recent.truncate(RECENT_CALLS);
        self.all_time = (self.all_time.0 + right, self.all_time.1 + 1);
        match &mut self.last_stream {
            Some((d, r, total, _)) if d == day => (*r, *total) = (*r + right, *total + 1),
            _ => self.last_stream = Some((day.to_string(), right, 1, right)),
        }
        self
    }
}

/// Enough latest calls to fill Live's list when off air (the popover shows the first few).
const RECENT_CALLS: usize = 10;

/// How the last stream went, for the quiet times.
pub fn off_air(conn: &Connection, staking: &StakeSettings) -> R<OffAir> {
    let calls = db::settled(conn)?;
    let all = history::tally(&calls, None);
    let mut out = OffAir { all_time: (all.right, all.total), ..Default::default() };
    let dated: Vec<_> = all.by_day.iter().filter(|(d, ..)| !d.is_empty()).cloned().collect();
    out.days = dated[dated.len().saturating_sub(10)..].to_vec();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    out.store = (
        count("SELECT COUNT(*) FROM duels"),
        count("SELECT COUNT(DISTINCT duel_id) FROM hits"),
        count("SELECT COUNT(*) FROM species"),
        count("SELECT COUNT(*) FROM bets"),
    );
    if let Some((day, right, total)) = all.by_day.iter().rev().find(|(d, ..)| !d.is_empty()).cloned() {
        let on_day: Vec<db::CallRecord> =
            calls.iter().filter(|c| c.fought_at.as_deref().is_some_and(|f| f.starts_with(&day))).cloned().collect();
        out.last_profit = bets::profit_on(conn, &day)?;
        out.last_stream = Some((day, right, total, history::tally(&on_day, None).best_run));
        let synced = db::meta_get(conn, "bets_synced_at")?.and_then(|v| v.parse().ok()).unwrap_or(0);
        let c = bets::compare(&on_day, &db::bets(conn)?, staking, &bets::odds(conn)?, synced);
        if c.bet_on > 0 {
            out.last_bets = Some((c.yours, c.augur));
        }
    }
    out.recent = calls
        .iter()
        .rev()
        .take(RECENT_CALLS)
        .map(|c| {
            let (pick, other) = if c.pick == "home" { (&c.home_pal, &c.away_pal) } else { (&c.away_pal, &c.home_pal) };
            (pick.clone(), other.clone(), c.right(), c.prob)
        })
        .collect();
    Ok(out)
}

/// YYYY-MM-DD (UTC) for a Unix time, without a date library.
pub fn civil_date(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", yoe + era * 400 + (m <= 2) as i64, m, d)
}

#[derive(Serialize)]
pub struct HistoryView {
    pub tally: history::Tally,
    pub calls: Vec<db::CallRecord>,
    pub rescored_right: usize,
    pub rescored_total: usize,
}

/// A range's days as YYYY-MM-DD: the first, and the day it stops before (None: open). "today", "yesterday", "week" or
/// "all".
fn days(range: &str, now_secs: u64) -> (Option<String>, Option<String>) {
    let today = civil_date(now_secs);
    match range {
        "today" => (Some(today), None),
        "yesterday" => (Some(civil_date(now_secs.saturating_sub(86_400))), Some(today)),
        "week" => (Some(civil_date(now_secs.saturating_sub(7 * 86_400))), None),
        _ => (None, None),
    }
}

/// Whether a duel fought at `at` (ISO, as the site gives it) falls in the range's days.
fn in_days(at: &str, (from, until): &(Option<String>, Option<String>)) -> bool {
    from.as_deref().is_none_or(|f| at >= f) && until.as_deref().is_none_or(|u| at < u)
}

/// Settled calls fought in the range.
fn calls_in(conn: &Connection, range: &str, now_secs: u64) -> R<Vec<db::CallRecord>> {
    let days = days(range, now_secs);
    Ok(db::settled(conn)?.into_iter().filter(|c| in_days(c.fought_at.as_deref().unwrap_or(""), &days)).collect())
}

/// range: "today", "yesterday", "week" or "all"; now_secs: the current Unix time.
pub fn history_view(conn: &Connection, s: &model::Settings, range: &str, now_secs: u64) -> R<HistoryView> {
    let calls = calls_in(conn, range, now_secs)?;
    let (_, rescored_right, rescored_total) = history::evaluate(&calls, s);
    let tally = history::tally(&calls, None);
    let mut calls = calls;
    calls.reverse();
    for c in calls.iter_mut() {
        c.fighters = None; // the list doesn't need them
    }
    Ok(HistoryView { tally, calls, rescored_right, rescored_total })
}

#[derive(Serialize)]
pub struct BetsView {
    pub comparison: Comparison,
    pub balance: Option<u64>,
    /// when the picks list was last read (ms), None before the first import
    pub synced_at: Option<u64>,
    pub stored: usize,
    pub import: Progress,
    /// auto betting's record, newest first (the latest 40): what it bet, skipped or cancelled, and why
    pub auto_bets: Vec<autobet::AutoBet>,
    /// every scored time call: right, wrong, on the line, on lost bets, and what they added
    pub time_calls: (usize, usize, usize, usize, i64),
}

/// The developer's bets next to Augur's calls in the range. Bets on fights Augur didn't call count in the range when
/// their duel's date is known (all of them for "all").
pub fn bets_view(conn: &Connection, s: &StakeSettings, range: &str, now_secs: u64, import: Progress) -> R<BetsView> {
    let calls = calls_in(conn, range, now_secs)?;
    let days = days(range, now_secs);
    let dates: std::collections::HashMap<u64, Option<String>> = conn
        .prepare("SELECT b.seq, d.fought_at FROM bets b LEFT JOIN duels d ON d.id = b.duel_id")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let bets: Vec<_> = db::bets(conn)?
        .into_iter()
        .filter(|b| days == (None, None) || dates.get(&b.seq).cloned().flatten().is_some_and(|d| in_days(&d, &days)))
        .collect();
    let synced_at = db::meta_get(conn, "bets_synced_at")?.and_then(|v| v.parse().ok());
    let balance = bets::balance(conn);
    let mut comparison = bets::compare(&calls, &bets, s, &bets::odds(conn)?, synced_at.unwrap_or(0));
    let autos = autobet::all(conn)?;
    label_bets(conn, &mut comparison.fights, &autos)?;
    mark_auto_skips(&mut comparison.fights, &autos);
    comparison.staking = bets::staking_periods(&comparison.fights);
    comparison.fights.truncate(200);
    let stored = conn.query_row("SELECT COUNT(*) FROM bets", [], |r| r.get::<_, i64>(0))? as usize;
    let scored: Vec<_> = autos.iter().filter(|a| a.time_outcome.is_some()).collect();
    let count = |o: &str| scored.iter().filter(|a| a.time_outcome.as_deref() == Some(o)).count();
    let time_calls = (count("right"), count("wrong"), count("level"), count("bet lost"), scored.iter().filter_map(|a| a.time_extra).sum());
    Ok(BetsView { comparison, balance, synced_at, stored, import, auto_bets: autos.into_iter().take(40).collect(), time_calls })
}

/// Marks each bet as Augur's (auto betting) or yours, once Augur has bet at least once.
fn label_bets(conn: &Connection, fights: &mut [bets::Fight], autos: &[autobet::AutoBet]) -> R<()> {
    if !autos.iter().any(|a| a.went_out() && !a.test) {
        return Ok(());
    }
    let seen: HashMap<u64, u64> = conn
        .prepare("SELECT seq, COALESCE(seen_at, 0) FROM bets")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?.max(0) as u64)))?
        .collect::<rusqlite::Result<_>>()?;
    let via = autobet::via(&db::bets(conn)?, autos, &seen);
    for f in fights.iter_mut() {
        f.via = f.seq.and_then(|q| via.get(&q).cloned());
    }
    Ok(())
}

/// A call you missed that auto betting sat out says why, so History shows it wasn't simply let go.
fn mark_auto_skips(fights: &mut [bets::Fight], autos: &[autobet::AutoBet]) {
    for f in fights.iter_mut().filter(|f| f.label == bets::Label::Missed) {
        // this computer's record by its call; another computer's by the duel
        let skip = autos.iter().filter(|a| a.status == "skipped").find(|a| {
            (a.device.is_none() && a.prediction_id.is_some() && a.prediction_id == f.call_id)
                || (a.duel_id.is_some() && a.duel_id == f.duel_id)
        });
        f.auto_skipped = skip.map(|a| a.reason.clone().unwrap_or_else(|| "skipped".into()));
    }
}

// --- You › Pals: your own box, what a reroll would do for each pal, and the reroll itself ---

/// One of your pals, its next reroll's price (once its panel has been read) and what a reroll would do for it.
#[derive(Clone, Debug, Serialize)]
pub struct OwnPal {
    #[serde(flatten)]
    pub pal: BoxPal,
    pub price: Option<u64>,
    pub advice: Option<Advice>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct OwnBoxView {
    pub name: Option<String>,
    pub signed_in: bool,
    pub pals: Vec<OwnPal>,
    pub error: Option<String>,
    pub balance: Option<u64>,
    /// every pal's price has been read (they're read one at a time after the box shows)
    pub priced: bool,
}

/// Your box with each pal's advice at its price (or a typical first price, until it's read).
pub fn own_box_view(
    conn: &Connection,
    s: &model::Settings,
    name: Option<String>,
    pals: Result<Vec<BoxPal>, String>,
    prices: &HashMap<String, u64>,
) -> OwnBoxView {
    let (pals, error) = match pals {
        Ok(p) => (p, None),
        Err(e) => (vec![], Some(e)),
    };
    let priced = pals.iter().all(|p| p.id.as_ref().is_none_or(|id| prices.contains_key(id)));
    let pals = pals
        .into_iter()
        .map(|pal| {
            let price = pal.id.as_ref().and_then(|id| prices.get(id).copied());
            let advice = reroll::matchups(conn, &pal).ok().flatten().map(|m| m.advise(s, price));
            OwnPal { pal, price, advice }
        })
        .collect();
    OwnBoxView { name, signed_in: true, pals, error, balance: bets::balance(conn), priced }
}

/// One pal's reroll panel as the You tab shows it: the pal, the panel, each roll's win chance, and which of the
/// site's choices Augur would take after a roll ("keep" the new roll or "stay" with the old).
#[derive(Clone, Debug, Serialize)]
pub struct RerollSheet {
    pub id: String,
    pub pal: OwnPal,
    pub panel: RerollPanel,
    pub wins: Vec<Option<f64>>,
    pub recommend: Option<String>,
}

pub fn reroll_sheet(conn: &Connection, s: &model::Settings, id: &str, pal: &BoxPal, mut panel: RerollPanel) -> RerollSheet {
    let m = reroll::matchups(conn, pal).ok().flatten();
    // a reroll just kept: the panel has the new IVs before the box is read again, so the advice goes by them
    let ivs = ["HP", "ATK", "DEF"].map(|k| pal.stats.get(k).map_or(0.0, |s| s.1));
    // a stat the panel's reader couldn't make out, on the roll labelled as the IVs you have, is the box's. Any other
    // roll's (a new roll, one just kept before the box is read again) can't be known: that roll gets no win chance,
    // and Augur doesn't pick between it and another
    if let Some((_, have)) = old_roll(&panel).and_then(|i| panel.rolls.get_mut(i)) {
        for (v, k) in have.iter_mut().zip(["HP", "ATK", "DEF"]) {
            if let (true, Some(st)) = (v.is_nan(), pal.stats.get(k)) {
                *v = st.1;
            }
        }
    }
    let read = |ivs: &[f64; 3]| ivs.iter().all(|v| v.is_finite());
    let m = match (&panel.rolls[..], m) {
        ([(_, now)], Some(m)) if *now != ivs && now.iter().all(|v| *v > 0.0) => Some(m.with_ivs(*now)),
        (_, m) => m,
    };
    let wins: Vec<Option<f64>> = panel.rolls.iter().map(|(_, ivs)| m.as_ref().filter(|_| read(ivs)).map(|m| m.win(s, *ivs))).collect();
    // after a roll: the roll you have (labelled "now", or the first) against the new one
    let ops: Vec<&str> = panel.forms.iter().map(|f| f.op()).collect();
    let old = old_roll(&panel).unwrap_or(0);
    let recommend = (panel.rolls.len() >= 2 && ops.contains(&"keep") && ops.contains(&"stay") && panel.rolls.iter().all(|(_, r)| read(r)))
        .then(|| {
            let new = if old == panel.rolls.len() - 1 { 0 } else { panel.rolls.len() - 1 };
            let score = |i: usize| wins[i].unwrap_or_else(|| panel.rolls[i].1.iter().sum::<f64>() / 300.0);
            if score(new) > score(old) { "keep" } else { "stay" }.to_string()
        });
    let price = panel.price();
    let advice = m.map(|m| m.advise(s, price));
    RerollSheet { id: id.into(), pal: OwnPal { pal: pal.clone(), price, advice }, panel, wins, recommend }
}

/// Which of the panel's rolls is labelled as the IVs you have ("Your IVs now").
fn old_roll(panel: &RerollPanel) -> Option<usize> {
    panel.rolls.iter().position(|(l, _)| ["now", "old", "current", "before"].iter().any(|w| l.to_lowercase().contains(w)))
}

/// The You tab: your signed-in profile as the picks list import last read it, and your bets next to Augur's.
#[derive(Serialize)]
pub struct YouView {
    pub name: Option<String>,
    pub page: Option<augur_engine::site::AccountPage>,
    /// when the profile was read (ms)
    pub read_at: Option<u64>,
    pub comparison: Comparison,
    /// Augur's calls: right, total
    pub augur_calls: (usize, usize),
    /// your pet and your Hall, as last read
    pub pet: Option<augur_engine::site::Pet>,
    pub hall: Option<augur_engine::site::Hall>,
}

pub fn you_view(conn: &Connection, s: &StakeSettings) -> R<YouView> {
    let page = bets::account_page(conn);
    let synced = db::meta_get(conn, "bets_synced_at")?.and_then(|v| v.parse().ok()).unwrap_or(0);
    let calls = db::settled(conn)?;
    let t = history::tally(&calls, None);
    let mut comparison = bets::compare(&calls, &db::bets(conn)?, s, &bets::odds(conn)?, synced);
    comparison.fights.clear();
    Ok(YouView {
        name: db::meta_get(conn, "account")?,
        read_at: page.as_ref().map(|(_, at)| *at),
        page: page.map(|(p, _)| p),
        comparison,
        augur_calls: (t.right, t.total),
        pet: db::meta_get(conn, "pet_page")?.and_then(|p| serde_json::from_str(&p).ok()).flatten(),
        hall: db::meta_get(conn, "hall_page")?.and_then(|h| serde_json::from_str(&h).ok()).flatten(),
    })
}

#[derive(Serialize)]
pub struct BoxPalView {
    #[serde(flatten)]
    pub pal: BoxPal,
    /// how often it beats a typical pal on stats
    pub rating: f64,
}

#[derive(Serialize)]
pub struct PlayerView {
    pub detail: history::PlayerDetail,
    pub roster: Vec<BoxPalView>,
    pub roster_error: Option<String>,
    pub rerolled_pals: u32,
}

/// roster: the player's pal box from their profile page, or why it couldn't be read.
pub fn player_view(conn: &Connection, s: &model::Settings, name: &str, roster: R<Vec<BoxPal>>) -> R<PlayerView> {
    let detail = history::player(conn, name)?;
    let (roster, roster_error) = match roster {
        Ok(r) => (r, None),
        Err(err) => (vec![], Some(err.to_string())),
    };
    let rerolled_pals = roster.iter().filter(|p| p.rerolls > 0).count() as u32;
    let roster = roster
        .into_iter()
        .map(|p| {
            let st = |k: &str| p.stats.get(k).copied().unwrap_or((0.0, 0.0));
            let rating = history::box_rating(conn, s, &p.pal, st("HP").0, st("ATK").0, st("DEF").0, &p.passives).unwrap_or(0.5);
            BoxPalView { pal: p, rating }
        })
        .collect();
    Ok(PlayerView { detail, roster, roster_error, rerolled_pals })
}

#[derive(Serialize)]
pub struct ModelView {
    pub settings: model::Settings,
    pub live_loss: f64,
    pub live_right: usize,
    pub live_total: usize,
    pub calls_right: usize,
    pub calibration: Option<(usize, usize, f64, f64)>,
    pub backtest: Option<Backtest>,
    /// the algorithm's eras (version or settings changes), newest first, and how each did
    pub eras: Vec<history::Era>,
    /// the model's last self-tuning run, and the changes it has kept (newest first)
    pub learned: Option<learn::Learned>,
    pub changes: Vec<learn::Change>,
    /// false while you've set the model yourself (Settings › Model)
    pub auto: bool,
    pub duels: i64,
    pub tapes: i64,
    pub hits: i64,
    pub species: i64,
    pub backfill: Progress,
    pub synced_at: u64,
    pub unlisted: Vec<history::UnlistedLeader>,
}

/// backtest: a cached run for these settings, if there is one (otherwise it's run, about a second).
pub fn model_view(
    conn: &Connection,
    s: &model::Settings,
    auto: bool,
    backtest: Option<Backtest>,
    backfill: Progress,
    synced_at: u64,
) -> R<ModelView> {
    let calls = db::settled(conn)?;
    let (live_loss, live_right, live_total) = history::evaluate(&calls, s);
    let backtest = match backtest {
        Some(b) => b,
        None => history::backtest(conn, s)?,
    };
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    Ok(ModelView {
        calibration: history::calibration(conn, &calls, s)?,
        calls_right: calls.iter().filter(|c| c.right()).count(),
        settings: s.clone(),
        live_loss,
        live_right,
        live_total,
        backtest: Some(backtest),
        eras: history::eras(&calls).into_iter().take(4).collect(),
        learned: learn::load(conn),
        changes: learn::changes(conn),
        auto,
        duels: count("SELECT COUNT(*) FROM duels"),
        tapes: count("SELECT COUNT(DISTINCT duel_id) FROM hits"),
        hits: count("SELECT COUNT(*) FROM hits"),
        species: count("SELECT COUNT(*) FROM species"),
        backfill,
        synced_at,
        unlisted: history::unlisted_leaders(conn, 300.0, 6)?,
    })
}

// --- one call's breakdown ---

/// A call opened from History: the call and its duel, how the fight went (from its tape), and how the model came to
/// its pick (the three factors on the log-odds scale, re-run with the settings the call was made with).
#[derive(Clone, Debug, Serialize)]
pub struct CallDetail {
    /// with its fighters as seen before the bell (None for calls logged before fighters were kept)
    pub call: db::CallRecord,
    /// each pal's art: [home, away]
    pub slugs: [String; 2],
    /// where each side's stats came from ("shown", "from their box", "guessed (…)"); empty when not recorded
    pub stats_from: [String; 2],
    /// for a call that's up: the lookups it went without because palduels.com changed their pages
    pub missing: Vec<String>,
    /// some stats were hidden until the bell and guessed
    pub estimated: bool,
    /// the chat command Augur suggested, e.g. !h 2300
    pub stake_cmd: Option<String>,
    /// the model settings the call was made with (None: not saved with it; today's defaults stand in)
    pub settings: Option<model::Settings>,
    pub fight: Option<FightView>,
    pub model: Option<ModelCall>,
    /// each side's moves as the model saw them against the other: [home, away] (empty without fighters)
    pub sides: Vec<SideDetail>,
    /// the money on it, as Your bets lines it up: Augur's stake and what it made, your bet and what it made (None for
    /// a call that's up, or one left out of the money because it was overwritten after the fight)
    pub bet: Option<bets::Fight>,
    /// the picks list has been read at least once, so "no bet" means you didn't bet
    pub bets_read: bool,
    /// auto betting on this call: what it did and why
    pub auto_bet: Option<autobet::AutoBet>,
    /// each version of the call while its fight was up, first first (empty for a call that's up)
    pub revisions: Vec<revisions::Revision>,
    /// the stream read for a hidden side: what it showed or why it couldn't, and the frame
    pub stream_reads: Vec<augur_engine::stream::StreamRead>,
}

/// The duel as it was fought.
#[derive(Clone, Debug, Serialize)]
pub struct FightView {
    pub id: u64,
    pub fought_at: Option<String>,
    pub ko: Option<String>,
    /// the K.O. in seconds, from ko
    pub ko_secs: Option<u32>,
    pub winner_hp_left: Option<u32>,
    pub casts: [u32; 2],
    /// the tape, one row per hit; empty for duels stored without one
    pub hits: Vec<site::Hit>,
    /// each side's HP over the fight, from 100%: [(seconds, % left)] for [home, away]
    pub hp: [Vec<(u32, f64)>; 2],
    /// the damage each side dealt, by move, biggest first: [home, away]
    pub moves: [Vec<MoveDamage>; 2],
    /// the hardest hits of the fight, biggest first
    pub biggest: Vec<site::Hit>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MoveDamage {
    /// "" for unnamed hits (likely damage over time)
    pub name: String,
    pub hits: u32,
    /// % of the other side's HP, all hits together, and the biggest one
    pub total: f64,
    pub max: f64,
    /// from the side's listed moves, when it's one of them
    pub el: Option<String>,
    pub power: Option<f64>,
    /// the type multiplier against the other side (above 1: a type edge)
    pub mult: Option<f64>,
}

/// The model's sum: each factor's home win chance and what it adds on the log-odds scale (positive leans home).
#[derive(Clone, Debug, Serialize)]
pub struct ModelCall {
    pub factors: Vec<Factor>,
    /// the factors added up (log-odds toward home), and as a chance (after `doubt`)
    pub total: f64,
    pub p_home: f64,
    /// the total was divided by this for moves the site doesn't list (1: not at all)
    pub doubt: f64,
    /// then the home side's edge was added (log-odds; 0 until the learner finds one)
    pub home_edge: f64,
    /// the model re-run on the call's fighters with its settings (None without fighters or records)
    pub score: Option<model::Score>,
    /// the factors came from that re-run, not the call as stored (older calls didn't keep them)
    pub rescored: bool,
    /// what went into the stats factor, each on the same log-odds scale (positive leans home); they add up to it
    pub parts: Vec<Part>,
    /// one sentence on what swung the call most, and what pulled against it
    pub summary: String,
}

/// One input to the stats factor: HP, Attack, Defence, move power, type edges, unlisted moves or cooldowns.
#[derive(Clone, Debug, Serialize)]
pub struct Part {
    pub key: String,
    pub label: String,
    /// log-odds toward home
    pub logit: f64,
    /// in words: "9,383 HP against 7,618"
    pub detail: String,
    /// each side's figure, for the summary: [home, away]
    #[serde(skip)]
    pub values: [String; 2],
}

/// The stats factor taken apart. Its log-odds are steepness × ln(home's time to be knocked out ÷ away's), and with
/// time = HP × Defence ÷ (Attack × move strength) that is a sum of one log ratio per input.
fn stats_parts(s: &model::Settings, h: &model::Fighter, a: &model::Fighter) -> Vec<Part> {
    let k = s.stats_steepness;
    let lr = |x: f64, y: f64| if x > 0.0 && y > 0.0 { k * (x / y).ln() } else { 0.0 };
    let neutral: Vec<String> = vec![];
    let power = |f: &model::Fighter| model::strength(s, &f.skills, &neutral) / model::type_mult(s, "neutral", &neutral);
    let edge =
        |f: &model::Fighter, them: &model::Fighter| model::strength(s, &f.skills, &them.types) / model::strength(s, &f.skills, &neutral);
    let pace = |f: &model::Fighter| f.speed.powf(s.cooldown_exp / 0.5);
    let n = |x: f64| fmt_n(x);
    let mut parts = vec![
        Part {
            key: "hp".into(),
            label: "HP".into(),
            logit: lr(h.hp, a.hp),
            detail: format!("{} HP against {}", n(h.hp), n(a.hp)),
            values: [n(h.hp), n(a.hp)],
        },
        Part {
            key: "atk".into(),
            label: "Attack".into(),
            logit: lr(h.atk, a.atk),
            detail: format!("Attack {} against {}", n(h.atk), n(a.atk)),
            values: [n(h.atk), n(a.atk)],
        },
        Part {
            key: "def".into(),
            label: "Defence".into(),
            logit: lr(h.def, a.def),
            detail: format!("Defence {} against {}", n(h.def), n(a.def)),
            values: [n(h.def), n(a.def)],
        },
        Part {
            key: "power".into(),
            label: "Move power".into(),
            logit: lr(power(h), power(a)),
            detail: format!("move power {:.1} against {:.1}", power(h), power(a)),
            values: [format!("{:.1}", power(h)), format!("{:.1}", power(a))],
        },
        Part {
            key: "type".into(),
            label: "Type edges".into(),
            logit: lr(edge(h, a), edge(a, h)),
            detail: format!("moves hit ×{:.2} for {} against ×{:.2} for {}", edge(h, a), h.pal, edge(a, h), a.pal),
            values: [format!("×{:.2}", edge(h, a)), format!("×{:.2}", edge(a, h))],
        },
        Part {
            key: "unlisted".into(),
            label: "Unlisted moves".into(),
            logit: lr(h.hidden_boost, a.hidden_boost),
            detail: format!("unlisted moves ×{:.2} for {} against ×{:.2} for {}", h.hidden_boost, h.pal, a.hidden_boost, a.pal),
            values: [format!("×{:.2}", h.hidden_boost), format!("×{:.2}", a.hidden_boost)],
        },
        Part {
            key: "cooldown".into(),
            label: "Cooldowns".into(),
            logit: lr(pace(h), pace(a)),
            detail: format!("cooldown passives ×{:.2} for {} against ×{:.2} for {}", pace(h), h.pal, pace(a), a.pal),
            values: [format!("×{:.2}", pace(h)), format!("×{:.2}", pace(a))],
        },
    ];
    parts.retain(|p| p.logit.abs() > 0.005);
    parts.sort_by(|x, y| y.logit.abs().total_cmp(&x.logit.abs()));
    parts
}

fn fmt_n(x: f64) -> String {
    let v = x.round() as i64;
    let s = v.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if v < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// A sentence or two: the input that pushed hardest toward the pick, the strongest one against it, and how it ended.
/// Each figure leads with the side it helped: "Species records counted most for Grizzbolt: 58–20 against
/// Mammorest's 48–65."
fn summary(c: &db::CallRecord, parts: &[Part], factors: &[Factor]) -> String {
    let pal = |home: bool| if home { c.home_pal.as_str() } else { c.away_pal.as_str() };
    let toward_home = c.pick == "home";
    // a fight still to come is told in the present, and has no result to set against the call
    let settled = c.winner.is_some();
    // (label, log-odds toward home, [home figure, away figure])
    let mut drivers: Vec<(String, f64, [String; 2])> = parts.iter().map(|p| (p.label.clone(), p.logit, p.values.clone())).collect();
    for f in factors.iter().filter(|f| f.key != "stats") {
        let values = match (f.key.as_str(), c.species_rec) {
            // word joiners keep a record like 58–20 on one line
            ("species", Some([[hw, hl], [aw, al]])) => [format!("{hw}\u{2060}–\u{2060}{hl}"), format!("{aw}\u{2060}–\u{2060}{al}")],
            ("h2h", _) => [format!("{} wins", c.pal_h2h[0]), format!("{}", c.pal_h2h[1])],
            ("rank", _) => match ranks(c) {
                Some((h, a)) => [format!("#{}", h.rank), format!("#{}", a.rank)],
                None => continue,
            },
            _ => continue,
        };
        let label = match f.key.as_str() {
            "species" => "Species records",
            "rank" => "Pal rank",
            _ => "Their head-to-head",
        };
        drivers.push((label.into(), f.logit, values));
    }
    if parts.is_empty() {
        if let Some(f) = factors.iter().find(|f| f.key == "stats") {
            drivers.push(("Stats".into(), f.logit, [pct_text(f.p_home, true), pct_text(f.p_home, false)]));
        }
    }
    let lean = |d: &(String, f64, [String; 2])| if toward_home { d.1 } else { -d.1 };
    let say = |d: &(String, f64, [String; 2]), home: bool| {
        let (mine, theirs) = if home { (&d.2[0], &d.2[1]) } else { (&d.2[1], &d.2[0]) };
        format!("{mine} against {}'s {theirs}", pal(!home))
    };
    let top = drivers.iter().filter(|d| lean(d) > 0.0).max_by(|x, y| lean(x).total_cmp(&lean(y)));
    let against = drivers.iter().filter(|d| lean(d) < 0.0).min_by(|x, y| lean(x).total_cmp(&lean(y)));
    let mut out = match top {
        Some(d) => {
            format!("{} {} for {}: {}.", d.0, if settled { "counted most" } else { "counts most" }, pal(toward_home), say(d, toward_home))
        }
        None => format!("Nothing stood out for {}.", pal(toward_home)),
    };
    if let Some(d) = against {
        let pulls = if settled { "pulled" } else { "pulls" };
        out.push_str(&format!(" {} {pulls} toward {}: {}.", d.0, pal(!toward_home), say(d, !toward_home)));
    }
    if let Some(w) = c.winner.as_deref().filter(|w| *w != c.pick) {
        out.push_str(&format!(" {} won anyway.", pal(w == "home")));
    }
    out
}

fn pct_text(p_home: f64, toward_home: bool) -> String {
    format!("{:.0}%", 100.0 * if toward_home { p_home } else { 1.0 - p_home })
}

#[derive(Clone, Debug, Serialize)]
pub struct Factor {
    /// "stats", "species" or "h2h"
    pub key: String,
    pub p_home: f64,
    pub weight: f64,
    /// weight × log-odds of p_home
    pub logit: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SideDetail {
    /// average hitting power over its usable moves against the other side (the model's move strength)
    pub strength: f64,
    pub moves: Vec<MoveLine>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MoveLine {
    pub name: String,
    pub el: String,
    pub power: f64,
    pub lv: u32,
    /// the type multiplier against the other side
    pub mult: f64,
    /// unlocked by Lv 70 (the fights are at Lv 70)
    pub usable: bool,
    /// how hard it really hits in the stored tapes, against the average move (1: average, or too few hits)
    pub hit: f64,
}

/// One settled call's breakdown, or None if there's no such settled call.
pub fn call_detail(conn: &Connection, id: i64, staking: &StakeSettings) -> R<Option<CallDetail>> {
    let Some(call) = db::settled_call(conn, id)? else { return Ok(None) };
    let synced_at: Option<u64> = db::meta_get(conn, "bets_synced_at")?.and_then(|v| v.parse().ok());
    let mut found: Vec<bets::Fight> =
        bets::compare(std::slice::from_ref(&call), &db::bets(conn)?, staking, &bets::odds(conn)?, synced_at.unwrap_or(0))
            .fights
            .into_iter()
            .filter(|f| f.call_id == Some(id))
            .collect();
    let autos = autobet::all(conn)?;
    label_bets(conn, &mut found, &autos)?;
    let bet = found.pop();
    // the duel's auto bet, whichever computer's call it went with
    let auto_bet = autobet::for_call(conn, id)?
        .or_else(|| autos.into_iter().find(|a| a.duel_id.is_some() && a.duel_id == call.duel_id && a.status != "skipped"));
    let (stats_from, estimated, stake_cmd): (Option<String>, bool, Option<String>) =
        conn.query_row("SELECT stats_from, COALESCE(estimated, 0) = 1, stake_cmd FROM predictions WHERE id = ?", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let settings: Option<model::Settings> = serde_json::from_str(&call.model).ok();
    let s = settings.clone().unwrap_or_default();
    let slug = |pal: &str| -> R<String> {
        let stored: Option<String> =
            conn.query_row("SELECT slug FROM species WHERE pal = ? AND slug != ''", [pal], |r| r.get(0)).optional()?;
        Ok(stored.unwrap_or_else(|| site::slug_for(pal)))
    };
    let fight = match call.duel_id {
        Some(d) => db::get_duel(conn, d)?.map(|duel| fight_view(d, duel, call.fighters.as_ref(), &s)),
        None => None,
    };
    let sides = match &call.fighters {
        Some((h, a)) => vec![side_detail(&s, &h.fighter, &a.fighter), side_detail(&s, &a.fighter, &h.fighter)],
        None => vec![],
    };
    Ok(Some(CallDetail {
        slugs: [slug(&call.home_pal)?, slug(&call.away_pal)?],
        stats_from: split_stats_from(stats_from.as_deref().unwrap_or("")),
        missing: vec![],
        estimated,
        stake_cmd: stake_cmd.filter(|c| !c.is_empty()),
        model: model_call(&call, &s),
        settings,
        fight,
        sides,
        bet,
        bets_read: synced_at.is_some(),
        auto_bet,
        revisions: revisions::of_call(conn, id)?,
        stream_reads: augur_engine::stream::of_call(conn, id)?,
        call,
    }))
}

/// The open call on the duel that's up, broken down by the same code as a settled one: no fight, no winner, its
/// factors straight from the prediction. stake: what Augur suggests betting on it.
pub fn live_detail(p: &Prediction, stake: Option<&Stake>) -> CallDetail {
    let s = &p.settings;
    let n = p.to_call();
    let call = db::CallRecord {
        id: 0,
        seen_at: p.seen_at as i64,
        home_owner: n.home_owner,
        away_owner: n.away_owner,
        home_pal: n.home_pal,
        away_pal: n.away_pal,
        pick: n.pick,
        // unrounded, so the sum lands on the chance the dial shows
        prob: p.prob,
        p_stats: Some(p.score.p_stats),
        p_species: Some(p.score.p_species),
        p_h2h: Some(p.score.p_h2h),
        species_rec: Some(p.species_rec),
        pal_h2h: n.pal_h2h,
        duel_id: None,
        winner: None,
        fought_at: None,
        ko: None,
        winner_hp_left: None,
        stake: stake.map(|st| st.amount),
        fighters: Some((n.home, n.away)),
        late: None,
        late_only: !p.picks_open,
        version: n.version,
        model: serde_json::to_string(s).unwrap_or_default(),
        // a call that's up hasn't been overwritten
        damaged: false,
        staking: None,
    };
    let sides = call.fighters.as_ref().map(|(h, a)| vec![side_detail(s, &h.fighter, &a.fighter), side_detail(s, &a.fighter, &h.fighter)]);
    let slug = |side: &predict::Side| if side.slug.is_empty() { site::slug_for(&side.pal) } else { side.slug.clone() };
    CallDetail {
        slugs: [slug(&p.home), slug(&p.away)],
        stats_from: [p.home.stats_from.clone(), p.away.stats_from.clone()],
        missing: p.missing.clone(),
        estimated: p.estimated(),
        stake_cmd: stake.map(|st| st.command.clone()).filter(|c| !c.is_empty()),
        settings: Some(s.clone()),
        fight: None,
        model: model_call(&call, s),
        sides: sides.unwrap_or_default(),
        bet: None,
        bets_read: false,
        auto_bet: None,
        revisions: vec![],
        stream_reads: vec![],
        call,
    }
}

/// "home: from their box; away: shown" as [home, away].
fn split_stats_from(text: &str) -> [String; 2] {
    let of = |side: &str| {
        text.split(';').find_map(|part| part.trim().strip_prefix(side).and_then(|r| r.strip_prefix(':'))).unwrap_or("").trim().to_string()
    };
    [of("home"), of("away")]
}

/// "0:27" (or "1:05") in seconds.
fn ko_secs(ko: &str) -> Option<u32> {
    let (m, s) = ko.split_once(':')?;
    Some(m.trim().parse::<u32>().ok()? * 60 + s.trim().parse::<u32>().ok()?)
}

/// How many of the fight's hardest hits the breakdown lists.
const BIGGEST_HITS: usize = 5;

fn fight_view(id: u64, d: site::Duel, fighters: Option<&(db::CallFighter, db::CallFighter)>, s: &model::Settings) -> FightView {
    let ko = d.ko.as_deref().and_then(ko_secs);
    // each side's HP falls by the other side's hits
    let mut hp = [vec![(0, 100.0)], vec![(0, 100.0)]];
    let mut left = [100.0f64, 100.0];
    for h in &d.hits {
        let target = usize::from(h.side == "home");
        left[target] = (left[target] - h.pct).max(0.0);
        hp[target].push((h.t, left[target]));
    }
    // the loser goes down at the K.O. even when the tape's rounding leaves it a sliver
    if let (Some(w), Some(t), false) = (d.winner.as_deref(), ko, d.hits.is_empty()) {
        let loser = usize::from(w == "home");
        if left[loser] > 0.0 {
            hp[loser].push((t.max(hp[loser].last().map_or(0, |p| p.0)), 0.0));
        }
    }
    let moves = [0, 1].map(|i| {
        let side = if i == 0 { "home" } else { "away" };
        let listed = fighters.map(|(h, a)| if i == 0 { (&h.fighter, &a.fighter) } else { (&a.fighter, &h.fighter) });
        let mut out: Vec<MoveDamage> = vec![];
        for h in d.hits.iter().filter(|h| h.side == side) {
            match out.iter_mut().find(|m| m.name == h.mv) {
                Some(m) => {
                    m.hits += 1;
                    m.total += h.pct;
                    m.max = m.max.max(h.pct);
                }
                None => {
                    let known = listed.and_then(|(me, them)| me.skills.iter().find(|m| m.name == h.mv).map(|m| (m, them)));
                    out.push(MoveDamage {
                        name: h.mv.clone(),
                        hits: 1,
                        total: h.pct,
                        max: h.pct,
                        el: known.map(|(m, _)| m.el.clone()),
                        power: known.map(|(m, _)| m.power),
                        mult: known.map(|(m, them)| model::type_mult(s, &m.el, &them.types)),
                    })
                }
            }
        }
        out.sort_by(|a, b| b.total.total_cmp(&a.total));
        out
    });
    let mut biggest: Vec<site::Hit> = d.hits.iter().filter(|h| !h.mv.is_empty()).cloned().collect();
    biggest.sort_by(|a, b| b.pct.total_cmp(&a.pct).then(a.t.cmp(&b.t)));
    biggest.truncate(BIGGEST_HITS);
    FightView {
        id,
        fought_at: d.fought_at,
        ko: d.ko,
        ko_secs: ko,
        winner_hp_left: d.winner_hp_left,
        casts: [d.home_casts, d.away_casts],
        hits: d.hits,
        hp,
        moves,
        biggest,
    }
}

/// Both sides' pal ranks, when the call read them.
fn ranks(c: &db::CallRecord) -> Option<(&model::PalRank, &model::PalRank)> {
    let (h, a) = c.fighters.as_ref()?;
    h.fighter.pal_rank.as_ref().zip(a.fighter.pal_rank.as_ref())
}

fn model_call(c: &db::CallRecord, s: &model::Settings) -> Option<ModelCall> {
    let score = match (&c.fighters, c.species_rec) {
        (Some((h, a)), Some(rec)) => Some(model::score(&s.for_calls(), &h.fighter, &a.fighter, rec, c.pal_h2h)),
        _ => None,
    };
    // calls imported from a calls file don't keep the factors: the re-run stands in
    let ok = |p: Option<f64>| p.filter(|p| *p > 0.0 && *p < 1.0);
    let stored = ok(c.p_stats).zip(ok(c.p_species)).zip(ok(c.p_h2h)).map(|((a, b), c)| [a, b, c]);
    let (ps, rescored) = match (stored, &score) {
        (Some(p), _) => (p, false),
        (None, Some(sc)) => ([sc.p_stats, sc.p_species, sc.p_h2h], true),
        (None, None) => return None,
    };
    let mut factors: Vec<Factor> = [("stats", 1.0), ("species", s.species_on_calls()), ("h2h", s.pal_h2h_weight)]
        .iter()
        .zip(ps)
        .map(|((key, weight), p)| Factor { key: key.to_string(), p_home: p, weight: *weight, logit: weight * model::logit(p) })
        .collect();
    // the pal ranks count only once the learner has given them a weight, and only on calls that read them
    if let Some(sc) = score.as_ref().filter(|_| s.pal_rank_weight > 0.0 && ranks(c).is_some()) {
        let w = s.pal_rank_weight;
        factors.push(Factor { key: "rank".into(), p_home: sc.p_rank, weight: w, logit: w * model::logit(sc.p_rank) });
    }
    let total = factors.iter().map(|f| f.logit).sum::<f64>();
    let doubt = c.fighters.as_ref().map_or(1.0, |(h, a)| model::doubt(&h.fighter, &a.fighter));
    let parts = c.fighters.as_ref().map(|(h, a)| stats_parts(s, &h.fighter, &a.fighter)).unwrap_or_default();
    let summary = summary(c, &parts, &factors);
    Some(ModelCall {
        factors,
        total,
        p_home: model::sigmoid(total / doubt + s.home_edge),
        doubt,
        home_edge: s.home_edge,
        score,
        rescored,
        parts,
        summary,
    })
}

fn side_detail(s: &model::Settings, me: &model::Fighter, them: &model::Fighter) -> SideDetail {
    SideDetail {
        strength: model::strength(s, &me.skills, &them.types),
        moves: me
            .skills
            .iter()
            .map(|m| MoveLine {
                name: m.name.clone(),
                el: m.el.clone(),
                power: m.power,
                lv: m.lv,
                mult: model::type_mult(s, &m.el, &them.types),
                usable: m.lv <= 70,
                hit: m.hit,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use augur_engine::stake::StakeSettings;
    use augur_engine::{db, model, predict, site};

    #[test]
    fn ranges_cover_their_days() {
        let now = 1_796_300_000; // 3 Dec 2026, 12:13 UTC
        let y = super::days("yesterday", now);
        assert_eq!(y, (Some("2026-12-02".into()), Some("2026-12-03".into())));
        assert!(super::in_days("2026-12-02T23:59:00Z", &y));
        assert!(!super::in_days("2026-12-03T00:01:00Z", &y) && !super::in_days("2026-12-01T20:00:00Z", &y));
        assert!(super::in_days("2026-12-03T00:01:00Z", &super::days("today", now)));
        let week = super::days("week", now);
        assert!(super::in_days("2026-11-26T10:00:00Z", &week) && !super::in_days("2026-11-25T10:00:00Z", &week));
        assert!(super::in_days("2020-01-01", &super::days("all", now)));
    }

    #[test]
    fn where_the_stats_came_from_splits_by_side() {
        assert_eq!(
            super::split_stats_from("home: guessed (3 in their box, the chance over the 2 with its passives); away: shown"),
            ["guessed (3 in their box, the chance over the 2 with its passives)".to_string(), "shown".to_string()]
        );
    }

    /// Straight after a K.O. the HUD says who won, a minute or two before the recent list does: Live shows that
    /// fight as the last one (not the one before) and counts it in, once, until it settles.
    #[test]
    fn the_fight_just_finished_shows_before_it_settles() {
        let conn = augur_engine::seed::store();
        let state = augur_engine::seed::state("state-leaflit-wumpo.json");
        let opts = predict::Options {
            lookups: false,
            db_path: std::path::PathBuf::from("/nonexistent"),
            settings: model::Settings::default(),
            stream: None,
        };
        let p = predict::predict(&state, &opts).expect("a call on the seed's fight");
        let call = db::add_call(&conn, &p.to_call()).unwrap();
        let fav = p.favourite().pal.clone();
        let lost = if p.pick == "home" { "away" } else { "home" };
        let f = site::Finished {
            home_owner: p.home.owner.to_uppercase(),
            away_owner: p.away.owner.clone(),
            home_pal: p.home.pal.clone(),
            away_pal: p.away.pal.clone(),
            winner: lost.into(),
            ko: Some("0:12".into()),
            winner_hp_left: Some(70),
        };
        let j = super::just_finished(&conn, &f).unwrap().expect("Augur called it");
        assert_eq!(j.call, call);
        assert!(!j.result.right && j.result.winner_pal != fav && j.result.ko.as_deref() == Some("0:12"));
        assert_eq!(j.pick.0, fav, "the pal called first");

        let before = super::off_air(&conn, &Default::default()).unwrap();
        let day = before.last_stream.as_ref().unwrap().0.clone();
        let after = before.clone().with_finished(&j, &day);
        assert_eq!(after.recent[0], (fav, j.pick.1.clone(), false, j.result.prob));
        assert_eq!(after.recent.len(), super::RECENT_CALLS);
        assert_eq!(after.all_time, (before.all_time.0, before.all_time.1 + 1));
        let [(_, r0, t0, _), (_, r1, t1, _)] = [before.last_stream.clone().unwrap(), after.last_stream.unwrap()];
        assert_eq!((r1, t1), (r0, t0 + 1));
        let next = before.clone().with_finished(&j, "2099-01-01").last_stream.unwrap();
        assert_eq!(next, ("2099-01-01".to_string(), 0, 1, 0), "the first fight of a new day starts it");

        db::settle_call(&conn, call, 9_999_999, &p.home.owner, &p.away.owner, lost).unwrap();
        assert!(!db::call_open(&conn, call).unwrap());
        assert!(super::just_finished(&conn, &f).unwrap().is_none(), "once settled it counts from the calls");
    }

    #[test]
    fn off_air_lists_the_latest_calls_newest_first() {
        let conn = augur_engine::seed::store();
        let o = super::off_air(&conn, &Default::default()).unwrap();
        assert_eq!(o.recent.len(), super::RECENT_CALLS);
        let newest = augur_engine::db::settled(&conn).unwrap().pop().unwrap();
        assert_eq!(o.recent[0].3, newest.prob);
        assert!(o.recent.iter().all(|r| r.3 > 0.0 && r.3 <= 1.0));
    }

    #[test]
    fn civil_dates() {
        assert_eq!(super::civil_date(0), "1970-01-01");
        assert_eq!(super::civil_date(1_794_355_200), "2026-11-11");
    }

    #[test]
    fn a_call_breaks_down_into_its_fight_and_the_models_sum() {
        let conn = augur_engine::seed::store();
        let calls = augur_engine::db::settled(&conn).unwrap();
        let c = calls.last().unwrap();
        assert!(augur_engine::seed::tape(&conn, c.duel_id.unwrap()));
        let d = super::call_detail(&conn, c.id, &StakeSettings::default()).unwrap().expect("the newest call");
        assert_eq!(d.call.id, c.id);
        assert_eq!(d.slugs[0], augur_engine::site::slug_for(&c.home_pal));
        assert!(d.settings.is_some(), "the call's own settings");
        let f = d.fight.as_ref().expect("its duel");
        let winner = usize::from(c.winner.as_deref() == Some("away"));
        let loser = 1 - winner;
        assert!(!f.hits.is_empty());
        assert_eq!(f.hp[loser].last().unwrap(), &(f.ko_secs.unwrap(), 0.0), "the loser goes down at the K.O.");
        assert_eq!(f.hp[winner].last().unwrap().1, f.winner_hp_left.unwrap() as f64, "the winner ends with the HP the duel says");
        assert!(f.hp.iter().all(|h| h[0] == (0, 100.0)), "both start full");
        for side in &f.moves {
            assert!(side.windows(2).all(|w| w[0].total >= w[1].total), "biggest damage first");
        }
        let dealt: f64 = f.moves[winner].iter().map(|m| m.total).sum();
        assert_eq!(dealt, 100.0, "the winner took all of the other side's HP");
        assert!(f.moves[winner].iter().any(|m| m.name.is_empty() && m.el.is_none()), "unnamed hits are kept apart");
        assert!(f.moves[winner].iter().filter(|m| !m.name.is_empty()).all(|m| m.power.is_some()), "listed moves have their power");
        assert!(f.biggest.windows(2).all(|w| w[0].pct >= w[1].pct) && f.biggest.len() <= super::BIGGEST_HITS);
        // the factors add up to the call's chance (the seed's calls are re-run: their factors weren't kept)
        let m = d.model.as_ref().unwrap();
        assert!(m.rescored && m.score.is_some());
        // the stats factor taken apart: its parts add up to its log-odds (re-run from the same fighters)
        let stats = m.factors.iter().find(|f| f.key == "stats").unwrap();
        let sum: f64 = m.parts.iter().map(|p| p.logit).sum();
        assert!((sum - stats.logit).abs() < 0.02, "parts {sum} vs stats {}", stats.logit);
        assert!(m.parts.windows(2).all(|w| w[0].logit.abs() >= w[1].logit.abs()), "biggest first");
        let pick = if c.pick == "home" { &c.home_pal } else { &c.away_pal };
        assert!(m.summary.contains(&format!("counted most for {pick}")), "{}", m.summary);
        assert_eq!(m.factors.len(), 3);
        let sum: f64 = m.factors.iter().map(|f| f.logit).sum();
        assert!((sum - m.total).abs() < 1e-12);
        let p_pick = if c.pick == "home" { m.p_home } else { 1.0 - m.p_home };
        assert!((p_pick - c.prob).abs() < 0.01, "{p_pick} vs the call's {}", c.prob);
        assert_eq!(d.sides.len(), 2);
        assert!(d.sides[0].moves.iter().any(|m| m.usable));
    }

    #[test]
    fn the_pal_rank_joins_the_sum_once_it_has_a_weight() {
        let conn = augur_engine::seed::store();
        let mut c = augur_engine::db::settled_all(&conn).unwrap().pop().unwrap();
        let (h, a) = c.fighters.as_mut().unwrap();
        h.fighter.pal_rank = Some(augur_engine::model::PalRank { tier: "B".into(), rank: 88, of: 357, power: 66 });
        a.fighter.pal_rank = Some(augur_engine::model::PalRank { tier: "C".into(), rank: 171, of: 357, power: 51 });
        let keys =
            |s: &augur_engine::model::Settings| super::model_call(&c, s).unwrap().factors.iter().map(|f| f.key.clone()).collect::<Vec<_>>();
        let off = augur_engine::model::Settings::default();
        assert_eq!(keys(&off), ["stats", "species", "h2h"], "at 0 it isn't part of the call");
        let on = off.with("PAL_RANK_WEIGHT", 0.3);
        assert_eq!(keys(&on), ["stats", "species", "h2h", "rank"]);
        let m = super::model_call(&c, &on).unwrap();
        let f = m.factors.last().unwrap();
        assert!(f.p_home > 0.5 && (f.logit - 0.3 * 1.5).abs() < 1e-9, "15 points toward home at 0.3: {}", f.logit);
    }

    #[test]
    fn a_call_shows_the_money_on_it_as_your_bets_does() {
        let conn = augur_engine::seed::store();
        let s = StakeSettings::default();
        let id = augur_engine::db::settled(&conn).unwrap().last().unwrap().id;
        let d = super::call_detail(&conn, id, &s).unwrap().unwrap();
        let b = d.bet.expect("Augur's side, before your picks list is read");
        assert!(!d.bets_read && b.backed.is_none() && b.augur_stake > 0);
        augur_engine::seed::import_bets(&conn);
        let all = super::bets_view(&conn, &s, "all", 0, Default::default()).unwrap().comparison.fights;
        let row = all.iter().find(|f| f.backed.is_some() && f.call_id.is_some()).expect("a call you bet on");
        let d = super::call_detail(&conn, row.call_id.unwrap(), &s).unwrap().unwrap();
        assert!(d.bets_read);
        assert_eq!(serde_json::to_value(d.bet).unwrap(), serde_json::to_value(row).unwrap(), "the same line as Your bets");
    }

    /// A real new roll (all three up): Augur picks keep. With the rolls the other way round it would stay.
    #[test]
    fn after_a_roll_augur_picks_the_better() {
        let conn = augur_engine::seed::store();
        let s = augur_engine::model::Settings::default();
        let panel = augur_engine::site::parse_reroll_panel(&augur_engine::seed::page("reroll-reveal.json")).unwrap();
        let pal = augur_engine::site::BoxPal { pal: "Swee".into(), id: Some("x".into()), ..Default::default() };
        assert_eq!(super::reroll_sheet(&conn, &s, "x", &pal, panel.clone()).recommend.as_deref(), Some("keep"));
        let mut worse = panel;
        worse.rolls.swap(0, 1);
        worse.rolls[0].0 = "Your IVs now".into();
        worse.rolls[1].0 = "Your new roll".into();
        assert_eq!(super::reroll_sheet(&conn, &s, "x", &pal, worse).recommend.as_deref(), Some("stay"));
    }

    /// A stat the panel's reader couldn't make out: on the IVs you have it's the box's; on a new roll it's unknown, so
    /// that roll gets no win chance and Augur doesn't pick (it would have scored it as a 0).
    #[test]
    fn an_unread_stat_is_never_scored_as_a_0() {
        let conn = augur_engine::seed::store();
        let s = augur_engine::model::Settings::default();
        let mut panel = augur_engine::site::parse_reroll_panel(&augur_engine::seed::page("reroll-reveal.json")).unwrap();
        (panel.rolls[0].1[1], panel.rolls[1].1[1]) = (f64::NAN, f64::NAN);
        let stats = [("HP", (0.0, 11.0)), ("ATK", (0.0, 31.0)), ("DEF", (0.0, 14.0))].map(|(k, v)| (k.to_string(), v)).into();
        let pal = augur_engine::site::BoxPal { pal: "Swee".into(), id: Some("x".into()), stats, ..Default::default() };
        let sheet = super::reroll_sheet(&conn, &s, "x", &pal, panel);
        assert_eq!(sheet.panel.rolls[0].1, [11.0, 31.0, 14.0], "the IVs you have come from the box");
        assert!(sheet.panel.rolls[1].1[1].is_nan() && sheet.wins[1].is_none());
        assert_eq!(sheet.recommend, None);
    }

    #[test]
    fn a_call_without_a_tape_or_fighters_still_breaks_down() {
        let conn = augur_engine::seed::store();
        let c = augur_engine::db::settled(&conn).unwrap().remove(0);
        let d = super::call_detail(&conn, c.id, &StakeSettings::default()).unwrap().unwrap();
        let f = d.fight.unwrap();
        assert!(f.hits.is_empty() && f.hp.iter().all(|h| h.len() == 1) && f.biggest.is_empty(), "no tape: nothing made up");
        // an old call: no fighters kept, factors stored
        conn.execute("DELETE FROM fighters WHERE prediction_id = ?", [c.id]).unwrap();
        conn.execute("UPDATE predictions SET p_stats = 0.3, p_species = 0.6, p_h2h = 0.5, stats_from = 'home: from their box; away: shown' WHERE id = ?", [c.id]).unwrap();
        let d = super::call_detail(&conn, c.id, &StakeSettings::default()).unwrap().unwrap();
        assert!(d.call.fighters.is_none() && d.sides.is_empty());
        let m = d.model.unwrap();
        assert!(!m.rescored && m.score.is_none());
        assert_eq!(m.factors[0].p_home, 0.3);
        assert_eq!(d.stats_from, ["from their box".to_string(), "shown".to_string()]);
        assert!(super::call_detail(&conn, 999_999, &StakeSettings::default()).unwrap().is_none());
    }

    #[test]
    fn the_call_up_now_breaks_down_like_a_settled_one() {
        let state = augur_engine::seed::state("state-leaflit-wumpo.json");
        let opts = augur_engine::predict::Options {
            lookups: false,
            db_path: std::path::PathBuf::from("/nonexistent"),
            settings: Default::default(),
            stream: None,
        };
        let p = augur_engine::predict::predict(&state, &opts).unwrap();
        let stake = augur_engine::stake::suggest(&p.pick, p.prob, &Default::default(), &Default::default());
        let d = super::live_detail(&p, Some(&stake));
        assert!(d.fight.is_none() && d.call.winner.is_none(), "no fight yet");
        assert_eq!((d.call.home_pal.as_str(), d.call.pick.as_str()), (p.home.pal.as_str(), p.pick.as_str()));
        assert_eq!(d.stats_from[0], p.home.stats_from);
        assert!(d.estimated, "the home side's stats are hidden until the bell");
        assert_eq!(d.stake_cmd.as_deref(), Some(stake.command.as_str()).filter(|c| !c.is_empty()));
        let m = d.model.as_ref().expect("the model's sum");
        assert!(!m.rescored, "the factors come straight from the prediction");
        assert_eq!(m.factors.len(), 3);
        assert_eq!(m.factors[0].p_home, p.score.p_stats);
        assert!((m.p_home - p.score.p_home).abs() < 1e-9, "{} vs {}", m.p_home, p.score.p_home);
        let stats = m.factors.iter().find(|f| f.key == "stats").unwrap();
        assert!(!m.parts.is_empty());
        let sum: f64 = m.parts.iter().map(|x| x.logit).sum();
        assert!((sum - stats.logit).abs() < 0.02, "parts {sum} vs stats {}", stats.logit);
        // told in the present, with no result to set against it
        assert!(m.summary.contains(&format!("counts most for {}", p.favourite().pal)), "{}", m.summary);
        assert!(!m.summary.contains("won anyway") && !m.summary.contains("counted"), "{}", m.summary);
        assert_eq!(d.sides.len(), 2);
        assert!(d.sides.iter().all(|s| s.moves.iter().any(|m| m.usable)));
    }

    #[test]
    fn ko_times() {
        assert_eq!(super::ko_secs("0:27"), Some(27));
        assert_eq!(super::ko_secs("1:05"), Some(65));
        assert_eq!(super::ko_secs("soon"), None);
    }
}
