//! Headless UI tests: the real pages in ui/, rendered by headless Chrome with a stand-in for the Tauri bridge that
//! serves what the app's commands would return (built here from the repo's fixtures, no network). Nothing appears on
//! screen and the user's own Chrome profile isn't touched. Skipped when Chrome isn't installed (set CHROME to point
//! at it). AUGUR_UI_SHOTS=<folder> also saves a screenshot of every tab there (AUGUR_UI_SIZE=1024x576 for another size).

use crate::settings::AppSettings;
use crate::views;
use augur_engine::revisions::Revision;
use augur_engine::seed::{page, root};
use augur_engine::stake::{self, StakeSettings};
use augur_engine::{bets, learn, model, predict, seed, site};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Chrome is needed; locally the tests skip without it, in CI (CI is set) they fail rather than pass unrun.
fn have_chrome() -> bool {
    if chrome().is_some() {
        return true;
    }
    assert!(std::env::var_os("CI").is_none(), "no Chrome on this CI runner: the UI tests can't run (set CHROME)");
    eprintln!("skipped: no Chrome found (set CHROME)");
    false
}

pub fn chrome() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CHROME") {
        return Some(PathBuf::from(p));
    }
    [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

/// What each command returns, from the seed (augur_engine::seed): 19 made-up calls, duel #4702 with its tape, a
/// saved live state (Leaflit Slimey vs Wumpo, home stats hidden until the bell), TrongatesLegacy's pal box and a
/// made-up picks list.
pub fn fixture_data() -> Value {
    let conn = seed::store();
    seed::import_bets(&conn);
    seed::store_pet_and_hall(&conn);
    let s = model::Settings::default();
    let state = seed::state("state-leaflit-wumpo.json");
    // sync times two minutes ago, so they read like real ones
    let recent = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 120_000;
    let mut p = predict::predict(
        &state,
        &predict::Options { lookups: false, db_path: PathBuf::from("/nonexistent"), settings: s.clone(), stream: None },
    )
    .unwrap();
    // the head-to-heads the lookups would bring: the owners have met five times (a long pal name among them), the
    // pals three times
    let row = |when: &str, home: (&str, &str), away: (&str, &str), home_won: bool| site::DuelRow {
        id: None,
        when: when.into(),
        sides: [
            site::RowSide { side: "home".into(), won: home_won, owner: home.0.into(), pal: home.1.into() },
            site::RowSide { side: "away".into(), won: !home_won, owner: away.0.into(), pal: away.1.into() },
        ],
    };
    p.owners = Some(site::Rivalry {
        summary: "player-51 leads player-12 3–2. 5 meetings, the first on Mon, Aug 17.".into(),
        since: Some("2026-08-17".into()),
        owners: vec![("player-12".into(), 2, "41–37 in every duel".into()), ("player-51".into(), 3, "58–30 in every duel".into())],
        meetings: vec![
            row("16d ago", ("player-51", "Splatterina"), ("player-12", "Woolipop Ryu"), true),
            row("23d ago", ("player-12", "Finsider Ignis"), ("player-51", "Chillet Noct"), true),
            row("Sep 30", ("player-12", "Jormuntide Ignis Terra"), ("player-51", "Wumpo Botan"), false),
            row("Sep 2", ("player-51", "Lamball"), ("player-12", "Depresso"), true),
            row("Aug 17", ("player-12", "Chikipi"), ("player-51", "Cattiva"), true),
        ],
    });
    let pal_row = |home_won| row("", ("player-30", "Leaflit Slimey"), ("player-44", "Wumpo"), home_won);
    p.pal_h2h = predict::PalHeadToHead {
        home_wins: 1,
        away_wins: 2,
        meetings: vec![pal_row(true), pal_row(false), pal_row(false)],
        pages_scanned: 1,
    };
    let stake = stake::suggest(&p.pick, p.prob, &StakeSettings::default(), &bets::odds(&conn).unwrap());
    let live = views::LiveView {
        title: state.title.clone(),
        picks_open: true,
        detail: Some(views::live_detail(&p, Some(&stake))),
        prediction: Some(p),
        stake: Some(stake),
        queue: state.upcoming().into_iter().take(3).collect(),
        synced_at: recent,
        today: (14, 19),
        today_profit: Some(12_345),
        first_run: false,
        ..Default::default()
    };
    let roster = Ok(site::parse_roster(&page("user-trongateslegacy.html")));
    let preview: Vec<_> = [0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9]
        .map(|p| (p, stake::suggest("home", p, &StakeSettings::default(), &bets::odds(&conn).unwrap())))
        .to_vec();
    // the newest call was re-called after picks closed and came out the other way
    let mut history = views::history_view(&conn, &s, "all", 0).unwrap();
    if let Some(c) = history.calls.first_mut() {
        c.late = Some((if c.pick == "home" { "away" } else { "home" }.into(), 0.575));
    }
    // a call's breakdown: the newest call (the first row) with a made-up fight tape, re-called after the bell like
    // its row, its home side's stats taken from the owner's box, and your bet on it (a store of its own, so the counts
    // above hold)
    let call_detail = {
        let conn = seed::store();
        seed::import_bets(&conn);
        let newest = augur_engine::db::settled(&conn).unwrap().pop().unwrap();
        seed::tape(&conn, newest.duel_id.unwrap());
        conn.execute(
            "UPDATE predictions SET stats_from = 'home: from their box; away: shown', app_version = '0.1.5' WHERE id = ?",
            [newest.id],
        )
        .unwrap();
        // the pal ranks it read (made up)
        conn.execute(
            "UPDATE fighters SET tier = CASE side WHEN 'home' THEN 'B' ELSE 'C' END, pal_rank = CASE side WHEN 'home' THEN 88 ELSE 171 END,
             rank_of = 357, power = CASE side WHEN 'home' THEN 66 ELSE 51 END WHERE prediction_id = ?",
            [newest.id],
        )
        .unwrap();
        let mut d = views::call_detail(&conn, newest.id, &StakeSettings::default()).unwrap().unwrap();
        d.call.late = history.calls.first().and_then(|c| c.late.clone());
        // how the call changed while its fight was up (made up): called with the home side guessed, its owner's box
        // read 12s in, auto bet's bet, then the bell
        let (pick, prob, cmd) = (d.call.pick.clone(), d.call.prob, d.bet.as_ref().map(|b| b.augur_command.clone()));
        let other = if pick == "home" { "away" } else { "home" };
        let (late_pick, late_prob) = d.call.late.clone().unwrap_or((other.into(), 0.57));
        let v = |n: u32, secs: u64, phase: &str, trigger: &str, cause: &str, detail: &str, pick: &str, prob: f64| Revision {
            n,
            at: 1_000_000 + secs * 1000,
            phase: phase.into(),
            trigger: trigger.into(),
            cause: cause.into(),
            detail: detail.into(),
            pick: pick.into(),
            prob,
            stake_cmd: cmd.clone(),
            ..Default::default()
        };
        d.revisions = vec![
            v(1, 0, "picks", "seen", "first", "", &pick, prob - 0.04),
            v(2, 12, "picks", "seen", "stats_source", "home: guessed → from their box", &pick, prob),
            v(3, 18, "picks", "bet", "bet", "", &pick, prob),
            v(4, 300, "bell", "seen", "bell,stats_shown", "home's stats shown; pick flipped", &late_pick, late_prob),
        ];
        // the stream read for the hidden side (made up), with its frame, and the site agreeing at the bell
        let read = |outcome: &str, shot: Option<&str>| augur_engine::stream::StreamRead {
            at: recent,
            outcome: outcome.into(),
            side: "home".into(),
            stats: "6270/464/797".into(),
            latency: shot.map(|_| 1.6),
            shot: shot.map(String::from),
            ..Default::default()
        };
        d.stream_reads = vec![read("read", Some("1-1.jpg")), read("agreed", None)];
        d
    };
    let model_view = {
        // a made-up self-tuning run: one change kept, one held, the stat settings still waiting for calls
        let mut l = learn::learn(&conn, &s, recent - 3_600_000).unwrap();
        l.past_duels = 4_702;
        l.check = learn::Check {
            past_n: 1_176,
            past_before: 0.6611,
            past_after: 0.6585,
            past_right_before: 0.62,
            past_right_after: 0.627,
            live_n: 5,
            live_before: 0.83,
            live_after: 0.83,
        };
        for k in &mut l.knobs {
            if k.source == learn::Source::PastDuels {
                (k.status, k.have) = ("held".into(), 4_702);
            }
        }
        l.knobs[0] = learn::KnobReport {
            key: "TYPE_BONUS".into(),
            value: 1.5,
            was: 1.4,
            source: learn::Source::PastDuels,
            status: "changed".into(),
            have: 4_702,
            need: 200,
        };
        learn::save(&conn, &l).unwrap();
        let mut mv = views::model_view(&conn, &s, true, None, Default::default(), recent).unwrap();
        // made-up eras: a new version, then the self-tuning keeping a change
        let era = |version: &str, changes: &[&str], since: i64, right, total| augur_engine::history::Era {
            version: version.into(),
            changes: changes.iter().map(|c| c.to_string()).collect(),
            since,
            right,
            total,
        };
        mv.eras = vec![
            era("0.1.5", &["TYPE_BONUS 1.4 → 1.5"], recent as i64 - 3_600_000, 4, 5),
            era("0.1.5", &["version 0.1.4 → 0.1.5"], recent as i64 - 20_000_000, 9, 13),
            era("0.1.4", &[], recent as i64 - 90_000_000, 13, 18),
            era("0.1.4", &["STATS_STEEPNESS 3 → 5"], recent as i64 - 95_000_000, 1, 1),
        ];
        // a long run's worth of species with secret moves (made up)
        mv.unlisted = [
            ("Bushi Noct", 0.66, "Iai Slash"),
            ("Prunelia", 0.51, "Poison Shower"),
            ("Paladius", 0.49, "One Spear Rushes"),
            ("Beakon Cryst", 0.39, "Snow Storm"),
            ("Mycora Cryst", 0.31, "Spore Burst"),
            ("Turtacle", 0.22, "Shell Spin"),
            ("Lapiron", 0.17, "Iron Roll"),
            ("Xenolord", 0.12, "Void Claw"),
        ]
        .iter()
        .map(|(pal, share, mv)| augur_engine::history::UnlistedLeader {
            pal: pal.to_string(),
            share: *share,
            moves: vec![(mv.to_string(), share * 90.0)],
        })
        .collect();
        mv
    };
    // You › Pals: the same box as yours, with made-up ids, prices and advice (the seed knows one species' duels);
    // Jellroy's reroll panel before a roll (saved), and after one (made up: it's only seen by rolling)
    let own_box = {
        let pals: Vec<views::OwnPal> = site::parse_roster(&page("user-trongateslegacy.html"))
            .into_iter()
            .enumerate()
            .map(|(i, mut pal)| {
                pal.id = Some(format!("pal-{i:02}"));
                let ivs: f64 = ["HP", "ATK", "DEF"].iter().map(|k| pal.stats.get(*k).map_or(50.0, |s| s.1)).sum::<f64>() / 300.0;
                let power = f64::from(pal.power.unwrap_or(30)) / 100.0;
                let now = 0.22 + 0.32 * ivs + 0.3 * power;
                let after = now + 0.09 * (1.0 - ivs) * (1.0 - ivs);
                let price = if pal.power.unwrap_or(0) >= 50 {
                    1000
                } else if pal.power.unwrap_or(0) >= 35 {
                    500
                } else {
                    250
                } << pal.rerolls.min(4);
                let worth = (after - now) * 100.0 / (price as f64 / 1000.0);
                let tag = if worth >= 2.0 {
                    "Reroll"
                } else if worth >= 0.75 {
                    "Maybe"
                } else if now < 0.42 {
                    "Replace"
                } else {
                    "Keep"
                };
                let advice = augur_engine::reroll::Advice {
                    now,
                    after,
                    better: (1.0 - ivs).powf(1.5),
                    best: now + 0.15 * (1.0 - ivs),
                    spread: (0..16)
                        .map(|b| {
                            let x = f64::from(b) / 15.0 - 0.45;
                            (-x * x * 9.0).exp() / 6.4
                        })
                        .collect(),
                    low: now - 0.12,
                    high: now + 0.15 * (1.0 - ivs),
                    duels: 40 + i * 3,
                    own_duels: i != 2,
                    price: Some(price),
                    tag: tag.into(),
                };
                views::OwnPal { pal, price: Some(price), advice: Some(advice) }
            })
            .collect();
        views::OwnBoxView { name: Some("TrongatesLegacy".into()), signed_in: true, pals, error: None, balance: Some(48_250), priced: true }
    };
    let jellroy = own_box.pals.iter().find(|p| p.pal.pal == "Jellroy").cloned().unwrap();
    let before = site::parse_reroll_panel(&page("reroll-panel.json")).unwrap();
    let reroll_open = views::RerollSheet {
        id: jellroy.pal.id.clone().unwrap(),
        wins: vec![jellroy.advice.as_ref().map(|a| a.now)],
        pal: jellroy.clone(),
        panel: before,
        recommend: None,
    };
    // Swee's real reroll, step by step (its id made up): rolling, the new roll against the old, and kept
    let swee = own_box.pals.iter().find(|p| p.pal.pal == "Swee").cloned().unwrap();
    let step = |name: &str, wins: Vec<Option<f64>>, recommend: Option<&str>| views::RerollSheet {
        id: swee.pal.id.clone().unwrap(),
        pal: swee.clone(),
        panel: site::parse_reroll_panel(&page(name)).unwrap(),
        wins,
        recommend: recommend.map(str::to_string),
    };
    let reroll_after = step("reroll-reveal.json", vec![Some(0.28), Some(0.57)], Some("keep"));
    let reroll_busy = step("reroll-rolling.json", vec![], None);
    // kept: the advice goes by the new IVs at the doubled price (as the 13 Nov reroll worked out: no longer worth it)
    let mut reroll_kept = step("reroll-kept.json", vec![Some(0.578)], None);
    if let Some(a) = reroll_kept.pal.advice.as_mut() {
        (a.now, a.after, a.better, a.best, a.price, a.tag) = (0.578, 0.582, 0.11, 0.61, Some(500), "Keep".into());
        (a.low, a.high) = (0.44, 0.61);
    }
    reroll_kept.pal.price = Some(500);
    // auto betting: off (as most see Live), and on and counting down, signed in to Kick
    let stake = live.stake.clone().unwrap_or_default();
    let auto_on = crate::autobet::AutoView {
        enabled: true,
        armed: true,
        signed_in: true,
        user: Some("player-01".into()),
        channel: "the-stream".into(),
        phase: "countdown".into(),
        message: "Betting in a moment".into(),
        command: stake.command.clone(),
        today: (3, 7_400),
        window: Some((128, 61)),
        time_record: (32, 18),
        stream: crate::stream::StreamView {
            status: "read".into(),
            message: "Read the home side's stats off the stream: 6389/734/763".into(),
            side: Some("home".into()),
            stats: Some([6389, 734, 763]),
            height: Some(1080),
            latency: Some(1.6),
            shot: Some("3-read.jpg".into()),
            ..Default::default()
        },
        // a hidden-stats bar a hair over the call's chance, so Live shows the chance to a tenth (inside its ring)
        bars: vec![0.65, live.prediction.as_ref().map_or(0.75, |p| p.prob + 0.002)],
        ..Default::default()
    };
    // Your bets once Augur has auto bet: two of the seed's bets were its (one confirmed, one you doubled up on),
    // plus a skip and a cancel in its record (in a store of their own, so the other pages don't see them)
    let auto_conn = seed::store();
    seed::import_bets(&auto_conn);
    // a bet as the query gives it: seq, duel, owners, pals, the side backed and the stake
    type Linked = (i64, i64, String, String, String, String, String, i64);
    let linked: Vec<Linked> = auto_conn
        .prepare("SELECT seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, stake FROM bets WHERE duel_id IS NOT NULL ORDER BY seq DESC LIMIT 2")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (i, (_, duel, ho, ao, hp, ap, side, amount)) in linked.iter().enumerate() {
        let b = augur_engine::autobet::AutoBet {
            home_owner: ho.clone(),
            away_owner: ao.clone(),
            home_pal: hp.clone(),
            away_pal: ap.clone(),
            side: side.clone(),
            amount: *amount as u64,
            command: augur_engine::stake::command(side, *amount as u64, &StakeSettings::default()),
            prob: 0.74,
            channel: "the-stream".into(),
            status: "sending".into(),
            claimed_at: recent - 3_600_000 * (i as u64 + 1),
            ..Default::default()
        };
        let id = augur_engine::autobet::claim(&auto_conn, &b).unwrap().unwrap();
        augur_engine::autobet::update(&auto_conn, id, "confirmed", None, recent).unwrap();
        auto_conn
            .execute(
                "UPDATE auto_bets SET duel_id = ?2, reply = ?3 WHERE id = ?1",
                augur_engine::rusqlite::params![id, duel, format!("{amount} on HOME - if it wins you get more (1.2x)")],
            )
            .unwrap();
        // the first had a time call that came off: under the line, the fixed profit doubled
        if i == 0 {
            augur_engine::autobet::set_time(&auto_conn, id, Some("!t u"), Some(18), "confirmed", Some("time call: UNDER 18s")).unwrap();
            auto_conn
                .execute(
                    "UPDATE auto_bets SET time_outcome = 'right', time_extra = ?2, time_check = 'paid as the rule says' WHERE id = ?1",
                    augur_engine::rusqlite::params![id, *amount / 5],
                )
                .unwrap();
        }
        if i == 1 {
            // you bet on this one too
            auto_conn.execute("INSERT INTO bets (seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, stake, result, seen_at) SELECT 99, duel_id, home_owner, away_owner, home_pal, away_pal, backed, 500, result, seen_at FROM bets WHERE duel_id = ?1 LIMIT 1", [duel]).unwrap();
        }
    }
    for (status, why) in [("skipped", "you bet on it yourself"), ("cancelled", "you cancelled it")] {
        let b = augur_engine::autobet::AutoBet {
            home_pal: "Gumoss".into(),
            away_pal: "Mozzarina".into(),
            command: "!a 1500".into(),
            status: status.into(),
            reason: Some(why.into()),
            claimed_at: recent - 60_000,
            ..Default::default()
        };
        augur_engine::autobet::claim(&auto_conn, &b).unwrap();
    }
    // a call you missed that auto betting sat out, waiting for hidden stats
    let missed = views::bets_view(&auto_conn, &StakeSettings::default(), "all", 0, Default::default()).unwrap();
    let missed = missed.comparison.fights.iter().find(|f| f.label == augur_engine::bets::Label::Missed).unwrap();
    let b = augur_engine::autobet::AutoBet {
        prediction_id: missed.call_id,
        home_pal: missed.home_pal.clone(),
        away_pal: missed.away_pal.clone(),
        command: missed.augur_command.clone(),
        status: "skipped".into(),
        reason: Some("some stats were still hidden 180s into picks, too late to bet".into()),
        claimed_at: recent - 120_000,
        ..Default::default()
    };
    augur_engine::autobet::claim(&auto_conn, &b).unwrap();
    let bets_auto = views::bets_view(&auto_conn, &StakeSettings::default(), "all", 0, Default::default()).unwrap();
    // the staking settings saved with the calls: the defaults, then a switch to the max from 70% for the newest few
    {
        let max = StakeSettings { strategy: stake::Strategy::DefaultOrMax, skip_below: Some(0.65), ..Default::default() };
        let [old, new] = [StakeSettings::default(), max].map(|s| serde_json::to_string(&s).unwrap());
        conn.execute("UPDATE predictions SET staking = ?1", [&old]).unwrap();
        conn.execute("UPDATE predictions SET staking = ?1 WHERE id IN (SELECT id FROM predictions ORDER BY seen_at DESC LIMIT 4)", [&new])
            .unwrap();
    }
    let mut data = json!({
        "live": live,
        "history": history,
        "own_box": own_box,
        "reroll_open": reroll_open,
        "reroll_after": reroll_after,
        "reroll_busy": reroll_busy,
        "reroll_kept": reroll_kept,
        "reroll_send": reroll_after,
        "call_detail": call_detail,
        "bets_view": views::bets_view(&conn, &StakeSettings::default(), "all", 0, Default::default()).unwrap(),
        "import_bets": null,
        "species_list": augur_engine::history::species_records(&conn).unwrap(),
        "species": augur_engine::history::species_detail(&conn, "Chillet Lux").unwrap(),
        "player": views::player_view(&conn, &s, "TrongatesLegacy", roster).unwrap(),
        "model_view": model_view,
        // checking at random times, so Settings shows the range
        "get_settings": AppSettings { poll_secs: 4, poll_max_secs: Some(12), ..Default::default() },
        "stake_preview": preview,
        "sync_view": crate::sync::SyncView {
            on: true,
            folder: Some(PathBuf::from("/Users/you/Library/CloudStorage/OneDrive-Personal")),
            name: "Studio Mac".into(),
            what: Default::default(),
            last_sync: Some(recent),
            error: None,
            history: vec![augur_engine::sync::Change { at: recent, from: "Gaming PC".into(), summary: "strategy, max from".into() }],
            others: vec![augur_engine::sync::DeviceFile {
                device: "pc".into(),
                name: "Gaming PC".into(),
                os: "Windows".into(),
                app: "0.1.0".into(),
                at: recent,
                settings: Default::default(),
                calls: 19,
                auto_bet: false,
            }],
            folders: vec![augur_engine::sync::Folder {
                id: "onedrive".into(),
                name: "OneDrive".into(),
                path: PathBuf::from("/Users/you/Library/CloudStorage/OneDrive-Personal"),
            }],
        },
        "account": { "signed_in": true, "name": "trongateslegacy" },
        // every page read as Augur expects (the "site changed" test swaps in a changed one)
        "site_health": [],
        "site_check": [],
        "you_view": views::you_view(&conn, &StakeSettings::default()).unwrap(),
        "start_fresh": null,
        // up to date, and (swapped in by the "updates" page and the tray test) a new version downloaded and ready
        "update_view": crate::updates::UpdateView { current: "0.1.1".into(), checked_at: Some(recent), ..Default::default() },
        "update_ready": crate::updates::UpdateView {
            current: "0.1.1".into(),
            checked_at: Some(recent),
            ready: true,
            latest: Some(crate::updates::Release {
                version: "0.2.0".into(),
                notes: "## What's Changed\n* Check for updates in the app by @player-01 in https://github.com/TrongatesLegacy/augur/pull/8\n* Faster History by @player-01 in https://github.com/TrongatesLegacy/augur/pull/9\n\n**Full Changelog**: https://github.com/TrongatesLegacy/augur/compare/0.1.1...0.2.0".into(),
                published: Some(recent as i64),
            }),
            // updated from two versions back: the card lists both versions from the changelog built in
            updated_from: Some("0.0.9".into()),
            changelog: "# What's new in Augur\n\nAn intro line.\n\n## 0.1.1 (current)\n- Calls show their K.O. time\n\n## 0.1.0\n- A tray that says who's up next\n- A line that wraps\n  onto the next one\n\n## 0.0.9\n- The first version\n",
            ..Default::default()
        },
        "update_check": null,
        "update_install": null,
        "update_seen": null,
        "fit_popover": null,
        "quit_app": null,
        "about": { "version": "0.1.1", "data_dir": "/Users/you/Library/Application Support/Augur", "counts": [19, 20, 1, 1, 13] },
        // what Live and the popover show between duels (swapped in by the "offair" page and the off-air tray test)
        "off_air": views::off_air(&conn, &StakeSettings::default()).unwrap(),
        "backfill_progress": augur_engine::backfill::Progress { phase: "duels".into(), done: 1200, total: 4702, ..Default::default() },
        // a made-up stand-in for a pal's art (the real art is never bundled), so the screenshots show it swapped in
        "pal_image": "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxMDAgMTAwIj48ZGVmcz48cmFkaWFsR3JhZGllbnQgaWQ9ImciIGN4PSIuNCIgY3k9Ii4zNSIgcj0iLjciPjxzdG9wIG9mZnNldD0iMCIgc3RvcC1jb2xvcj0iI2Q5Y2NmZiIvPjxzdG9wIG9mZnNldD0iMSIgc3RvcC1jb2xvcj0iIzhmN2JkNiIvPjwvcmFkaWFsR3JhZGllbnQ+PC9kZWZzPjxwYXRoIGQ9Ik0yMiA0MCBMMzAgOCBMNDYgMzAgWiBNNzggNDAgTDcwIDggTDU0IDMwIFoiIGZpbGw9IiM5ZDhhZTAiLz48ZWxsaXBzZSBjeD0iNTAiIGN5PSI2MCIgcng9IjM2IiByeT0iMzIiIGZpbGw9InVybCgjZykiLz48ZWxsaXBzZSBjeD0iMzciIGN5PSI1NiIgcng9IjQuNSIgcnk9IjYiIGZpbGw9IiM0YjNmN2EiLz48ZWxsaXBzZSBjeD0iNjMiIGN5PSI1NiIgcng9IjQuNSIgcnk9IjYiIGZpbGw9IiM0YjNmN2EiLz48ZWxsaXBzZSBjeD0iMzAiIGN5PSI2OCIgcng9IjYiIHJ5PSIzLjUiIGZpbGw9IiNmMmE3YzgiIG9wYWNpdHk9Ii43Ii8+PGVsbGlwc2UgY3g9IjcwIiBjeT0iNjgiIHJ4PSI2IiByeT0iMy41IiBmaWxsPSIjZjJhN2M4IiBvcGFjaXR5PSIuNyIvPjxwYXRoIGQ9Ik00NSA3MCBRNTAgNzQgNTUgNzAiIHN0cm9rZT0iIzRiM2Y3YSIgc3Ryb2tlLXdpZHRoPSIyIiBmaWxsPSJub25lIiBzdHJva2UtbGluZWNhcD0icm91bmQiLz48L3N2Zz4=",
        // a stand-in Kick picture, so the screenshots show faces swapped in
        "learned_settings": model::Settings::default(),
        "learn_now": null,
        "player_image": "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxMCAxMCI+PHJlY3Qgd2lkdGg9IjEwIiBoZWlnaHQ9IjEwIiBmaWxsPSIjNTNmYzE4Ii8+PGNpcmNsZSBjeD0iNSIgY3k9IjQiIHI9IjIiIGZpbGw9IiMwYjEwMjAiLz48cmVjdCB4PSIyIiB5PSI3IiB3aWR0aD0iNiIgaGVpZ2h0PSI0IiByeD0iMyIgZmlsbD0iIzBiMTAyMCIvPjwvc3ZnPg==",
    });
    // auto betting's stand-ins (added here: one json! this size reaches the macro's recursion limit)
    let auto_off = crate::autobet::AutoView { phase: "off".into(), ..Default::default() };
    for (k, v) in [
        ("bets_view_auto", json!(bets_auto)),
        ("auto_view", json!(auto_off)),
        ("auto_on", json!(auto_on)),
        ("auto_arm", Value::Null),
        ("auto_cancel", Value::Null),
        ("chat_place", Value::Null),
        ("zoom_check", Value::Null),
        // a stand-in for a kept frame of the stream
        ("stream_shot", json!(data["pal_image"].clone())),
        ("kick_sign_in", Value::Null),
        ("kick_sign_out", Value::Null),
    ] {
        data[k] = v;
    }
    data
}

/// Serves ui/ over plain HTTP on 127.0.0.1 (Chrome won't load ES modules from file:// pages), with the entry page
/// rewritten as /test.html: the stand-in bridge goes in first, the report and driver at the end.
fn serve(entry: &str, data: &Value, driver: &str) -> u16 {
    let ui = root().join("ui");
    let page = std::fs::read_to_string(ui.join(entry)).unwrap();
    let stub = format!(
        r#"<script>
window.__errors = [];
window.onerror = (m, s, l) => window.__errors.push(m + ' @' + s + ':' + l);
window.addEventListener('unhandledrejection', (e) => window.__errors.push('rejection: ' + (e.reason && e.reason.message || e.reason)));
const DATA = {data};
window.__TAURI__ = {{
  core: {{ invoke: (cmd) => (window.__calls = [...(window.__calls || []), cmd], cmd in DATA) ? Promise.resolve(JSON.parse(JSON.stringify(DATA[cmd]))) : Promise.reject(new Error('no stand-in for ' + cmd)) }},
  // the app's events: the pages' listeners are kept, and `__emit` sends one as the app would
  event: {{ listen: (name, fn) => (((window.__listeners ||= {{}})[name] ||= []).push(fn), Promise.resolve(() => {{}})) }},
}};
window.__emit = (name, payload) => (window.__listeners?.[name] || []).forEach((fn) => fn({{ payload }}));
</script>"#
    );
    let page = page.replacen("<head>", &format!("<head>{stub}"), 1).replacen(
        "</body>",
        &format!(r#"<pre id="report" style="display:none"></pre><script>{driver}</script></body>"#),
        1,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/").split(['?', '#']).next().unwrap_or("/").to_string();
            let (status, kind, body) = if path == "/test.html" {
                ("200 OK", "text/html", page.clone().into_bytes())
            } else if path.contains("..") {
                ("404 Not Found", "text/plain", vec![])
            } else {
                match std::fs::read(ui.join(path.trim_start_matches('/'))) {
                    Ok(b) => {
                        let kind = match path.rsplit('.').next() {
                            Some("js") => "text/javascript",
                            Some("css") => "text/css",
                            Some("html") => "text/html",
                            _ => "application/octet-stream",
                        };
                        ("200 OK", kind, b)
                    }
                    Err(_) => ("404 Not Found", "text/plain", vec![]),
                }
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(&body));
        }
    });
    port
}

// Waits for the page's module to start (it sets window.augur), visits every tab and reports what each showed.
const MAIN_DRIVER: &str = r#"
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  // the report's window loses some height to Chrome's toolbar; the app is laid out at the screenshots' full height
  // (the app zooms so it always has at least 720 to work with), so the checks see what the window shows
  const vh = new URLSearchParams(location.search).get('vh');
  if (vh) document.querySelector('.shell')?.style.setProperty('height', `${vh}px`);
  const out = {};
  const only = (location.hash.match(/tab=(\w+)/) || [])[1];
  // text that spills out of its box: content wider than the element, unless it scrolls or trims with "…"
  out.spills = {};
  const spills = () =>
    [...document.querySelectorAll('#main *')]
      .filter((el) => {
        const cs = getComputedStyle(el);
        if (/auto|scroll/.test(cs.overflowX) || cs.textOverflow === 'ellipsis' || el.closest('svg') || !el.clientWidth || !el.textContent.trim()) return false;
        // a number (or a record like 1,000–950) broken over two lines
        const t = el.textContent.trim();
        if (/^[+−-]?[\d,.]+(%|×|k|M)?([–/ ]+[\d,.]+)?$/.test(t) && !el.children.length) {
          const range = document.createRange();
          range.selectNodeContents(el);
          if (new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size > 1) return true;
        }
        if (el.scrollWidth > el.clientWidth + 2) {
          // only what's laid out counts: a decoration placed past the edge (and clipped) is meant to be
          const box = el.getBoundingClientRect();
          const kids = [...el.children].filter((c) => !/absolute|fixed/.test(getComputedStyle(c).position));
          return !el.children.length || kids.some((c) => c.getBoundingClientRect().right > box.right + 2 || c.scrollWidth > c.clientWidth + 2) || [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
        }
        // centred text spilling out both sides doesn't scroll: compare with the parent's edges instead
        const [r, p] = [el.getBoundingClientRect(), el.parentElement.getBoundingClientRect()];
        const pcs = getComputedStyle(el.parentElement);
        return cs.position !== 'absolute' && !/auto|scroll/.test(pcs.overflowX) && (r.left < p.left - 2 || r.right > p.right + 2);
      })
      .map((el) => `${el.tagName.toLowerCase()}.${[...el.classList].join('.')} (${el.clientWidth}px, needs ${el.scrollWidth}px): ${el.textContent.trim().replace(/\s+/g, ' ').slice(0, 50)}`);
  if (!window.augur) window.__errors.push('the page never started (a module failed to load)');
  else {
    for (const tab of only ? [only] : ['live', 'liveedge', 'history', 'call', 'bets', 'pals', 'players', 'playersfew', 'you', 'titles', 'titlesone', 'mypals', 'mypalsone', 'mypalssend', 'mypalsroll', 'mypalsbusy', 'mypalskept', 'model', 'settings', 'staking', 'ownmodel', 'sync', 'changelog', 'updates', 'offair', 'liveauto', 'autobet', 'timecall', 'betsauto', 'livefight', 'liveframe']) {
      // "liveauto" is Live with auto betting armed and counting down, signed in to Kick; "autobet" is its Settings
      // page; "betsauto" is Your bets once Augur has auto bet; "liveframe" is "liveauto" with the stream's frame up
      // (last: it leaves the frame up for its screenshot)
      DATA.auto_off ||= DATA.auto_view;
      const autoOn = ['liveauto', 'autobet', 'timecall', 'liveframe'].includes(tab);
      DATA.auto_view = autoOn ? { ...DATA.auto_on, countdown_until: Date.now() + 9000 } : DATA.auto_off;
      window.augur.state.auto = DATA.auto_view;
      if (tab === 'autobet' || tab === 'timecall') DATA.get_settings = { ...DATA.get_settings, auto_bet: { ...DATA.get_settings.auto_bet, enabled: true, channel: 'the-stream', test_mode: false } };
      DATA.bets_plain ||= DATA.bets_view;
      DATA.bets_view = tab === 'betsauto' ? DATA.bets_view_auto : DATA.bets_plain;
      // "playersfew" is Players with only 4 pals in the box: room enough to stack the cards' rolls
      DATA.player_all ||= DATA.player;
      DATA.player = tab === 'playersfew' ? { ...DATA.player_all, roster: DATA.player_all.roster.slice(0, 4) } : DATA.player_all;
      // "ownmodel" is Settings › Model with self-tuning off and your own values
      const own = DATA.get_settings;
      if (tab === 'ownmodel') DATA.get_settings = { ...own, model_auto: false };
      // "changelog" is Settings › Updates when up to date: the changelog built in
      if (tab === 'changelog') DATA.update_view = { ...DATA.update_ready, latest: null, ready: false, updated_from: null };
      // "updates" is Settings › Updates with a new version downloaded and ready (and its bar over the window)
      if (tab === 'updates') {
        DATA.update_view = DATA.update_ready;
        window.augur.showUpdate(DATA.update_ready);
      }
      // "bets" is History's Your bets view; "staking", "sync" and "updates" are Settings pages
      window.augur.state.view = ['bets', 'betsauto'].includes(tab) ? 'bets' : 'calls';
      // "titles" is You › Titles, every title by category
      // "titlesone" is the same with one category's tab picked
      window.augur.state.youView = ['titles', 'titlesone'].includes(tab) ? 'titles' : tab.startsWith('mypals') ? 'pals' : 'profile';
      // "mypals" is You › Pals; "mypalsone" with Jellroy picked and Roll clicked (waiting to confirm), "mypalsroll"
      // with a roll made (the old and the new side by side)
      // "mypalsbusy" with the dice rolling, "mypalskept" with the new roll kept (both Swee's real reroll)
      DATA.reroll_sheet_before ||= DATA.reroll_open;
      if (tab.startsWith('mypals')) DATA.reroll_open = { mypalsroll: DATA.reroll_after, mypalsbusy: DATA.reroll_busy, mypalskept: DATA.reroll_kept }[tab] || DATA.reroll_sheet_before;
      // "mypalsone": the panel, read fresh, says Maybe where the box as last read said otherwise
      if (tab === 'mypalsone') DATA.reroll_open = { ...DATA.reroll_sheet_before, pal: { ...DATA.reroll_sheet_before.pal, advice: { ...DATA.reroll_sheet_before.pal.advice, tag: 'Maybe' } } };
      // "call" is History with the first call's breakdown opened from its row
      window.augur.state.call = null;
      // "offair" is Live with no duel up, after a stream
      if (tab === 'offair') window.augur.state.live = { ...DATA.live, prediction: null, queue: [], off_air: DATA.off_air, title: 'Last duel' };
      // "liveedge" is Live at its edges: a race too close to call (the favourite left with about 1.5% HP), owners
      // meeting for the first time and pals that never have, after the live loop stalled and was started again
      else if (tab === 'liveedge') {
        const p = DATA.live.prediction;
        const t = p.pick === 'home' ? { t_home: p.score.t_away * 0.985 } : { t_away: p.score.t_home * 0.985 };
        window.augur.state.live = { ...DATA.live, stalled: 'Augur stopped following the site at 17:11 UTC (stuck working out the call on Korsche v Herbil) and started again: fights in between weren’t called', prediction: { ...p, score: { ...p.score, ...t }, owners: { summary: 'first meeting', since: null, owners: [], meetings: [] }, pal_h2h: { home_wins: 0, away_wins: 0, meetings: [], pages_scanned: 1 } } };
      } else if (tab === 'livefight') {
        // "livefight" is Live while the duel is fought: the first two thirds of a stored tape, still going
        const hits = DATA.call_detail.fight.hits;
        const upto = hits[Math.floor((hits.length * 2) / 3)].t;
        window.augur.state.live = { ...DATA.live, live: true, fight: { hits: hits.filter((h) => h.t <= upto), secs: upto + 1 } };
      } else window.augur.state.live = DATA.live;
      window.augur.state.settingsPage = ['staking', 'sync', 'updates', 'autobet', 'timecall'].includes(tab) ? tab : tab === 'ownmodel' ? 'model' : tab === 'changelog' ? 'updates' : 'general';
      // "welcome" is the fresh install's overlay, over Live
      await window.augur.show(['bets', 'call', 'callsplit', 'betsauto'].includes(tab) ? 'history' : ['staking', 'sync', 'changelog', 'updates', 'ownmodel', 'autobet', 'timecall'].includes(tab) ? 'settings' : ['welcome', 'offair', 'liveedge', 'liveauto', 'livefight', 'liveframe'].includes(tab) ? 'live' : ['titles', 'titlesone'].includes(tab) || tab.startsWith('mypals') ? 'you' : tab === 'playersfew' ? 'players' : tab);
      await sleep(300);
      // the stream's frame on Live: the headline's "stream ✓" and the stream line's chip each show it on hover (the
      // line's to the left of the column, clear of the player and chat drawn over the page), and a redraw keeps it up
      if (tab === 'liveframe') {
        const hover = async (el) => {
          const r = el.getBoundingClientRect();
          dispatchEvent(new MouseEvent('mousemove', { clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 }));
          el.dispatchEvent(new MouseEvent('mouseenter'));
          await sleep(200);
        };
        const head = document.querySelector('#main .stage .sr[data-shot]');
        const line = document.querySelector('#main .kstr [data-shot]');
        const f = (out.frame = { head: head?.innerText || '', line: line?.innerText || '' });
        if (head && line) {
          await hover(head);
          f.headPop = !!document.querySelector('.shotpop img');
          head.dispatchEvent(new MouseEvent('mouseleave'));
          await hover(line);
          const pop = document.querySelector('.shotpop');
          const [b, col] = [pop?.getBoundingClientRect(), document.querySelector('.kcol').getBoundingClientRect()];
          f.linePop = !!pop?.querySelector('img');
          f.said = pop?.innerText || '';
          f.leftOfColumn = !!b && b.right <= col.left && b.left >= 0 && b.bottom <= innerHeight;
          await window.augur.show('live');
          await sleep(200);
          f.kept = document.querySelectorAll('.shotpop').length === 1 && !!document.querySelector('.shotpop img');
        }
      }
      // a time call waiting out slow mode counts down like the bet does (then Live goes back as it was)
      if (tab === 'liveauto') {
        const was = window.augur.state.auto;
        window.augur.state.auto = { ...DATA.auto_on, phase: 'sending', command: '!time under', message: 'Time call !time under (22s line)', countdown_until: Date.now() + 7000, bet: null };
        await window.augur.show('live');
        const said = () => (document.querySelector('#main .kst')?.innerText || '').replace(/\s+/g, ' ');
        const first = said();
        await sleep(1300);
        out.timeWait = { first, later: said() };
        window.augur.state.auto = was;
        await window.augur.show('live');
        await sleep(200);
      }
      // the page and every box in it that scrolls (its panel's title, and how much it holds against what shows)
      const scrolling = () =>
        [...document.querySelectorAll('#main, #main *')]
          .filter((el) => /auto|scroll/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 2)
          .map((el) => `${el.closest('.panel')?.querySelector('h3')?.textContent || el.className}: ${el.clientHeight} of ${el.scrollHeight}px`);
      out.scrollers ||= {};
      // the headline's two sides keep their text inside the stage and clear of the middle (the art behind them can't push them)
      const stageFits = () => {
        const st = document.querySelector('#main .stage');
        if (!st) return null;
        const [b, mid] = [st.getBoundingClientRect(), st.querySelector('.cmid').getBoundingClientRect()];
        return [...st.querySelectorAll(':scope > .fx :is(.nm, .ow > span, .ctags, .els)')].every((el) => {
          const r = el.getBoundingClientRect();
          return r.left >= b.left - 1 && r.right <= b.right + 1 && (r.right <= mid.left + 1 || r.left >= mid.right - 1);
        });
      };
      out.scrollers[tab] = scrolling();
      // every number in a ring (a rate ring, the chance dial, the sidebar's activity ring) keeps clear of it: its glyphs (the box's width, about
      // three quarters of the font's height) stay 2px inside the ring's inner edge
      out.rings ||= {};
      out.rings[tab] = [...document.querySelectorAll('#main .ring, #main .dialw, #bf:not([hidden])')]
        .filter((r) => {
          const svg = r.querySelector('svg').getBoundingClientRect();
          const b = r.querySelector('b, span');
          const range = document.createRange();
          range.selectNodeContents(b);
          const t = range.getBoundingClientRect();
          const fs = parseFloat(getComputedStyle(b).fontSize);
          const inner = svg.width * (r.classList.contains('ring') ? 23.5 / 60 : r.id === 'bf' ? 13.25 / 36 : 46 / 120);
          const [cx, cy, tx, ty] = [svg.left + svg.width / 2, svg.top + svg.height / 2, t.left + t.width / 2, t.top + t.height / 2];
          r.dataset.fit = `${r.querySelector('b, span').textContent} off centre ${(tx - cx).toFixed(1)},${(ty - cy).toFixed(1)}, ${t.width.toFixed(1)}x${t.height.toFixed(1)} at ${fs}px, ring ${svg.width.toFixed(1)}x${svg.height.toFixed(1)}, room ${(inner - 2).toFixed(1)}`;
          return Math.hypot(Math.abs(tx - cx) + t.width / 2, Math.abs(ty - cy) + fs * 0.36) > inner - 2;
        })
        .map((r) => r.dataset.fit);
      // a pal box's cards line up: in each row of cards, the talent rolls start at the same height
      if (['players', 'playersfew', 'mypals'].includes(tab)) {
        const rows = {};
        for (const c of document.querySelectorAll('.bxp')) (rows[Math.round(c.getBoundingClientRect().top)] ||= []).push(Math.round(c.querySelector('.bxi').getBoundingClientRect().top - c.getBoundingClientRect().top));
        out[tab + 'Stacked'] = !!document.querySelector('.bxbox.roomy');
        out[tab + 'BoxRows'] = Object.values(rows).map((tops) => Math.max(...tops) - Math.min(...tops));
        // the art behind a card is decoration: the cards and the box are the same size without it
        const sizes = () => JSON.stringify([...document.querySelectorAll('.bxbox, .bxp')].map((el) => [el.offsetWidth, el.offsetHeight, el.scrollHeight]));
        const arts = [...document.querySelectorAll('.bxart')];
        const withArt = sizes();
        arts.forEach((a) => (a.style.display = 'none'));
        out[tab + 'BoxArt'] = { shown: arts.filter((a) => a.querySelector('img')).length, cards: document.querySelectorAll('.bxp').length, same: sizes() === withArt };
        arts.forEach((a) => (a.style.display = ''));
      }
      if (tab === 'bets') out.betRows = document.querySelectorAll('#main tr[data-call]').length;
      // Updates' panels don't run into each other, and their text stays inside them (the changelog scrolls in its own)
      if (tab === 'updates' || tab === 'changelog') {
        const ps = [...document.querySelectorAll('#main .stackc > .panel')].map((p) => [p, p.getBoundingClientRect()]);
        out[tab + 'Apart'] = ps.every(([p, b], i) =>
          (i === 0 || b.top >= ps[i - 1][1].bottom) &&
          [...p.querySelectorAll('*')].every((el) => {
            if (el.parentElement.closest('.fillin')) return true;
            const r = el.getBoundingClientRect();
            return !r.height || r.bottom <= b.bottom + 1;
          }));
      }
      if (tab === 'live' || tab === 'liveedge') {
        // the head to head and the HP race keep everything inside their panels (a list scrolls inside its own box),
        // and the race's end labels apart
        const inside = (panel) => !!panel && [...panel.querySelectorAll('*')].every((el) => {
          if (el.parentElement.closest('.fillin')) return true;
          const [r, b] = [el.getBoundingClientRect(), panel.getBoundingClientRect()];
          return !r.height || (r.bottom <= b.bottom + 1 && r.right <= b.right + 1);
        });
        const ends = [...document.querySelectorAll('.hr .re')].map((e) => e.getBoundingClientRect());
        out[tab + 'Stage'] = stageFits();
        out[tab + 'Panels'] = {
          h2h: inside(document.querySelector('.hh')),
          race: inside(document.querySelector('.hr')),
          // a box that scrolls down mustn't also scroll sideways (a grey bar under the pals with scroll bars always on)
          sideways: [...document.querySelectorAll('.hh .fillin, .hh .hhm')].some((el) => el.scrollWidth > el.clientWidth),
          ends: ends.length,
          apart: ends.length === 2 && (ends[0].bottom <= ends[1].top || ends[1].bottom <= ends[0].top),
          meetings: document.querySelectorAll('.hh .hhr').length,
          won: document.querySelectorAll('.hh .hhr .hp.w').length,
        };
      }
      if (tab === 'callsplit') {
        document.querySelector('#main tr[data-call]')?.click();
        await sleep(400);
        document.querySelector('.ledger em.split')?.click();
        await sleep(200);
      }
      if (tab === 'call') {
        document.querySelector('#main tr[data-call]')?.click();
        await sleep(400);
        out.callStage = stageFits();
        out.chart = { lines: document.querySelectorAll('.worm path.wline').length, proj: document.querySelectorAll('.worm .wproj').length, hits: document.querySelectorAll('.worm line.ws').length, ko: !!document.querySelector('.worm .wko') };
        // hovering the first hit shows that moment: its time, both sides' HP and the hit, tagged first
        const wsvg = document.querySelector('.worm .wsvg');
        const stem = document.querySelector('.worm line.ws');
        if (wsvg && stem) {
          const b = wsvg.getBoundingClientRect();
          const sx = b.left + (+stem.getAttribute('x1') / wsvg.viewBox.baseVal.width) * b.width;
          wsvg.dispatchEvent(new MouseEvent('mousemove', { clientX: sx, clientY: b.top + b.height / 2, bubbles: true }));
          const tip = document.querySelector('.worm .wtip');
          out.chart.tip = tip && !tip.hidden ? tip.innerText : '';
        }
        out.fits = document.getElementById('main').scrollHeight <= document.getElementById('main').clientHeight + 1;
        out.scrollers[tab] = scrolling();
      }
      const visible = () => [...document.querySelectorAll('.tgrp')].filter((g) => !g.hidden).map((g) => g.querySelector('h4').textContent);
      if (tab.startsWith('mypals') && tab !== 'mypals') {
        const confirm = ['mypalsone', 'mypalssend'].includes(tab);
        [...document.querySelectorAll('.bxp.own')].find((c) => c.innerText.includes(confirm ? 'Jellroy' : 'Swee'))?.click();
        await sleep(300);
        if (confirm) document.getElementById('mrr-roll')?.click();
        await sleep(100);
        // the card on the left says what the panel on the right says
        if (tab === 'mypalsone') out.sameTag = [[...document.querySelectorAll('.bxp.own')].find((c) => c.innerText.includes('Jellroy'))?.querySelector('.tag')?.textContent.split(' ')[0], document.querySelector('.mrr-pal .tag')?.textContent];
        out.scrollers[tab] = scrolling();
        // "mypalssend": the credits spent, and the box is read again
        if (tab === 'mypalssend') {
          window.__calls = [];
          document.querySelector('.mrr [data-form][data-price]')?.click();
          await sleep(300);
          out.afterSend = window.__calls;
        }
      }
      if (tab === 'titlesone') {
        document.querySelector('.tcat[data-tg="1"]')?.click();
        await sleep(100);
        out.titlesShown = visible();
      }
      if (tab === 'titles') {
        out.titlesAll = document.querySelectorAll('.tmap:not([hidden]) .mrow').length;
        // every category's cards, a tab at a time (All is the map), then back to All for the screenshot
        const cats = [];
        const cut = new Set();
        // a title's name and blurb show in full (a long one is cut short only if it must be), and so do the earned
        // ones; the names also with every letter 0.8px wider, which cuts the ones Windows' CI found cut under the old rule
        const widen = (on) =>
          document.querySelectorAll('#main *').forEach((el) => (el.style.letterSpacing = on ? `calc(${getComputedStyle(el).letterSpacing === 'normal' ? '0px' : getComputedStyle(el).letterSpacing} + 0.8px)` : ''));
        const check = (sel, both) => {
          // cut means hidden: text that runs past a box that shows its overflow isn't cut (the spill check sees it)
          for (const el of document.querySelectorAll(sel)) {
            if (getComputedStyle(el).overflow === 'visible') continue;
            if (el.scrollWidth > el.clientWidth + 1 || (both && el.scrollHeight > el.clientHeight + 1)) cut.add(el.textContent);
          }
        };
        for (const wide of [false, true]) {
          for (const b of document.querySelectorAll('.tcat[data-tg]:not([data-tg="all"])')) {
            b.click();
            await sleep(30);
            if (!wide) cats.push(document.querySelector('.tall').closest('.panel').innerText);
            widen(wide);
            await sleep(10);
            check(wide ? '.tall .tcb b' : '.tall .tcb b, .tall .tcb small:not(.tfew):not(.thold)', true);
            widen(false);
          }
        }
        // the earned list measures its names as it's drawn (a long one takes a whole row), so it's checked as drawn
        check('.tearned .ter b', false);
        out.titlesCats = cats.join('\n');
        out.titlesCut = [...cut];
        document.querySelector('.tcat[data-tg="all"]').click();
        await sleep(30);
      }
      out[tab] = document.getElementById('main').innerText;
      out.spills[tab] = spills();
      // text faded nearly out, counting its boxes' opacity (a chart's rule once faded How Augur called it to 14%)
      out.faded ||= {};
      out.faded[tab] = [...document.querySelectorAll('#main *')]
        .filter((el) => {
          if (el.closest('svg') || !el.checkVisibility() || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) return false;
          let o = 1;
          for (let e = el; e && e !== document.body; e = e.parentElement) o *= parseFloat(getComputedStyle(e).opacity);
          return o < 0.3;
        })
        .map((el) => `${el.tagName.toLowerCase()}.${[...el.classList].join('.')}: ${el.textContent.trim().slice(0, 40)}`);
      // who's ahead runs left to right: no step of its line goes back in time
      out.wormBack ||= {};
      out.wormBack[tab] = [...document.querySelectorAll('#main .wline')].filter((p) => {
        const xs = [...p.getAttribute('d').matchAll(/[ML]([\d.]+) /g)].map((m) => +m[1]);
        return xs.some((v, i) => i && v < xs[i - 1]);
      }).length;
      if (tab === 'live' || tab === 'liveedge') {
        // the page fits the window: its panels scroll inside, the page doesn't
        out[tab + 'Fits'] = document.getElementById('main').scrollHeight <= document.getElementById('main').clientHeight + 1;
      }
      if ((tab === 'live' || tab === 'liveedge') && !only) {
        // Windows draws text a few pixels wider than a Mac: Live keeps fitting with every letter 0.4px wider (not
        // in the screenshots)
        const els = [...document.querySelectorAll('#main *')];
        const was = els.map((el) => getComputedStyle(el).letterSpacing);
        els.forEach((el, i) => (el.style.letterSpacing = `calc(${was[i] === 'normal' ? '0px' : was[i]} + 0.4px)`));
        await sleep(50);
        out.spills[tab + 'Wide'] = spills();
      }
      if (tab === 'call' && !only) {
        // an old call: no tape, no fighters, no factors kept
        const full = DATA.call_detail;
        DATA.call_detail = { ...full, call: { ...full.call, fighters: null }, sides: [], model: null, settings: null, fight: { ...full.fight, hits: [], hp: [[[0, 100]], [[0, 100]]], moves: [[], []], biggest: [] } };
        window.augur.state.call = null;
        await window.augur.show('history');
        await sleep(200);
        document.querySelector('#main tr[data-call]')?.click();
        await sleep(300);
        out.callBare = document.getElementById('main').innerText;
        out.spills.callBare = spills();
        // a call where a side leaned on unlisted moves: its sum is divided down, shown as its own step
        DATA.call_detail = { ...full, model: { ...full.model, doubt: 1.6, p_home: 1 / (1 + Math.exp(-full.model.total / 1.6)) } };
        window.augur.state.call = null;
        await window.augur.show('history');
        await sleep(200);
        document.querySelector('#main tr[data-call]')?.click();
        await sleep(300);
        out.callDoubt = document.getElementById('main').innerText;
        // a fight with nothing hidden: the reader's check on it, beside the call (and one that misread)
        const check = async (r) => {
          DATA.call_detail = { ...full, stream_reads: [{ at: 1, outcome: r.outcome, side: 'both', stats: '7484/885/1034 and 6902/941/1033', detail: r.detail || '', latency: 1.2, height: 1080, shot: '2-' + r.outcome + '.jpg' }] };
          window.augur.state.call = null;
          await window.augur.show('history');
          await sleep(200);
          document.querySelector('#main tr[data-call]')?.click();
          await sleep(300);
          const sr = document.querySelector('#main .sr');
          if (!sr) return null;
          // hovering the chip shows the frame and what it read beside it, inside the window; leaving hides it
          sr.dispatchEvent(new MouseEvent('mouseenter'));
          await sleep(200);
          const pop = document.querySelector('.shotpop');
          const box = pop?.getBoundingClientRect();
          const out = { text: sr.innerText, said: pop?.innerText || '', cls: sr.className, thumb: !!sr.querySelector('img'), frame: !!pop?.querySelector('img'), inside: !!box && box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight, wide: box?.width || 0 };
          sr.dispatchEvent(new MouseEvent('mouseleave'));
          out.hidden = !document.querySelector('.shotpop');
          return out;
        };
        out.callCheck = await check({ outcome: 'checked' });
        out.callMisread = await check({ outcome: 'misread', detail: 'the stream read 7484/885/1084 and 6902/941/1033, the site shows 7484/885/1034 and 6902/941/1033' });
        DATA.call_detail = full;
        // the money under the dial with auto betting: one that went through is your bet, said once; one that was
        // skipped isn't news; one that went wrong tags your bet, in a word
        const ledger = async (detail) => {
          DATA.call_detail = detail;
          window.augur.state.call = null;
          await window.augur.show('history');
          await sleep(200);
          document.querySelector('#main tr[data-call]')?.click();
          await sleep(300);
          return { text: document.querySelector('.ledger')?.innerText || '', cols: document.querySelectorAll('.ledger .lc').length, spills: spills(), split: document.querySelector('.ledger em.split .bkd')?.textContent || '' };
        };
        const reply = '1100 on AWAY - if it wins you get 1320 (1.2x), it was placed before the bell';
        out.callAuto = await ledger({ ...full, bet: { ...full.bet, via: { via: 'auto', status: 'confirmed' } }, auto_bet: { status: 'confirmed', command: full.bet.augur_command, reply } });
        const timed = { time_status: 'confirmed', time_command: '!t u', time_line: 18, time_outcome: 'right', time_extra: 1250, time_check: 'paid as the rule says' };
        out.callTime = await ledger({ ...full, bet: { ...full.bet, via: { via: 'auto', status: 'confirmed' } }, auto_bet: { status: 'confirmed', command: full.bet.augur_command, reply, ...timed } });
        const pool = '1100 on AWAY - if it wins you get 1375 (1.25x) +~200 pool share (1575 total so far, moves until lock), if it loses you get 0';
        out.callTimePool = await ledger({ ...full, bet: { ...full.bet, via: { via: 'auto', status: 'confirmed' } }, auto_bet: { status: 'confirmed', command: full.bet.augur_command, reply: pool, ...timed } });
        out.callTimeLate = await ledger({ ...full, bet: { ...full.bet, via: { via: 'auto', status: 'confirmed' } }, auto_bet: { status: 'confirmed', command: full.bet.augur_command, reply, ...timed, time_check: "by the rule: the payout has a pool share the reply didn't show" } });
        // a won auto bet's result, split on hover: its fixed rate, its time call as the site said, and the pool share
        const won = { ...full.bet, via: { via: 'auto', status: 'confirmed' }, stake: 5000, result: 2699 };
        const wonReply = '5000 on HOME (max for you: 5000) - if it wins you get 6250 (1.25x) +~1850 pool share (8100 total so far, moves until lock)';
        out.callSplit = await ledger({ ...full, bet: won, auto_bet: { status: 'confirmed', command: '!h all', amount: 5000, reply: wonReply, ...timed, time_outcome: 'wrong', time_extra: -601, time_check: 'stated by the site: K.O. 0:26, under 20s: the time call missed, 601 credits less.' } });
        // its time call went in but isn't scored yet: the rest isn't all pool share
        const pending = { time_status: 'confirmed', time_command: '!t u', time_line: 20 };
        out.callSplitPending = await ledger({ ...full, bet: { ...won, result: 2745 }, auto_bet: { status: 'confirmed', command: '!h all', amount: 5000, reply: wonReply, ...pending } });
        out.callSkip = await ledger({ ...full, auto_bet: { status: 'skipped', command: full.bet.augur_command, reason: 'you bet on it yourself' } });
        out.callFail = await ledger({ ...full, auto_bet: { status: 'unconfirmed', command: full.bet.augur_command, reason: 'the bot never answered it' } });
        DATA.call_detail = full;
        // Back: the list again, in the same range and view
        document.getElementById('back')?.click();
        await sleep(300);
        out.callBack = document.getElementById('main').innerText;
        out.callBackRange = document.querySelector('.seg button[data-r].on')?.dataset.r;
      }
      DATA.get_settings = own;
    }
  }
  out.sidebar = document.querySelector('.side')?.innerText || '';
  // the activity spot's rules, for what the stand-in bridge can't send (events): a call arriving from another computer,
  // the launch's catch-up, and the bets import alongside the background fetch
  {
    const { activity, FLASH_MS } = await import('./lib/activity.js');
    const now = 1_000_000;
    const sync = { on: true, last_sync: now - 1000 };
    const flash = { at: now - 2000, from: 'Gaming PC', summary: '2 calls' };
    const line = (a) => a && [a.kind, a.short, a.label, a.long.split('\n').length].join('|');
    out.activity = {
      arrived: line(activity({ sync, flash }, now)),
      faded: activity({ sync, flash }, now + FLASH_MS),
      settings: activity({ sync, flash: { ...flash, summary: 'strategy, max from' } }, now)?.short,
      catchup: line(activity({ fetch: { phase: 'catchup', done: 3, total: 12 }, sync }, now)),
      nothingNew: activity({ fetch: { phase: 'catchup', done: 0, total: 0 }, sync }, now),
      both: line(activity({ fetch: { phase: 'duels', done: 1, total: 4 }, bets: { phase: 'bets', done: 1, total: 2 }, sync }, now)),
      idle: activity({ fetch: { phase: 'done' }, bets: { phase: 'done' }, sync }, now),
      // the ring holds a number: the minutes until the site is asked again, the share when paused or stopped
      waiting: line(activity({ fetch: { phase: 'duels', done: 1, total: 4, resume_at: now + 4 * 60_000 } }, now)),
      paused: line(activity({ fetch: { phase: 'duels', done: 1, total: 4, paused: true } }, now)),
      stopped: line(activity({ fetch: { phase: 'duels', done: 1, total: 4, gave_up: true } }, now)),
    };
  }
  if (!only) {
    // an event redraws the page on screen that shows its data (what each page asks for when drawn), and leaves You ›
    // Pals alone, so a reroll under way isn't dropped
    const after = async (tab, youView, ev) => {
      window.augur.state.youView = youView;
      await window.augur.show(tab);
      await sleep(300);
      window.__calls = [];
      window.__emit(ev, ev === 'bets' ? { phase: 'done', done: 0 } : 1);
      await sleep(300);
      return window.__calls;
    };
    out.redraws = {
      model: await after('model', 'profile', 'model'),
      callsModel: await after('model', 'profile', 'calls'),
      callsYou: await after('you', 'profile', 'calls'),
      callsPals: await after('you', 'pals', 'calls'),
      betsPals: await after('you', 'pals', 'bets'),
    };
    window.augur.state.youView = 'profile';
  }
  out.upbar = document.getElementById('upbar')?.innerText || '';
  // a fresh install's welcome, over everything
  window.augur?.showWelcome({ first_run: true });
  out.welcome = document.getElementById('welcome')?.innerText || '';
  if (only !== 'welcome') document.getElementById('welcome')?.remove();
  out.errors = window.__errors;
  document.getElementById('report').textContent = JSON.stringify(out);
})();
"#;

const TRAY_DRIVER: &str = r#"
// a new version downloaded and ready: the popover offers Restart to update
DATA.update_view = DATA.update_ready;
(async () => {
  document.body.style.width = '340px'; // the popover's width (headless Chrome's window can't be that narrow)
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  if (!window.augur) window.__errors.push('the popover never started (a module failed to load)');
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, errors: window.__errors });
})();
"#;

/// Renders the page in headless Chrome and returns its report.
fn render(port: u16, name: &str, shot: Option<(&Path, &str)>) -> Value {
    render_at(port, name, shot, shot_size())
}

/// The main window's size for screenshots: AUGUR_UI_SIZE=1024x576 (the smallest it goes), default 1280x720.
fn shot_size() -> (u32, u32) {
    std::env::var("AUGUR_UI_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or((1280, 720))
}

fn render_at(port: u16, name: &str, shot: Option<(&Path, &str)>, (w, h): (u32, u32)) -> Value {
    let chrome = chrome().expect("Chrome");
    // its own Chrome profile: tests run at the same time
    static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("augur-ui-{}-{name}-{run}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("http://127.0.0.1:{port}/test.html");
    let base = |c: &mut Command| {
        c.arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--hide-scrollbars")
            .arg("--default-background-color=00000000") // the popover's window is transparent around its card
            .arg("--lang=en-GB") // dates read the same on every machine ("11 Nov")
            .arg(format!("--user-data-dir={}", dir.join("profile").display()))
            // every page in one run, each with its clicks and waits
            .arg("--virtual-time-budget=30000");
    };
    let mut c = Command::new(&chrome);
    base(&mut c);
    // the report is read at the same window size as the screenshots, so layout checks see what they show
    let out = c.arg(format!("--window-size={w},{h}")).arg("--dump-dom").arg(format!("{url}?vh={h}")).output().expect("run Chrome");
    let dom = String::from_utf8_lossy(&out.stdout);
    let report = dom.split("<pre id=\"report\" style=\"display:none\">").nth(1).and_then(|s| s.split("</pre>").next()).unwrap_or("");
    let report = html_unescape(report);
    if let Some((folder, tab)) = shot {
        let mut c = Command::new(&chrome);
        base(&mut c);
        let _ = c
            .arg(format!("--window-size={w},{h}"))
            .arg(format!("--screenshot={}", folder.join(format!("{tab}.png")).display()))
            .arg(format!("{url}#tab={tab}"))
            .output();
    }
    let _ = std::fs::remove_dir_all(&dir);
    serde_json::from_str(&report)
        .unwrap_or_else(|e| panic!("no report from the {name} page ({e}); Chrome said: {}", String::from_utf8_lossy(&out.stderr)))
}

/// Credits as the pages show them: +2,105 / −500.
fn signed(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!(
        "{}{out}",
        if n > 0 {
            "+"
        } else if n < 0 {
            "\u{2212}"
        } else {
            ""
        }
    )
}

fn html_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&#39;", "'").replace("&amp;", "&")
}

/// Every count 1,000 times bigger (a long-running install, a big balance), for the layout checks below. Ids,
/// times, rolls, ranks and positions keep their values.
fn bigger(v: &mut Value, key: &str) {
    let k = key.to_ascii_lowercase();
    let keep = ["id", "seq", "pos", "at", "ms", "n", "z", "of"].contains(&k.as_str())
        || ["_id", "_at", "_ms"].iter().any(|e| k.ends_with(e))
        || ["iv", "tier", "rank", "secs", "hp_left", "zoom", "width", "height", "version"].iter().any(|e| k.contains(e))
        || k.starts_with("lv")
        || k.starts_with("page");
    match v {
        Value::Number(n) if !keep => {
            if let Some(i) = n.as_i64().filter(|i| *i != 0) {
                *v = json!(i * 1000);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|x| bigger(x, key)),
        Value::Object(map) => map.iter_mut().for_each(|(k, x)| bigger(x, k)),
        _ => {}
    }
}

/// Big numbers fit: with every count 1,000 times bigger, no text spills out of its box on any tab.
#[test]
fn big_numbers_fit() {
    if !have_chrome() {
        return;
    }
    let mut data = fixture_data();
    bigger(&mut data, "");
    let port = serve("index.html", &data, MAIN_DRIVER);
    // the size the window is laid out at (smaller windows zoom it down)
    let r = render_at(port, "main", None, (1280, 720));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let spills: Vec<String> = r["spills"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(tab, list)| list.as_array().unwrap().iter().map(move |x| format!("{tab}: {}", x.as_str().unwrap_or(""))))
        .collect();
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        let folder = folder.join("big");
        std::fs::create_dir_all(&folder).unwrap();
        for tab in [
            "live",
            "liveedge",
            "history",
            "call",
            "bets",
            "pals",
            "players",
            "you",
            "titles",
            "titlesone",
            "mypals",
            "mypalsone",
            "mypalsroll",
            "mypalsbusy",
            "mypalskept",
            "model",
            "settings",
            "staking",
            "ownmodel",
            "sync",
            "changelog",
            "updates",
            "offair",
        ] {
            render(port, tab, Some((&folder, tab)));
        }
    }
    assert!(spills.is_empty(), "text spills out of its box with big numbers:\n{}", spills.join("\n"));
}

/// Long names fit: the longest pal names and 25-character owners (Kick's longest) stay inside the headline on Live
/// and in a call's breakdown, clear of the middle, and spill nowhere.
#[test]
fn long_names_fit() {
    if !have_chrome() {
        return;
    }
    let mut data = fixture_data();
    for call in ["/live/detail/call", "/call_detail/call"] {
        let call = data.pointer_mut(call).expect("a call in the fixture");
        call["home_pal"] = json!("Jormuntide Ignis");
        call["away_pal"] = json!("Bellanoir Libero");
        call["home_owner"] = json!("player-with-a-long-name-1");
        call["away_owner"] = json!("player-with-a-long-name-2");
    }
    let port = serve("index.html", &data, MAIN_DRIVER);
    let r = render_at(port, "main", None, (1280, 720));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    for tab in ["live", "call"] {
        assert_eq!(r[format!("{tab}Stage")], true, "{tab}: long names run into the middle or out of the headline");
        assert_eq!(r["spills"][tab], json!([]), "{tab}: long names spill: {}", r["spills"][tab]);
    }
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        let folder = folder.join("long");
        std::fs::create_dir_all(&folder).unwrap();
        for tab in ["live", "call"] {
            render(port, tab, Some((&folder, tab)));
        }
    }
}

/// A call made after the learner found a home edge: How Augur called it adds it as a step of its own, after the
/// factors, and the total takes it in.
#[test]
fn a_home_edge_shows_in_the_breakdown() {
    if !have_chrome() {
        return;
    }
    let mut data = fixture_data();
    let model = data.pointer_mut("/call_detail/model").expect("a call with its factors in the fixture");
    let total = model["total"].as_f64().unwrap();
    model["home_edge"] = json!(0.15);
    model["p_home"] = json!(1.0 / (1.0 + (-(total + 0.15)).exp()));
    let port = serve("index.html", &data, MAIN_DRIVER);
    let r = render_at(port, "main", None, (1280, 720));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let call = r["call"].as_str().unwrap().to_lowercase();
    assert!(call.contains("home edge +0.15"), "{call}");
    assert!(call.contains(&format!("log-odds {}", signed_logit(total + 0.15))), "the total takes it in: {call}");
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        let folder = folder.join("homeedge");
        std::fs::create_dir_all(&folder).unwrap();
        render(port, "call", Some((&folder, "call")));
    }
}

/// Settings the learner blended out of steps of 0.05 can carry float noise (0.1 + 0.2 is 0.30000000000000004): Model
/// shows them as 0.3, in the settings and in what it changed.
#[test]
fn noisy_settings_read_cleanly() {
    if !have_chrome() {
        return;
    }
    let noisy = 0.1 + 0.2;
    let mut data = fixture_data();
    data["model_view"]["settings"]["HIT_WEIGHT"] = json!(noisy);
    let at_ms = data["model_view"]["changes"][0]["at_ms"].clone();
    data["model_view"]["changes"] =
        json!([{ "at_ms": at_ms, "key": "HIT_WEIGHT", "from": noisy, "to": 0.25, "loss": [0.647, 0.646], "n": 239 }]);
    let port = serve("index.html", &data, MAIN_DRIVER);
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        let folder = folder.join("noisy");
        std::fs::create_dir_all(&folder).unwrap();
        render(port, "model", Some((&folder, "model")));
    }
    let r = render_at(port, "main", None, (1280, 720));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let model = r["model"].as_str().unwrap();
    assert!(model.contains("^0.3") && !model.contains("0000"), "{model}");
}

/// A log-odds number as the breakdown writes it: a sign (− for minus), two places.
fn signed_logit(x: f64) -> String {
    format!(
        "{}{:.2}",
        if x > 0.0 {
            "+"
        } else if x < 0.0 {
            "−"
        } else {
            ""
        },
        x.abs()
    )
}

/// A call whose auto bet had a time call: the breakdown says so under the K.O., with the kind of bet it was on.
#[test]
fn a_time_call_shows_in_the_breakdown() {
    if !have_chrome() {
        return;
    }
    let mut data = fixture_data();
    let detail = data.pointer_mut("/call_detail").expect("a call in the fixture");
    let command = detail["bet"]["augur_command"].clone();
    detail["bet"]["via"] = json!({ "via": "auto", "status": "confirmed" });
    detail["bet"]["stake"] = json!(5000);
    detail["bet"]["result"] = json!(2961);
    detail["auto_bet"] = json!({
        "status": "confirmed", "command": command, "amount": 5000, "time_status": "confirmed", "time_command": "!t u", "time_line": 22,
        "time_outcome": "right", "time_extra": 1250, "time_check": "by the rule: a pool share hides the payout",
        "reply": "5000 on AWAY - if it wins you get 6250 (1.25x) +~368 pool share (6618 total so far, moves until lock), if it loses you get 0"
    });
    let port = serve("index.html", &data, MAIN_DRIVER);
    let r = render_at(port, "main", None, (1280, 720));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        let folder = folder.join("timecall");
        std::fs::create_dir_all(&folder).unwrap();
        render(port, "call", Some((&folder, "call")));
        // the result's breakdown card, open
        render(port, "callsplit", Some((&folder, "callsplit")));
    }
}

#[test]
fn every_tab_renders_headless() {
    if !have_chrome() {
        return;
    }
    let data = fixture_data();
    let r = render(serve("index.html", &data, MAIN_DRIVER), "main", None);
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    for (tab, faded) in r["faded"].as_object().unwrap() {
        assert_eq!(faded, &json!([]), "{tab}: text faded nearly out");
    }
    for (tab, back) in r["wormBack"].as_object().unwrap() {
        assert_eq!(back, &json!(0), "{tab}: who's ahead's line steps back in time");
    }
    // compared lowercased: labels are styled uppercase and innerText reflects that
    let text = |tab: &str| r[tab].as_str().unwrap_or("").to_lowercase();
    assert!(text("live").contains("wumpo"), "Live: {}", text("live"));
    assert!(text("live").contains("today 14/19 · 74%\n+12,345"), "Live's top shows today's calls and profit: {}", text("live"));
    assert!(!text("live").contains("auto bet"), "auto betting off, Live is as it was: {}", text("live"));
    assert!(
        text("liveedge").contains("missed calls") && !text("live").contains("missed calls"),
        "a stall this session says calls were missed: {}",
        text("liveedge")
    );
    assert!(
        text("livefight").contains("who’s ahead")
            && text("livefight").contains("live ·")
            && !text("livefight").contains("projected hp race"),
        "with the duel being fought, Live shows who's ahead in place of the projection: {}",
        text("livefight")
    );
    assert!(text("live").contains("projected hp race") && !text("live").contains("who’s ahead"), "before the bell, the projection");
    assert!(
        text("liveauto").contains(&augur_engine::autobet::chance_text(
            data["live"]["prediction"]["prob"].as_f64().unwrap(),
            &serde_json::from_value::<Vec<f64>>(data["auto_on"]["bars"].clone()).unwrap()
        )) && text("liveauto").contains("auto bet")
            && text("liveauto").contains("cancel")
            && text("liveauto").contains("into the-stream’s chat")
            && text("liveauto").contains("wumpo"),
        "Live with auto betting armed: the countdown with Cancel beside the call: {}",
        text("liveauto")
    );
    let tw = &r["timeWait"];
    assert!(
        tw["first"].as_str().unwrap_or("").contains("(22s line) in 7 s")
            && tw["later"].as_str().unwrap_or("").contains("(22s line) in 6 s"),
        "a time call's wait counts down: {tw}"
    );
    let f = &r["frame"];
    let head = f["head"].as_str().unwrap_or("").to_lowercase();
    assert!(
        head.contains("stream") && head.contains('✓') && f["line"].as_str().unwrap_or("").to_lowercase() == "read",
        "Live shows the stream's read in its headline and on the stream line: {f}"
    );
    assert!(f["headPop"] == json!(true) && f["linePop"] == json!(true), "hovering either shows the frame: {f}");
    assert!(f["said"].as_str().unwrap_or("").contains("6389/734/763"), "with what it read under it: {f}");
    assert!(f["leftOfColumn"] == json!(true), "the stream line's frame opens left of the column, clear of the player: {f}");
    assert!(f["kept"] == json!(true), "Live redrawing keeps the frame up while it's hovered: {f}");
    assert!(
        text("autobet").contains("signed in as player-01")
            && text("autobet").contains("test mode")
            && text("autobet").contains("2:08 (median of 61 calls)")
            && text("autobet").contains("hidden until the bell, at the default stake; blank: never"),
        "Settings › Auto bet: {}",
        text("autobet")
    );
    assert!(
        text("timecall").contains("32 under, 18 over, so augur decides under")
            && text("timecall").contains("pool-share bets too")
            && text("timecall").contains("wait if kick can’t say"),
        "Settings › Time call: {}",
        text("timecall")
    );
    assert!(
        text("betsauto").contains("auto\n") || text("betsauto").contains("auto ×2"),
        "Your bets says which Augur placed: {}",
        text("betsauto")
    );
    assert!(
        text("betsauto").contains("time calls 1/1") && text("betsauto").contains("time call !t u 18s line · fixed · right +"),
        "Your bets shows each time call and what they've added: {}",
        text("betsauto")
    );
    assert!(
        text("betsauto").contains("auto bets") && text("betsauto").contains("you cancelled it") && text("betsauto").contains("manual ×2"),
        "the record of auto bets, and a fight you both bet on: {}",
        text("betsauto")
    );
    assert!(
        text("betsauto").contains("auto skipped") && text("betsauto").contains("some stats were still hidden 180s into picks"),
        "a missed call auto betting sat out says why: {}",
        text("betsauto")
    );
    assert!(text("history").contains("after the bell:"), "History shows a call that changed after picks closed: {}", text("history"));
    let p = &data["live"]["prediction"];
    let chance = format!("{}%", (p["prob"].as_f64().unwrap() * 100.0).round());
    assert!(text("live").contains(&chance), "Live shows the chance {chance}: {}", text("live"));
    assert!(text("live").contains(&p["lines"][0].as_str().unwrap().to_lowercase()), "Live shows the Yoda line");
    assert!(
        text("live").contains("stats are hidden until the bell: guessed"),
        "Live says the home stats were hidden and guessed: {}",
        text("live")
    );
    // the breakdown's pieces before the bell: the pick and its bet, how Augur is calling it (told in the present, no
    // result yet), the tale of the tape, and Live's own panels
    assert!(text("live").contains("augur calls\nwumpo") && text("live").contains("augur's pick"), "Live's headline: {}", text("live"));
    assert!(
        text("live").contains("how augur called it")
            && text("live").contains("counts most for wumpo")
            && text("live").contains("together")
            && text("live").contains("move power"),
        "how Augur is calling it: {}",
        text("live")
    );
    assert!(!text("live").contains("won anyway") && !text("live").contains("counted most"), "nothing's been won yet: {}", text("live"));
    // the model's settings are in a duel's breakdown and on Model; Live keeps its room for the fight
    assert!(
        !text("live").contains("the model it’s using") && text("call").contains("model used"),
        "Live leaves the settings to the breakdown"
    );
    assert!(
        ["tale of the tape", "rolls", "projected hp race", "head to head", "chat line", "up next"].iter().all(|x| text("live").contains(x)),
        "Live's panels: {}",
        text("live")
    );
    assert!(!text("live").contains("what decides it"), "the breakdown's sum stands in for What decides it: {}", text("live"));
    // the head to head: the owners' record and meetings (home owner's pal first, the winner marked), the pals' own
    assert!(
        (text("live").contains("5 meetings since 17 aug") || text("live").contains("5 meetings since aug 17"))
            && text("live").contains("player-12")
            && text("live").contains("2–3"),
        "Live shows the owners' record: {}",
        text("live")
    );
    assert!(text("live").contains("woolipop ryu\nvs\n♛splatterina"), "each meeting from the home owner's side: {}", text("live"));
    assert!(text("live").contains("pals") && text("live").contains("1–2"), "and the pals' record: {}", text("live"));
    assert!(!text("live").contains(" ."), "no stray space before a full stop: {}", text("live"));
    assert_eq!(r["livePanels"]["meetings"], json!(5), "every meeting is listed (the list scrolls)");
    assert_eq!(r["livePanels"]["won"], json!(5), "with its winner marked");
    // the race: both pals named with what's left, the K.O. marked, and a close race still apart
    assert!(text("live").contains("21%\nhp left") && text("live").contains("k.o.\nout first"), "the race's ends: {}", text("live"));
    assert!(text("live").contains("would need 27% longer"), "and the margin: {}", text("live"));
    assert!(
        text("liveedge").contains("neck and neck") && text("liveedge").contains("2%\nhp left"),
        "a race too close to call: {}",
        text("liveedge")
    );
    assert!(
        text("liveedge").contains("first meeting") && text("liveedge").contains("haven’t met") && text("liveedge").contains("never met"),
        "owners and pals who've never met: {}",
        text("liveedge")
    );
    assert_eq!((&r["liveFits"], &r["liveedgeFits"]), (&json!(true), &json!(true)), "Live fits the window without scrolling");
    for tab in ["liveStage", "liveedgeStage", "callStage"] {
        assert_eq!(r[tab], true, "{tab}: the headline's text runs into the middle or out of the stage");
    }
    for tab in ["livePanels", "liveedgePanels"] {
        let f = &r[tab];
        assert_eq!((&f["h2h"], &f["race"]), (&json!(true), &json!(true)), "{tab}: nothing spills out of the panels: {f}");
        assert_eq!(f["sideways"], json!(false), "{tab}: the head to head doesn't scroll sideways: {f}");
        assert_eq!((&f["ends"], &f["apart"]), (&json!(2), &json!(true)), "{tab}: the race's end labels never overlap: {f}");
    }
    assert!(text("history").contains("14 / 19"), "History: {}", text("history"));
    // a call's breakdown, opened from its row
    let d = &data["call_detail"];
    let call = text("call");
    let (home, away) = (d["call"]["home_pal"].as_str().unwrap().to_lowercase(), d["call"]["away_pal"].as_str().unwrap().to_lowercase());
    let ko = d["fight"]["ko"].as_str().unwrap();
    assert!(call.contains(&home) && call.contains(&away) && call.contains("augur called"), "the breakdown names both pals: {call}");
    assert!(call.contains(&format!("k.o.\n{ko}\n")) && call.contains("% hp left"), "the K.O. and HP left under the dial: {call}");
    assert!(call.contains("how it went") && call.contains("damage by move") && call.contains("wins by k.o."), "how the duel went: {call}");
    assert!(call.contains("counted most for"), "the breakdown says what swung the call most: {call}");
    assert!(
        call.contains("how augur called it") && call.contains("records") && call.contains("pal h2h") && call.contains("together"),
        "the model's sum: {call}"
    );
    assert!(
        call.contains("tale of the tape") && call.contains("augur 0.1.5") && call.contains("type edge"),
        "the tape and the settings: {call}"
    );
    assert!(call.contains("taken from its owner’s box"), "how the call was made: {call}");
    assert!(!call.contains("after the bell"), "the bell's call is in the history's line, not said twice: {call}");
    // the site's pal rank: each side's tier with its tags, and a row in the tale of the tape
    assert!(call.contains("#88\npal rank\n#171"), "the pal ranks in the tale of the tape: {call}");
    assert!(text("live").contains("#154\npal rank\n#98"), "Live reads the pal ranks from the feed: {}", text("live"));
    for (tab, tags) in [("call", "b\nwon"), ("live", "b\naugur's pick")] {
        assert!(text(tab).contains(tags), "{tab}: the tier sits with the side's tags: {}", text(tab));
    }
    let bet = &d["bet"];
    let (cmd, label) = (bet["augur_command"].as_str().unwrap().to_lowercase(), bet["label"].as_str().unwrap());
    assert!(bet["backed"].is_string(), "the seed has a bet on its newest call: {bet}");
    let side = if bet["backed"] == "home" { "!h" } else { "!a" };
    let yours = format!("your bet\n{label}\n{side} {}\n", bet["stake"].as_u64().unwrap());
    assert!(call.contains(&format!("augur’s bet\n{cmd}\n")) && call.contains(&yours), "the money on it, Augur's and yours: {call}");
    // how the call changed: each version's chance, auto bet's bet, the bell's (on another pal)
    let late = d["call"]["late"][0].as_str().map(|s| if s == "home" { &home } else { &away }).cloned().unwrap_or_default();
    let steps = format!(
        "called {}%\n›\n0:12 {}%\n›\nbet {cmd}\n›\nbell {late} ",
        ((d["call"]["prob"].as_f64().unwrap() - 0.04) * 100.0).round(),
        (d["call"]["prob"].as_f64().unwrap() * 100.0).round()
    );
    assert!(call.contains(&steps), "how the call changed, in a line ({steps:?}): {call}");
    assert_eq!(r["chart"]["lines"], json!(2), "the gap's line, coloured above and below the middle");
    assert_eq!(r["chart"]["hits"].as_u64().unwrap() as usize, d["fight"]["hits"].as_array().unwrap().len(), "a stem per hit");
    assert_eq!(r["chart"]["ko"], json!(true), "the K.O. is marked");
    assert_eq!(r["chart"]["proj"], json!(1), "with Augur's projected gap behind it");
    let tip = r["chart"]["tip"].as_str().unwrap_or("").to_lowercase();
    assert!(tip.contains("first hit") && tip.contains('%') && tip.contains("0:"), "hovering a hit shows the moment: {tip}");
    assert_eq!(r["fits"], json!(true), "the breakdown fits the window without scrolling");
    let bare = r["callBare"].as_str().unwrap().to_lowercase();
    assert!(
        bare.contains("no fight tape")
            && bare.contains("no fighters saved")
            && bare.contains("no numbers kept")
            && bare.contains("not saved with this call"),
        "an old call without a tape or fighters still opens: {bare}"
    );
    assert!(r["callBack"].as_str().unwrap().to_lowercase().contains("calibration"), "Back returns to the calls");
    // a fight with nothing hidden shows the reader's check on it, its frame (no thumbnail) on hover
    let (ok, bad) = (&r["callCheck"], &r["callMisread"]);
    assert!(
        ok["text"].as_str().unwrap().contains('✓')
            && ok["cls"].as_str().unwrap().contains("ok")
            && ok["frame"] == true
            && ok["thumb"] == false
            && ok["inside"] == true
            && ok["wide"].as_f64().unwrap() >= 400.0
            && ok["hidden"] == true
            && ok["said"].as_str().unwrap().contains("both sides read as the site showed them"),
        "a check that agreed: {ok}"
    );
    assert!(
        bad["text"].as_str().unwrap().contains('✕')
            && bad["cls"].as_str().unwrap().contains("bad")
            && bad["said"].as_str().unwrap().contains("the stream read 7484/885/1084"),
        "a misread: {bad}"
    );
    let doubt = r["callDoubt"].as_str().unwrap().to_lowercase();
    assert!(doubt.contains("less sure ÷1.60") && doubt.contains("unlisted moves"), "a call made less sure says so in its sum: {doubt}");
    assert!(!call.contains("less sure"), "and one that wasn't doesn't: {call}");
    assert!(!call.contains("home edge"), "and none shows without one: {call}");
    let auto = &r["callAuto"];
    let text_of = |v: &Value| v["text"].as_str().unwrap().to_lowercase();
    let timed = &r["callTime"];
    assert!(
        timed["cols"] == json!(3)
            && text_of(timed).contains("19% hp left\n!t u 18s · fixed · right +1,250")
            && timed["spills"] == json!([]),
        "the breakdown shows the time call, its line, the kind of bet, how it went and what it added: {timed}"
    );
    assert_eq!(
        r["callSplit"]["split"],
        json!(
            "How +2,699 was madeFixed rate5,000 at 1.25x+1,250Time call!t u · as the site said−601Pool sharewhat’s left+2,050Profit+2,699"
        ),
        "a won auto bet's result shows what it was made of: {}",
        r["callSplit"]
    );
    assert_eq!(
        r["callSplitPending"]["split"],
        json!("How +2,745 was madeFixed rate5,000 at 1.25x+1,250Time call and pool sharethe time call isn’t scored yet+1,495Profit+2,745"),
        "an unscored time call isn't counted as pool share: {}",
        r["callSplitPending"]
    );
    assert_eq!(r["callTime"]["split"], json!(""), "a lost bet has nothing to split");
    for case in ["callTimePool", "callTimeLate"] {
        assert!(
            text_of(&r[case]).contains("!t u 18s · pool · right"),
            "a pool-share bet says so, even one whose share came later: {}",
            r[case]
        );
    }
    assert!(
        auto["cols"] == json!(3)
            && text_of(auto).contains("your bet\nauto\n")
            && !text_of(auto).contains("auto bet")
            && !text_of(auto).contains("1320"),
        "an auto bet that went through is your bet, said once, without the bot's reply: {auto}"
    );
    assert!(
        r["callSkip"]["cols"] == json!(3) && !text_of(&r["callSkip"]).contains("auto bet"),
        "a skipped auto bet isn't news: {}",
        r["callSkip"]
    );
    let fail = &r["callFail"];
    assert!(
        fail["cols"] == json!(3) && text_of(fail).contains("your bet\nunconfirmed\n") && !text_of(fail).contains("never answered"),
        "an auto bet that went wrong says so in a word, the reason on hover: {fail}"
    );
    for v in [auto, fail] {
        assert_eq!(v["spills"], json!([]), "the money under the dial fits: {v}");
    }
    assert_eq!(r["callBackRange"], json!("today"), "in the range it was in");
    // everything fits at 1280x720 without a box scrolling inside it, even in the report's shorter window: only the
    // lists that grow without end (History's calls and your bets) scroll
    for (tab, tight) in r["rings"].as_object().unwrap() {
        assert!(tight.as_array().unwrap().is_empty(), "{tab}: a ring's number runs into the ring: {tight}");
    }
    for (tab, boxes) in r["scrollers"].as_object().unwrap() {
        let allowed = ["history", "bets", "betsauto"].contains(&tab.as_str());
        assert!(allowed || boxes.as_array().unwrap().is_empty(), "{tab}: boxes scroll inside it: {boxes}");
    }
    assert!(r["betRows"].as_u64().unwrap() > 0, "Your bets rows with a call open its breakdown too");
    for tab in ["updates", "changelog"] {
        assert_eq!(r[format!("{tab}Apart")], true, "{tab}: the Updates panels overlap or spill");
    }
    assert!(
        text("you").contains("248,120")
            && text("you").contains("predictions")
            && text("you").contains("tournament champion")
            && text("you").contains("16 of 52")
            && text("you").contains("lamball cryst")
            && text("you").contains("4 of 356"),
        "You: {}",
        text("you")
    );
    assert!(text("sidebar").contains("you"), "signed in, the sidebar has You: {}", text("sidebar"));
    assert!(text("you").contains("all titles ›"), "You links to its Titles view: {}", text("you"));
    assert_eq!(r["titlesAll"], json!(7), "All shows every category");
    assert_eq!(r["titlesShown"], json!(["Predictions"]), "a category tab shows just that category");
    assert!(
        text("titles").contains("16 titles earned")
            && text("titles").contains("36 still to unlock")
            && text("titles").contains("closest to unlock")
            && text("titles").contains("every title")
            && text("titles").contains("in the pit")
            && text("titles").contains("tournaments"),
        "Titles: {}",
        text("titles")
    );
    // each category's tab: its blurb, a ladder's steps, a crown's holder, the element ring and a locked title's progress
    let cats = r["titlesCats"].as_str().unwrap_or("").to_lowercase();
    assert!(
        cats.contains("send your pal in and win fights.")
            && cats.contains("pit regular")
            && cats.contains("held by player-44")
            && cats.contains("nobody holds it yet")
            && cats.contains("dragon")
            && cats.contains("312/400")
            && cats.contains("sparring bag"),
        "Titles, category by category: {cats}"
    );
    assert_eq!(r["titlesCut"], json!([]), "titles cut short");
    assert!(!text("titles").contains("your balance"), "Titles is its own view: {}", text("titles"));
    // You › Pals: your box with what a reroll would do, the reroll waiting for a second click, and a roll made
    let mine = text("mypals");
    assert!(
        mine.contains("your pals")
            && mine.contains("win chance now → after a reroll")
            && mine.contains("worth it")
            && mine.contains("reroll · 250"),
        "You › Pals: {mine}"
    );
    let one = text("mypalsone");
    assert!(
        one.contains("jellroy") && one.contains("spend 250 credits") && one.contains("cancel"),
        "a roll waits for its second click: {one}"
    );
    assert_eq!(r["afterSend"], json!(["reroll_send", "own_box"]), "a roll sent reads the box again, so the cards catch up");
    assert_eq!(r["sameTag"], json!(["Maybe", "Maybe"]), "the card takes the tag from the panel read fresh");
    // the page on screen catches up with an event, without being opened again
    let asked = |k: &str| r["redraws"][k].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(asked("model").contains(&"model_view".into()), "self-tuning finished: Model redraws: {:?}", asked("model"));
    assert!(asked("callsModel").contains(&"model_view".into()), "a call settled: Model redraws: {:?}", asked("callsModel"));
    assert!(asked("callsYou").contains(&"you_view".into()), "a call settled: You redraws: {:?}", asked("callsYou"));
    assert!(
        asked("callsPals").is_empty() && asked("betsPals").is_empty(),
        "You › Pals is left alone: {:?} {:?}",
        asked("callsPals"),
        asked("betsPals")
    );
    let roll = text("mypalsroll");
    assert!(roll.contains("keep new") && roll.contains("stay with old") && roll.contains("augur’s pick"), "a roll made: {roll}");
    assert!(roll.contains("57.0%") && roll.contains("28.0%"), "each roll's win chance: {roll}");
    assert!(roll.contains("better overall, +159") && roll.contains("15 minutes"), "the site's verdict and its time limit: {roll}");
    assert!(text("mypalsbusy").contains("rolling your ivs"), "the dice rolling: {}", text("mypalsbusy"));
    let kept = text("mypalskept");
    assert!(
        kept.contains("kept! your swee fights with these now.") && kept.contains("roll for 500 credits"),
        "kept, at the doubled price: {kept}"
    );
    assert!(
        text("offair").contains("off air") && text("offair").contains("last stream") && text("offair").contains("latest calls"),
        "Live off air: {}",
        text("offair")
    );
    assert!(
        // the date as the machine's locale writes it ("11 nov" or "nov 11")
        text("offair").contains("last stream · ")
            && text("offair").contains(" 14/19 · 74%\n−1,046")
            && text("offair").contains("you, on its calls")
            && text("offair").contains("all your bets that day: −1,046, with fights augur didn’t call"),
        "off air, the pills at the top are the last stream's: {}",
        text("offair")
    );
    assert!(
        text("welcome").contains("welcome to augur")
            && text("welcome").contains("import a backup")
            && text("welcome").contains("start fresh"),
        "a fresh install's welcome: {}",
        text("welcome")
    );
    assert!(text("sidebar").contains("25%") && text("sidebar").contains("fetching"), "the sidebar shows the fetch: {}", text("sidebar"));
    let a = &r["activity"];
    assert_eq!(a["arrived"], json!("sync|+2|Synced|2"), "calls from another computer, then when it last synced: {a}");
    assert_eq!((&a["faded"], &a["idle"], &a["nothingNew"]), (&json!(null), &json!(null), &json!(null)), "nothing going on: {a}");
    assert_eq!(a["settings"], json!("✓"), "settings arriving: {a}");
    assert_eq!(a["catchup"], json!("fetch|25%|Catch-up|2"), "the launch's catch-up: {a}");
    assert_eq!(a["both"], json!("fetch|25%|Fetching|3"), "the fetch shows, the bets import is in the hover: {a}");
    assert_eq!(
        (&a["waiting"], &a["paused"], &a["stopped"]),
        (&json!("fetch|4m|Site busy|1"), &json!("fetch|25%|Paused|1"), &json!("fetch|25%|Stopped|1")),
        "the word goes under the ring, not in it: {a}"
    );
    let stake = data["live"]["stake"]["command"].as_str().unwrap();
    assert!(
        !stake.is_empty() && text("live").contains(&format!("{stake}\n")) && text("live").contains(" credits\ncopy\n"),
        "Live offers the bet {stake} with a copy button: {}",
        text("live")
    );
    let b = &data["bets_view"]["comparison"];
    assert!(text("bets").contains("following augur") && text("bets").contains("deviated"), "Your bets: {}", text("bets"));
    assert!(
        text("bets").contains("by staking")
            && text("bets").contains("default or max: 5,000 from 70%, 500 below, sitting out under 65%")
            && text("bets").contains("scaled: 500 at 55% up to 5,000 at 85%"),
        "Your bets splits the calls by the staking settings they were staked with: {}",
        text("bets")
    );
    assert!(
        text("bets").contains(&format!("{} left on the table", signed(b["missed_augur"].as_i64().unwrap()))),
        "Your bets totals missed fights apart: {}",
        text("bets")
    );
    assert!(text("bets").contains("no call"), "Your bets lists bets on fights Augur didn't call");
    assert!(
        text("pals").contains("chillet lux") && text("pals").contains("rocket slam"),
        "Pals shows the species and its real hits: {}",
        text("pals")
    );
    assert!(text("players").contains("nyafia primo"), "Players: {}", text("players"));
    assert_eq!(r["playersfewStacked"], true, "a box with room to spare stacks its cards' rolls");
    assert_eq!(r["playersStacked"], false, "a full box keeps its cards' rolls side by side");
    for tab in ["players", "playersfew", "mypals"] {
        let rows = r[format!("{tab}BoxRows")].as_array().unwrap_or_else(|| panic!("{tab}: no pal box cards"));
        assert!(!rows.is_empty() && rows.iter().all(|d| d.as_i64() == Some(0)), "{tab}: the box cards' rows don't line up: {rows:?}");
        let art = &r[format!("{tab}BoxArt")];
        assert_eq!(art["shown"], art["cards"], "{tab}: every card shows its pal's art: {art}");
        assert_eq!(art["same"], true, "{tab}: the art changes the size of the box or its cards");
    }
    assert!(
        text("model").contains("history test")
            && text("model").contains("learned from your duels")
            && text("model").contains("type edge bonus 1.4× → 1.5×"),
        "Model: {}",
        text("model")
    );
    assert!(
        text("model").contains("waits for real calls: 19 of 60") || text("model").contains("waits for real calls"),
        "Model: {}",
        text("model")
    );
    assert!(
        text("ownmodel").contains("tune itself") && text("ownmodel").contains("use the learned values"),
        "Settings › Model: {}",
        text("ownmodel")
    );
    assert!(
        text("settings").contains("chat lines")
            && text("settings").contains("notify with each result")
            && text("settings").contains("a new random wait"),
        "Settings: {}",
        text("settings")
    );
    assert!(text("staking").contains("what it would suggest") && text("staking").contains("sit out"), "Staking: {}", text("staking"));
    assert!(text("sync").contains("gaming pc") && text("sync").contains("back up"), "Sync & data: {}", text("sync"));
    assert!(
        text("updates").contains("augur 0.2.0 is ready")
            && text("updates").contains("restart to update")
            && text("updates").contains("faster history"),
        "Updates: {}",
        text("updates")
    );
    assert!(
        text("updates").contains("updated to 0.1.1")
            && text("updates").contains("calls show their k.o. time")
            && text("updates").contains("a line that wraps onto the next one")
            && text("updates").contains("this version"),
        "after an update, what changed comes from the changelog built in: {}",
        text("updates")
    );
    assert!(
        text("changelog").contains("changelog")
            && text("changelog").contains("the first version")
            && text("changelog").contains("this version"),
        "up to date, Updates shows the changelog built in: {}",
        text("changelog")
    );
    assert!(
        !text("updates").contains("@player-01") && !text("updates").contains("full changelog"),
        "the notes are tidied: {}",
        text("updates")
    );
    assert!(text("upbar").contains("restart to update"), "a ready update floats a bar over the window: {}", text("upbar"));

    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        std::fs::create_dir_all(&folder).unwrap();
        let port = serve("index.html", &data, MAIN_DRIVER);
        for tab in [
            "live",
            "liveedge",
            "history",
            "call",
            "bets",
            "pals",
            "players",
            "playersfew",
            "you",
            "titles",
            "titlesone",
            "mypals",
            "mypalsone",
            "mypalsroll",
            "mypalsbusy",
            "mypalskept",
            "model",
            "settings",
            "staking",
            "ownmodel",
            "sync",
            "welcome",
            "changelog",
            "updates",
            "offair",
            "liveauto",
            "autobet",
            "timecall",
            "betsauto",
            "livefight",
            "liveframe",
        ] {
            render(port, tab, Some((&folder, tab)));
        }
    }
}

/// Settings fits the smallest window the app allows (1024x576, `tauri.conf.json`) without the page or a box scrolling:
/// its rows tighten when the window is shorter than the usual 720.
#[test]
fn settings_fit_the_smallest_window() {
    if !have_chrome() {
        return;
    }
    let r = render_at(serve("index.html", &fixture_data(), MAIN_DRIVER), "main", None, (1024, 576));
    for tab in ["settings", "staking", "ownmodel", "autobet", "timecall", "sync", "updates", "changelog"] {
        assert_eq!(r["scrollers"][tab], json!([]), "Settings › {tab} scrolls at 1024x576");
    }
}

#[test]
fn tray_popover_renders_headless() {
    if !have_chrome() {
        return;
    }
    let r = render(serve("tray.html", &fixture_data(), TRAY_DRIVER), "tray", None);
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let tray = r["tray"].as_str().unwrap();
    assert!(tray.contains("WUMPO") || tray.contains("Wumpo"), "tray: {tray}");
    assert!(tray.contains("Copy for chat"));
    assert!(tray.contains("Copy bet"), "the tray copies the bet command: {tray}");
    assert!(tray.contains("Restart to update"), "the tray offers a ready update: {tray}");
    assert!(tray.contains("Today 14/19 · 74% · +12,345"), "today's calls and what your bets made: {tray}");
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        std::fs::create_dir_all(&folder).unwrap();
        render_at(serve("tray.html", &fixture_data(), TRAY_DRIVER), "tray", Some((&folder, "tray")), (340, 600));
    }
    assert!(tray.contains("Today 14/19"));
}

// No duel up, after a stream: the popover says how it went.
const TRAY_OFF_AIR_DRIVER: &str = r#"
DATA.live = { ...DATA.live, prediction: null, queue: [], off_air: DATA.off_air, title: 'Last duel' };
(async () => {
  document.body.style.width = '340px'; // the popover's width
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_off_air_renders_headless() {
    if !have_chrome() {
        return;
    }
    let r = render(serve("tray.html", &fixture_data(), TRAY_OFF_AIR_DRIVER), "tray-off-air", None);
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let tray = r["tray"].as_str().unwrap();
    let t = tray.to_lowercase();
    assert!(
        t.contains("off air") && t.contains("14/19") && t.contains("best run 8") && (t.contains("11 nov") || t.contains("nov 11")),
        "the last stream: {tray}"
    );
    assert!(tray.contains("over"), "the latest calls: {tray}");
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        std::fs::create_dir_all(&folder).unwrap();
        render_at(serve("tray.html", &fixture_data(), TRAY_OFF_AIR_DRIVER), "tray-off-air", Some((&folder, "tray-off-air")), (340, 540));
    }
}

// Between duels: the next one queued, with a long name, and another behind it.
const TRAY_BETWEEN_DRIVER: &str = r#"
DATA.live = { ...DATA.live, prediction: null, off_air: DATA.off_air, title: 'Last duel',
  queue: [{ pos: 1, home: 'player-28', away: 'a-very-long-kick-name-indeed-2026' }, { pos: 2, home: 'player-37', away: 'player-20' }] };
(async () => {
  document.body.style.width = '340px'; // the popover's width
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  // the long name stays on one line, trimmed inside its half
  const names = [...document.querySelectorAll('.nu-s > span:last-child')];
  const oneLine = names.every((n) => n.getClientRects().length === 1 && n.scrollWidth >= n.clientWidth);
  const inside = names.every((n) => n.getBoundingClientRect().right <= document.getElementById('pop').getBoundingClientRect().right);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, oneLine, inside, errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_between_duels_shows_the_next_one() {
    if !have_chrome() {
        return;
    }
    let r = render(serve("tray.html", &fixture_data(), TRAY_BETWEEN_DRIVER), "tray-between", None);
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let tray = r["tray"].as_str().unwrap();
    let t = tray.to_lowercase();
    assert!(t.contains("between duels") && t.contains("next up") && t.contains("player-28"), "the next duel: {tray}");
    assert!(t.contains("+1 queued") && !t.contains("player-37"), "only the next duel, and how many more: {tray}");
    assert!(t.contains("last stream"), "the stream card isn't called today when it wasn't: {tray}");
    assert_eq!((r["oneLine"].as_bool(), r["inside"].as_bool()), (Some(true), Some(true)), "long names stay on one line inside the card");
    if let Some(folder) = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from) {
        std::fs::create_dir_all(&folder).unwrap();
        render_at(serve("tray.html", &fixture_data(), TRAY_BETWEEN_DRIVER), "tray-between", Some((&folder, "tray-between")), (340, 600));
    }
}

// The live feed answered with something Augur can't read: the popover says so, rather than "can't reach".
const TRAY_UNREADABLE_DRIVER: &str = r#"
DATA.live = { ...DATA.live, prediction: null, queue: [], off_air: DATA.off_air, error: "couldn't read the live state: invalid type: null, expected a string" };
(async () => {
  document.body.style.width = '340px';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_says_when_the_feed_cant_be_read() {
    if !have_chrome() {
        return;
    }
    let r = render(serve("tray.html", &fixture_data(), TRAY_UNREADABLE_DRIVER), "tray-unreadable", None);
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let t = r["tray"].as_str().unwrap().to_lowercase();
    assert!(t.contains("can’t read palduels") && !t.contains("can’t reach"), "{t}");
}

/// The saved PalDuels sign-in stopped working: a red bar over every tab with Sign in again, a red dot on Settings,
/// and Settings › Account and Your bets say so. Ends on Settings › Account for the screenshot.
const SESSION_DRIVER: &str = r#"
DATA.account = { signed_in: true, name: 'player-07', session: 'expired', checked_at: Date.now() - 60000, expired_at: Date.now() - 3 * 3600000 };
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(300);
  const out = { bar: document.getElementById('sessbar')?.innerText || '', dot: document.querySelector('.nav.gear').classList.contains('dot-bad') };
  window.augur.state.view = 'bets';
  await window.augur.show('history');
  await sleep(300);
  out.bets = document.getElementById('main').innerText;
  out.barOnHistory = !!document.getElementById('sessbar');
  window.augur.state.settingsPage = 'account';
  await window.augur.show('settings');
  await sleep(300);
  out.account = document.getElementById('main').innerText;
  out.again = !!document.getElementById('si');
  out.errors = window.__errors;
  document.getElementById('report').textContent = JSON.stringify(out);
})();
"#;

#[test]
fn an_expired_sign_in_shows_everywhere() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render(serve("index.html", &fixture_data(), SESSION_DRIVER), "session", shots.as_deref().map(|f| (f, "session")));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let bar = r["bar"].as_str().unwrap().to_lowercase();
    assert!(bar.contains("sign-in has expired") && bar.contains("3h ago") && bar.contains("sign in again"), "{bar}");
    assert!(r["dot"] == json!(true) && r["barOnHistory"] == json!(true), "{r}");
    assert!(r["bets"].as_str().unwrap().to_lowercase().contains("sign-in expired 3h ago"), "{}", r["bets"]);
    let account = r["account"].as_str().unwrap().to_lowercase();
    assert!(account.contains("expired: palduels stopped taking your sign-in 3h ago") && r["again"] == json!(true), "{account}");
}

/// The same in the popover: a red card with Sign in, above everything else.
const TRAY_SESSION_DRIVER: &str = r#"
DATA.account = { signed_in: true, name: 'player-07', session: 'expired', checked_at: 1, expired_at: 1 };
(async () => {
  document.body.style.width = '340px';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, fix: !!document.getElementById('sfix'), errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_warns_when_the_sign_in_expired() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render_at(
        serve("tray.html", &fixture_data(), TRAY_SESSION_DRIVER),
        "tray-session",
        shots.as_deref().map(|f| (f, "tray-session")),
        (340, 640),
    );
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let t = r["tray"].as_str().unwrap().to_lowercase();
    assert!(t.contains("palduels sign-in expired") && r["fix"] == json!(true), "{t}");
    // working, it says nothing
    let ok = render(serve("tray.html", &fixture_data(), &TRAY_SESSION_DRIVER.replace("'expired'", "'ok'")), "tray-session-ok", None);
    assert!(!ok["tray"].as_str().unwrap().to_lowercase().contains("sign-in expired"), "{}", ok["tray"]);
}

/// palduels.com changed pages Augur reads: a gold bar over every tab naming them and what goes without, a red dot on
/// Settings, Settings › Account saying since when, the popover's card, and the call that's up saying what it went
/// without. Ends on Settings › Account for the screenshot.
const SITE_DRIVER: &str = r#"
const changed = (page, used_for) => ({ reader: null, page, used_for, ok_at: null, broken_since: Date.now() - 2 * 3600000, misses: 3, last: 'unrecognised' });
DATA.site_health = [changed("pal pages' duel lists", "the pals' head-to-head and hidden moves in calls"), changed("players' pal boxes", 'stats for a side the site hides until the bell'),
  { reader: null, page: 'the live state', used_for: 'every call', ok_at: Date.now(), broken_since: null, misses: 0, last: 'read' }];
DATA.live.detail.missing = ["pal pages' duel lists", "players' pal boxes"];
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(300);
  const out = { bar: document.getElementById('sitebar')?.innerText || '', dot: document.querySelector('.nav.gear').classList.contains('dot-bad') };
  await window.augur.show('live');
  await sleep(300);
  out.live = document.getElementById('main').innerText;
  window.augur.state.settingsPage = 'account';
  await window.augur.show('settings');
  await sleep(300);
  out.account = document.getElementById('main').innerText;
  out.check = !!document.getElementById('sitecheck');
  out.errors = window.__errors;
  document.getElementById('report').textContent = JSON.stringify(out);
})();
"#;

#[test]
fn a_changed_site_page_shows_everywhere() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render(serve("index.html", &fixture_data(), SITE_DRIVER), "site", shots.as_deref().map(|f| (f, "site")));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let bar = r["bar"].as_str().unwrap().to_lowercase();
    assert!(
        bar.contains("palduels.com changed 2 pages augur reads") && bar.contains("2h ago") && bar.contains("hidden moves in calls"),
        "{bar}"
    );
    assert_eq!(r["dot"], json!(true));
    let live = r["live"].as_str().unwrap().to_lowercase();
    assert!(
        live.contains("without pal pages’ duel lists, players’ pal boxes")
            || live.contains("without pal pages' duel lists, players' pal boxes"),
        "{live}"
    );
    let account = r["account"].as_str().unwrap().to_lowercase();
    assert!(account.contains("changed: pal pages' duel lists, since 2h ago") && r["check"] == json!(true), "{account}");
    // all read: no bar, and Settings says so
    let ok = render(
        serve(
            "index.html",
            &fixture_data(),
            &SITE_DRIVER
                .replace("DATA.site_health = [changed", "DATA.site_health = [].concat([changed")
                .replace("last: 'read' }];", "last: 'read' }]).slice(2);"),
        ),
        "site-ok",
        None,
    );
    assert_eq!(ok["errors"], json!([]), "script errors: {}", ok["errors"]);
    assert_eq!(ok["bar"], json!(""));
    assert!(ok["account"].as_str().unwrap().to_lowercase().contains("all recognised"), "{}", ok["account"]);
}

/// The same in the popover: a gold card naming the page, with Details.
#[test]
fn tray_popover_says_when_the_site_changed() {
    if !have_chrome() {
        return;
    }
    let driver = r#"
DATA.site_health = [{ reader: null, page: "players' pal boxes", used_for: 'stats for a side the site hides until the bell', ok_at: null, broken_since: 1, misses: 1, last: 'unrecognised' }];
(async () => {
  document.body.style.width = '340px';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, fix: !!document.getElementById('sitefix'), errors: window.__errors });
})();
"#;
    let r = render_at(serve("tray.html", &fixture_data(), driver), "tray-site", None, (340, 640));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let t = r["tray"].as_str().unwrap().to_lowercase();
    assert!(t.contains("palduels.com changed players' pal boxes") && r["fix"] == json!(true), "{t}");
}

/// You › Pals after keeping a new roll while the site's box still shows the old one: the card shows the kept IVs
/// (Swee's real roll: 28/92/95) and says the site is catching up; opening a pal never moves the cards.
const KEEP_DRIVER: &str = r#"
DATA.reroll_open = DATA.reroll_after;
DATA.reroll_send = DATA.reroll_kept;
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  window.augur.state.youView = 'pals';
  await window.augur.show('you');
  await sleep(400);
  const names = () => [...document.querySelectorAll('.bxp.own')].map((c) => c.querySelector('b')?.textContent || c.innerText.split('\n')[0]);
  const out = { before: names() };
  const swee = () => [...document.querySelectorAll('.bxp.own')].find((c) => c.innerText.includes('Swee'));
  swee()?.click();
  await sleep(400);
  out.opened = names();
  [...document.querySelectorAll('.mrr [data-form]')].find((b) => /keep new/i.test(b.textContent))?.click();
  await sleep(400);
  out.after = names();
  out.swee = swee()?.innerText || '';
  out.errors = window.__errors;
  document.getElementById('report').textContent = JSON.stringify(out);
})();
"#;

#[test]
fn a_kept_roll_shows_before_the_site_catches_up() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render(serve("index.html", &fixture_data(), KEEP_DRIVER), "keep", shots.as_deref().map(|f| (f, "mypalskeep")));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    assert!(r["before"].as_array().is_some_and(|b| b.len() > 2), "{r}");
    assert_eq!(r["before"], r["opened"], "opening a pal leaves the cards where they were");
    assert_eq!(r["before"], r["after"], "and so does keeping a roll");
    let swee = r["swee"].as_str().unwrap().to_lowercase();
    assert!(swee.contains("catching up") && swee.contains("28") && swee.contains("92") && swee.contains("95"), "{swee}");
}

/// Armed but unable to bet: the popover says why, with Fix; and with an auto bet already in on the fight, Copy bet
/// stays but dims beside its status.
const TRAY_AUTO_DRIVER: &str = r#"
DATA.auto_view = { ...DATA.auto_on, phase: 'done', problem: 'Signed out of Kick', blocking: true, bet: { status: 'confirmed', command: '!a 3900' } };
(async () => {
  document.body.style.width = '340px';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, fix: !!document.getElementById('afix'), copy: !!document.getElementById('cb'), dim: !!document.querySelector('#cb.dim'), errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_warns_when_auto_bet_cant_bet() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render(serve("tray.html", &fixture_data(), TRAY_AUTO_DRIVER), "tray-auto", shots.as_deref().map(|f| (f, "tray-auto")));
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let t = r["tray"].as_str().unwrap().to_lowercase();
    assert!(t.contains("auto bet can't bet\nsigned out of kick") && r["fix"] == json!(true), "{t}");
    assert!(
        r["copy"] == json!(true) && r["dim"] == json!(true) && t.contains("confirmed"),
        "an auto bet already in: Copy bet stays, dimmed, beside its status: {t}"
    );
}

/// Armed with the stream off air: a quiet card saying it's waiting, no warning (Kick greys the chat out off air).
const TRAY_AUTO_OFF_AIR_DRIVER: &str = r#"
DATA.auto_view = { ...DATA.auto_on, phase: 'idle', stream_live: false, problem: null };
DATA.live = { ...DATA.live, prediction: null, queue: [], off_air: DATA.off_air, title: 'Last duel' };
(async () => {
  document.body.style.width = '340px';
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 60 && !window.augur; i++) await sleep(100);
  await sleep(200);
  document.getElementById('report').textContent = JSON.stringify({ tray: document.getElementById('pop').innerText, fix: !!document.getElementById('afix'), errors: window.__errors });
})();
"#;

#[test]
fn tray_popover_is_quiet_about_auto_bet_off_air() {
    if !have_chrome() {
        return;
    }
    let shots = std::env::var_os("AUGUR_UI_SHOTS").map(PathBuf::from);
    let r = render(
        serve("tray.html", &fixture_data(), TRAY_AUTO_OFF_AIR_DRIVER),
        "tray-auto-off-air",
        shots.as_deref().map(|f| (f, "tray-auto-off-air")),
    );
    assert_eq!(r["errors"], json!([]), "script errors: {}", r["errors"]);
    let t = r["tray"].as_str().unwrap().to_lowercase();
    assert!(t.contains("auto bet armed\nwaiting for the stream") && !t.contains("can't bet") && r["fix"] == json!(false), "{t}");
}
