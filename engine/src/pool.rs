//! Your picks panel on the live page, which only shows signed in: while picks are open, the credits on each side
//! (the pool), and after a fight your last pick's result with what its time call added or cost. Kept for the money
//! side only, to split a bet's profit into its fixed rate, time call and pool share. Nothing here ever reaches a call,
//! a stake or auto betting's decisions.

use std::sync::OnceLock;

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::site::text;

/// What the panel says at one reading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    /// "open", "locked" or "idle" (between fights)
    pub phase: String,
    /// when picks opened on the fight up (ms), while they're open
    pub opened_at: Option<u64>,
    /// credits on (home, away), while picks are open: gone once they lock
    pub pool: Option<(u64, u64)>,
    pub last: Option<LastPick>,
}

/// Your last settled pick, as the panel says it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LastPick {
    /// the site's id for it: the stream, when picks opened on its fight, the fight's number
    pub id: String,
    /// when picks opened on its fight (ms)
    pub opened_at: u64,
    pub won: bool,
    /// whose pal won ("Your last pick: player-03 won")
    pub winner: String,
    /// credits made (+) or lost (-)
    pub result: i64,
    /// what the time call added (+) or cost (-), when the panel says
    pub time: Option<i64>,
    pub time_text: Option<String>,
}

/// None when there's no panel (signed out, the state's `pick` is null).
pub fn parse_panel(html: &str) -> Option<Panel> {
    if !html.contains("pk-top") {
        return None;
    }
    let num = |s: &str| s.replace(',', "").parse::<u64>().ok();
    let cap = |re: &Regex| re.captures(html).map(|c| c[1].to_string());
    let pool = match (cap(re(&HOME, r#"pk-tug-l">HOME <b>([\d,]+)</b>"#)), cap(re(&AWAY, r#"pk-tug-r"><b>([\d,]+)</b>"#))) {
        (Some(h), Some(a)) => num(&h).zip(num(&a)),
        _ => None,
    };
    Some(Panel {
        phase: cap(re(&PHASE, r#"pk-pill is-(\w+)"#)).unwrap_or_default(),
        opened_at: cap(re(&OPENED, r#"data-pk-open="(\d+)""#)).and_then(|s| s.parse().ok()),
        pool,
        last: last_pick(html),
    })
}

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS pools (       -- the last pool seen before picks locked, per fight
    opened_at INTEGER PRIMARY KEY,       -- when picks opened on it (ms): what ties it to a bet
    home INTEGER NOT NULL,
    away INTEGER NOT NULL,
    read_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS last_picks (  -- your last pick's result as the panel first said it after its fight
    id TEXT PRIMARY KEY,
    opened_at INTEGER NOT NULL,
    won INTEGER NOT NULL,
    winner TEXT NOT NULL,
    result INTEGER NOT NULL,
    time_effect INTEGER,                 -- what its time call added (+) or cost (-)
    time_text TEXT,
    seen_at INTEGER NOT NULL,
    result_later INTEGER                 -- a different result the panel showed later (it has dropped the time call's line)
);
"#;

/// Keeps what a reading shows: the pool while picks are open (the latest wins, so the one kept is the last before the
/// lock), and your last pick as first seen. The panel later shows the same pick without its time call's line and with
/// a different result, so a later reading never replaces the first; it's noted beside it.
pub fn record(conn: &Connection, p: &Panel, now: u64) -> Result<()> {
    if let (Some(at), Some((home, away)), "open") = (p.opened_at, p.pool, p.phase.as_str()) {
        conn.execute(
            "INSERT INTO pools (opened_at, home, away, read_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (opened_at) DO UPDATE SET home = excluded.home, away = excluded.away, read_at = excluded.read_at",
            params![at as i64, home as i64, away as i64, now as i64],
        )?;
    }
    if let Some(l) = &p.last {
        let seen: Option<i64> = conn.query_row("SELECT result FROM last_picks WHERE id = ?", [&l.id], |r| r.get(0)).optional()?;
        match seen {
            None => {
                conn.execute(
                    "INSERT INTO last_picks (id, opened_at, won, winner, result, time_effect, time_text, seen_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![l.id, l.opened_at as i64, l.won, l.winner, l.result, l.time, l.time_text, now as i64],
                )?;
            }
            Some(first) if first != l.result => {
                conn.execute("UPDATE last_picks SET result_later = ?2 WHERE id = ?1", params![l.id, l.result])?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// How long after picks open a bet can go in (they stay open for minutes; this is generous).
const BET_WINDOW_MS: i64 = 30 * 60_000;

/// What the site said a won bet's time call added or cost, and its words: the last pick on the fight whose picks
/// opened before `bet_at` (ms) and that `winner` (an owner's name) won.
pub fn stated_time(conn: &Connection, bet_at: u64, winner: &str) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT time_effect, COALESCE(time_text, '') FROM last_picks
             WHERE won = 1 AND time_effect IS NOT NULL AND opened_at <= ?1 AND ?1 - opened_at < ?2 AND lower(winner) = lower(?3)
             ORDER BY opened_at DESC LIMIT 1",
            params![bet_at as i64, BET_WINDOW_MS, winner],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// The pool (home, away) last seen before picks locked on the fight a bet at `bet_at` (ms) went into.
pub fn pool_for(conn: &Connection, bet_at: u64) -> Result<Option<(u64, u64)>> {
    Ok(conn
        .query_row(
            "SELECT home, away FROM pools WHERE opened_at <= ?1 AND ?1 - opened_at < ?2 ORDER BY opened_at DESC LIMIT 1",
            params![bet_at as i64, BET_WINDOW_MS],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
        )
        .optional()?)
}

// --- reading the panel ---

static HOME: OnceLock<Regex> = OnceLock::new();
static AWAY: OnceLock<Regex> = OnceLock::new();
static PHASE: OnceLock<Regex> = OnceLock::new();
static OPENED: OnceLock<Regex> = OnceLock::new();
static RESULT: OnceLock<Regex> = OnceLock::new();
static SPAN: OnceLock<Regex> = OnceLock::new();

fn re<'a>(cell: &'a OnceLock<Regex>, pattern: &str) -> &'a Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid pattern"))
}

fn last_pick(html: &str) -> Option<LastPick> {
    let c = re(&RESULT, r#"<div class="pk-result ([^"]*)" data-pk-result="([^"]*?:(\d+):\d+)""#).captures(html)?;
    let block = &html[c.get(0)?.start()..];
    let span = |class: &str| {
        re(&SPAN, r#"<(?:span|strong) class="(pk-result-[a-z]+)">(.*?)</(?:span|strong)>"#)
            .captures_iter(block)
            .find(|m| &m[1] == class)
            .map(|m| text(&m[2]))
    };
    let winner = span("pk-result-k")?.trim_start_matches("Your last pick:").trim().trim_end_matches(" won").trim().to_string();
    let result = signed(&span("pk-result-s")?)?;
    // "K.O. 0:26, under 20s: the time call missed, 601 credits less."
    let time_text = span("pk-result-time");
    let time = time_text.as_deref().and_then(|t| {
        let n = signed(t.split(':').next_back()?)?.abs();
        Some(if t.contains(" less") { -n } else { n })
    });
    Some(LastPick { id: c[2].to_string(), opened_at: c[3].parse().ok()?, won: c[1].contains("is-won"), winner, result, time, time_text })
}

/// The first whole number in some text, with its sign ("+2,699 credits", "−5,000 credits").
fn signed(s: &str) -> Option<i64> {
    let s = s.replace('\u{2212}', "-");
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let digits: String = s[start..].chars().take_while(|c| c.is_ascii_digit() || *c == ',').filter(char::is_ascii_digit).collect();
    let n: i64 = digits.parse().ok()?;
    Some(if s[..start].trim_end().ends_with('-') { -n } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/pages/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn reads_the_pool_and_the_last_pick() {
        let open = parse_panel(&page("pick-open.html")).unwrap();
        assert_eq!((open.phase.as_str(), open.opened_at, open.pool), ("open", Some(1_796_403_308_015), Some((6_340, 8_466))));
        let last = open.last.unwrap();
        assert_eq!(
            (last.id.as_str(), last.opened_at, last.won, last.winner.as_str(), last.result, last.time),
            ("streamer-1:1796402694934:9", 1_796_402_694_934, true, "player-03", 2_699, Some(-601))
        );
        assert!(last.time_text.unwrap().starts_with("K.O. 0:26, under 20s"));
        let locked = parse_panel(&page("pick-locked.html")).unwrap();
        assert_eq!((locked.phase.as_str(), locked.opened_at, locked.pool), ("locked", None, None), "the pool is gone once picks lock");
        let after = parse_panel(&page("pick-after.html")).unwrap();
        assert_eq!(after.last.as_ref().map(|l| (l.result, l.time)), Some((3_300, None)), "later, the same pick without its time call");
        let lost = parse_panel(&page("pick-lost.html")).unwrap().last.unwrap();
        assert_eq!((lost.won, lost.winner.as_str(), lost.result, lost.time), (false, "player-04", -5_000, None));
        assert_eq!(parse_panel("null"), None);
    }

    /// The pool and your results are for the money breakdown only: nothing that makes a call or a stake reads them.
    #[test]
    fn never_reaches_a_call() {
        for (file, src) in [
            ("model.rs", include_str!("model.rs")),
            ("predict.rs", include_str!("predict.rs")),
            ("stake.rs", include_str!("stake.rs")),
            ("learn.rs", include_str!("learn.rs")),
        ] {
            assert!(!src.contains("pool::") && !src.contains("last_picks") && !src.contains("FROM pools"), "{file} reads the pool");
        }
    }

    #[test]
    fn keeps_the_last_pool_and_the_first_result() {
        let conn = crate::db::open_memory().unwrap();
        let mut open = parse_panel(&page("pick-open.html")).unwrap();
        record(&conn, &open, 1).unwrap();
        open.pool = Some((7_000, 9_000));
        record(&conn, &open, 2).unwrap();
        record(&conn, &parse_panel(&page("pick-locked.html")).unwrap(), 3).unwrap();
        let bet_at = 1_796_403_308_015 + 40_000;
        assert_eq!(pool_for(&conn, bet_at).unwrap(), Some((7_000, 9_000)), "the last before the lock");
        record(&conn, &parse_panel(&page("pick-after.html")).unwrap(), 4).unwrap();
        let first_bet = 1_796_402_694_934 + 37_000;
        assert_eq!(stated_time(&conn, first_bet, "Player-03").unwrap().map(|t| t.0), Some(-601), "the first reading stands");
        let later: Option<i64> = conn.query_row("SELECT result_later FROM last_picks", [], |r| r.get(0)).unwrap();
        assert_eq!(later, Some(3_300));
        assert_eq!(stated_time(&conn, first_bet, "player-01").unwrap(), None, "another owner's win isn't this bet");
        assert_eq!(stated_time(&conn, 1_796_402_694_934 - 1, "player-03").unwrap(), None, "a bet before picks opened isn't on it");
    }
}
