//! The SQLite store: calls (picks made live, with the fighters as seen before the bell), finished duels with their
//! fight tapes, every species' types, base stats and listed moves, and the developer's own bets.

use crate::model::{Fighter, Move, PalRank};
use crate::site::{Duel, Hit, Pick, Recent, Species};
use crate::stake::{Odds, StakeSettings};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub use crate::error::Result;
/// rusqlite's own result, for row closures and collecting rows.
type Rq<T> = rusqlite::Result<T>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS duels (
    id INTEGER PRIMARY KEY,            -- palduels.com duel number
    fought_at TEXT,                    -- ISO time from the duel page
    home_owner TEXT, away_owner TEXT,
    home_pal TEXT, away_pal TEXT,
    winner TEXT CHECK (winner IN ('home', 'away')),
    ko TEXT,                           -- K.O. time, e.g. 0:27
    winner_hp_left INTEGER,            -- % of HP the winner had left
    home_casts INTEGER, away_casts INTEGER
);
CREATE TABLE IF NOT EXISTS hits (      -- the fight tape, one row per hit
    duel_id INTEGER NOT NULL REFERENCES duels (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    side TEXT NOT NULL CHECK (side IN ('home', 'away')),
    t INTEGER,                         -- seconds into the fight
    move TEXT,                         -- '' for unnamed hits (likely damage over time)
    pct INTEGER,                       -- % of the target's HP
    PRIMARY KEY (duel_id, seq)
);
CREATE TABLE IF NOT EXISTS species (   -- each species' page: types, the ladder's power rating, base stats
    pal TEXT PRIMARY KEY,
    slug TEXT,
    types TEXT,                        -- JSON list
    power INTEGER,
    base_hp INTEGER, base_atk INTEGER, base_def INTEGER
);
CREATE TABLE IF NOT EXISTS species_moves ( -- each species' moves as the site lists them
    pal TEXT NOT NULL,
    name TEXT NOT NULL,
    element TEXT,
    power INTEGER,
    unlock_lv INTEGER,
    PRIMARY KEY (pal, name)
);
CREATE TABLE IF NOT EXISTS predictions (   -- Augur's calls
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    seen_at INTEGER,                   -- site clock (ms) when the pick was made
    home_owner TEXT, away_owner TEXT,
    home_pal TEXT, away_pal TEXT,
    pick TEXT CHECK (pick IN ('home', 'away')),
    prob REAL,                         -- chance given to the pick
    p_stats REAL, p_species REAL, p_h2h REAL,  -- each factor's home win chance
    estimated INTEGER DEFAULT 0,       -- 1 if some stats were hidden until the bell
    home_species_w INTEGER, home_species_l INTEGER,
    away_species_w INTEGER, away_species_l INTEGER,
    pal_h2h_home INTEGER, pal_h2h_away INTEGER,
    model TEXT,                        -- JSON of the model settings used
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'settled', 'skipped')),
    duel_id INTEGER REFERENCES duels (id),
    stake INTEGER,                     -- credits Augur suggested betting on the pick (0: sit it out)
    stake_cmd TEXT                     -- the chat command it suggested, e.g. !h all
);
CREATE TABLE IF NOT EXISTS fighters (  -- each side of a call as seen before the bell
    prediction_id INTEGER NOT NULL REFERENCES predictions (id) ON DELETE CASCADE,
    side TEXT NOT NULL CHECK (side IN ('home', 'away')),
    pal TEXT,
    types TEXT,                        -- JSON list
    hp INTEGER, atk INTEGER, def INTEGER,
    hp_iv INTEGER, atk_iv INTEGER, def_iv INTEGER,
    passives TEXT,                     -- JSON list
    hidden_boost REAL DEFAULT 1,
    speed REAL DEFAULT 1,
    PRIMARY KEY (prediction_id, side)
);
CREATE TABLE IF NOT EXISTS bets (     -- the developer's own bets, from their picks list on palduels.com (signed in)
    seq INTEGER PRIMARY KEY,           -- place in their picks history, 1 = their first bet (stable as bets are added)
    duel_id INTEGER,                   -- recent rows link their duel; older ones don't
    home_owner TEXT, away_owner TEXT,
    home_pal TEXT, away_pal TEXT,
    backed TEXT CHECK (backed IN ('home', 'away')),
    winner TEXT,
    stake INTEGER,                     -- credits bet
    result INTEGER,                    -- credits won (+) or lost (-); NULL while the fight is on
    seen_at INTEGER                    -- when Augur first read it (ms)
);
CREATE TABLE IF NOT EXISTS meta (      -- small key/value state: backfill progress and the like
    key TEXT PRIMARY KEY,
    value TEXT
);
CREATE INDEX IF NOT EXISTS predictions_status ON predictions (status);
CREATE INDEX IF NOT EXISTS duels_home_pal ON duels (home_pal);
CREATE INDEX IF NOT EXISTS duels_away_pal ON duels (away_pal);
CREATE INDEX IF NOT EXISTS bets_duel ON bets (duel_id);
"#;

/// Columns added since the first release, for stores made before them.
const ADDED: &[(&str, &str, &str)] = &[
    ("predictions", "stake", "INTEGER"),
    ("predictions", "stake_cmd", "TEXT"),
    // picks closed: the call is what was showing then; a later re-call (stats shown at the bell) is kept apart
    ("predictions", "closed", "INTEGER DEFAULT 0"),
    ("predictions", "late_pick", "TEXT"),
    ("predictions", "late_prob", "REAL"),
    // first called after picks closed (Augur started mid-fight): logged and learned from, but not in the tally
    ("predictions", "late_only", "INTEGER DEFAULT 0"),
    // where each side's stats came from when called: "home: from their box; away: shown"
    ("predictions", "stats_from", "TEXT"),
    // the Augur version that made the call, to compare results across algorithm changes
    ("predictions", "app_version", "TEXT"),
    // its pre-fight call was overwritten after the fight (before 0.1.5): counted right or wrong, but its stake
    // isn't one you were shown, so it's left out of the money comparison
    ("predictions", "damaged", "INTEGER DEFAULT 0"),
    // when picks closed on it (site clock, ms), to learn how long picks stay open
    ("predictions", "closed_at", "INTEGER"),
    // the staking settings its stake came from (JSON), so a change of strategy shows in the results
    ("predictions", "staking", "TEXT"),
    // the site's pal rank for each side when called: "Tier C - ranked 154 of 357 species, power 55/100"
    ("fighters", "tier", "TEXT"),
    ("fighters", "pal_rank", "INTEGER"),
    ("fighters", "rank_of", "INTEGER"),
    ("fighters", "power", "INTEGER"),
    // the stream frame's height, to tell a read from a low-quality picture
    ("stream_reads", "height", "INTEGER"),
    // the time call after an auto bet
    ("auto_bets", "time_command", "TEXT"),
    ("auto_bets", "time_line", "INTEGER"),
    ("auto_bets", "time_status", "TEXT"),
    ("auto_bets", "time_note", "TEXT"),
    // how a settled time call went, what it made and whether the payout matched the rule (`autobet::score_time_calls`)
    ("auto_bets", "time_outcome", "TEXT"),
    ("auto_bets", "time_extra", "INTEGER"),
    ("auto_bets", "time_check", "TEXT"),
    // 1 once a time call's payout has had its line in Augur's log: scoring it again (a new rule) doesn't repeat it
    ("auto_bets", "time_logged", "INTEGER"),
];

/// The time-call scoring's version: a store scored by an older one is scored again.
const TIME_SCORING: &str = "3";

fn migrate(conn: &Connection) -> Result<()> {
    for (table, column, kind) in ADDED {
        let has: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?"), [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    stamp_default_staking(conn)?;
    // time calls scored by an older rule (before a pool share could come without the reply showing one, then before
    // the bot's own rates were used): scored again
    if meta_get(conn, "time_scoring")?.as_deref() != Some(TIME_SCORING) {
        conn.execute("UPDATE auto_bets SET time_outcome = NULL, time_extra = NULL, time_check = NULL", [])?;
        meta_set(conn, "time_scoring", TIME_SCORING)?;
    }
    let indexed: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'one_call'", [], |r| r.get(0))?;
    if indexed == 0 {
        // two copies of Augur importing the same calls file at once could each store a call: keep the first.
        // Calls from before seen_at was recorded (0) can be different fights between the same owners.
        let repeat = "SELECT p.id FROM predictions p WHERE p.seen_at > 0 AND p.id > (SELECT MIN(q.id) FROM predictions q
                      WHERE q.home_owner = p.home_owner AND q.away_owner = p.away_owner AND q.seen_at = p.seen_at)";
        let tx = conn.unchecked_transaction()?;
        // fighters by hand: a connection without foreign keys on (open_memory) doesn't cascade
        tx.execute(&format!("DELETE FROM fighters WHERE prediction_id IN ({repeat})"), [])?;
        tx.execute(&format!("DELETE FROM predictions WHERE id IN ({repeat})"), [])?;
        tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS one_call ON predictions (home_owner, away_owner, seen_at) WHERE seen_at > 0")?;
        tx.commit()?;
    }
    crate::revisions::migrate(conn)
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(15))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(crate::autobet::SCHEMA)?;
    conn.execute_batch(crate::revisions::SCHEMA)?;
    conn.execute_batch(crate::stream::SCHEMA)?;
    conn.execute_batch(crate::pool::SCHEMA)?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn open_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(crate::autobet::SCHEMA)?;
    conn.execute_batch(crate::revisions::SCHEMA)?;
    conn.execute_batch(crate::stream::SCHEMA)?;
    conn.execute_batch(crate::pool::SCHEMA)?;
    migrate(&conn)?;
    Ok(conn)
}

// --- meta ---

pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0)).optional()?)
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", [key, value])?;
    Ok(())
}

// --- species ---

pub fn save_moves(conn: &Connection, pal: &str, moves: &[Move]) -> Result<()> {
    let mut st = conn.prepare_cached(
        "INSERT INTO species_moves (pal, name, element, power, unlock_lv) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (pal, name) DO UPDATE SET element = excluded.element, power = excluded.power, unlock_lv = excluded.unlock_lv",
    )?;
    for m in moves {
        st.execute(params![pal, m.name, m.el, m.power as i64, m.lv])?;
    }
    Ok(())
}

pub fn moves_of(conn: &Connection, pal: &str) -> Result<Vec<Move>> {
    let mut st = conn.prepare_cached("SELECT name, element, power, unlock_lv FROM species_moves WHERE pal = ? ORDER BY unlock_lv, name")?;
    let rows = st.query_map([pal], |r| {
        Ok(Move {
            name: r.get(0)?,
            el: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| "neutral".into()),
            power: r.get::<_, i64>(2)? as f64,
            lv: r.get(3)?,
            hit: 1.0,
        })
    })?;
    Ok(rows.collect::<Rq<_>>()?)
}

/// How hard each move really hits in the stored fight tapes, against the average move: its mean % of the target's
/// HP per hit, pulled toward the average by 10 hits' worth so rare moves stay near 1. Only tapes of duels before
/// `before` when given (so a test on newer duels doesn't see their own tapes).
pub fn hit_sizes(conn: &Connection, before: Option<u64>) -> Result<std::collections::HashMap<String, f64>> {
    let mut st = conn.prepare("SELECT move, AVG(pct), COUNT(*) FROM hits WHERE move != '' AND duel_id < ? GROUP BY move")?;
    let rows: Vec<(String, f64, f64)> =
        st.query_map([before.map_or(i64::MAX, |b| b as i64)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Rq<_>>()?;
    let hits: f64 = rows.iter().map(|r| r.2).sum();
    if hits == 0.0 {
        return Ok(Default::default());
    }
    let mean = rows.iter().map(|r| r.1 * r.2).sum::<f64>() / hits;
    Ok(rows.into_iter().map(|(m, avg, n)| (m, ((avg * n + mean * 10.0) / (n + 10.0)) / mean)).collect())
}

/// Sets each move's real hit size from `hit_sizes`.
pub fn with_hit_sizes(moves: &mut [Move], sizes: &std::collections::HashMap<String, f64>) {
    for m in moves {
        m.hit = (sizes.get(&m.name).copied().unwrap_or(1.0) * 1000.0).round() / 1000.0;
    }
}

pub fn save_species(conn: &Connection, sp: &Species) -> Result<()> {
    conn.execute(
        "INSERT INTO species (pal, slug, types, power, base_hp, base_atk, base_def) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (pal) DO UPDATE SET slug = excluded.slug, types = excluded.types, power = excluded.power,
         base_hp = excluded.base_hp, base_atk = excluded.base_atk, base_def = excluded.base_def",
        params![sp.pal, sp.slug, serde_json::to_string(&sp.types).unwrap(), sp.power, sp.base_hp, sp.base_atk, sp.base_def],
    )?;
    save_moves(conn, &sp.pal, &sp.moves)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SpeciesRow {
    pub pal: String,
    pub slug: String,
    pub types: Vec<String>,
    pub power: Option<u32>,
    pub base_hp: Option<u32>,
    pub base_atk: Option<u32>,
    pub base_def: Option<u32>,
}

pub fn species_row(conn: &Connection, pal: &str) -> Result<Option<SpeciesRow>> {
    Ok(conn
        .query_row("SELECT pal, slug, types, power, base_hp, base_atk, base_def FROM species WHERE pal = ?", [pal], |r| {
            Ok(SpeciesRow {
                pal: r.get(0)?,
                slug: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                types: serde_json::from_str(&r.get::<_, Option<String>>(2)?.unwrap_or_default()).unwrap_or_default(),
                power: r.get(3)?,
                base_hp: r.get(4)?,
                base_atk: r.get(5)?,
                base_def: r.get(6)?,
            })
        })
        .optional()?)
}

pub fn species_count(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row("SELECT COUNT(*) FROM species", [], |r| r.get(0))?)
}

// --- duels and tapes ---

pub fn save_duel(conn: &Connection, id: u64, d: &Duel) -> Result<()> {
    conn.execute(
        "INSERT INTO duels (id, fought_at, home_owner, away_owner, home_pal, away_pal, winner, ko, winner_hp_left, home_casts, away_casts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) ON CONFLICT (id) DO UPDATE SET
         fought_at = excluded.fought_at, home_owner = excluded.home_owner, away_owner = excluded.away_owner,
         home_pal = excluded.home_pal, away_pal = excluded.away_pal, winner = excluded.winner, ko = excluded.ko,
         winner_hp_left = excluded.winner_hp_left, home_casts = excluded.home_casts, away_casts = excluded.away_casts",
        params![
            id as i64,
            d.fought_at,
            d.home_owner,
            d.away_owner,
            d.home_pal,
            d.away_pal,
            d.winner,
            d.ko,
            d.winner_hp_left,
            d.home_casts,
            d.away_casts
        ],
    )?;
    conn.execute("DELETE FROM hits WHERE duel_id = ?", [id as i64])?;
    let mut st = conn.prepare_cached("INSERT INTO hits (duel_id, seq, side, t, move, pct) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
    for (i, h) in d.hits.iter().enumerate() {
        st.execute(params![id as i64, i as i64, h.side, h.t, h.mv, h.pct as i64])?;
    }
    Ok(())
}

pub fn get_duel(conn: &Connection, id: u64) -> Result<Option<Duel>> {
    let d = conn
        .query_row(
            "SELECT fought_at, home_owner, away_owner, home_pal, away_pal, winner, ko, winner_hp_left, home_casts, away_casts FROM duels WHERE id = ?",
            [id as i64],
            |r| {
                Ok(Duel {
                    fought_at: r.get(0)?,
                    home_owner: r.get(1)?,
                    away_owner: r.get(2)?,
                    home_pal: r.get(3)?,
                    away_pal: r.get(4)?,
                    winner: r.get(5)?,
                    ko: r.get(6)?,
                    winner_hp_left: r.get(7)?,
                    home_casts: r.get::<_, Option<u32>>(8)?.unwrap_or(0),
                    away_casts: r.get::<_, Option<u32>>(9)?.unwrap_or(0),
                    ..Default::default()
                })
            },
        )
        .optional()?;
    let Some(mut d) = d else { return Ok(None) };
    let mut st = conn.prepare_cached("SELECT side, t, move, pct FROM hits WHERE duel_id = ? ORDER BY seq")?;
    d.hits = st
        .query_map([id as i64], |r| {
            Ok(Hit {
                side: r.get(0)?,
                t: r.get::<_, Option<u32>>(1)?.unwrap_or(0),
                mv: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                pct: r.get::<_, i64>(3)? as f64,
            })
        })?
        .collect::<Rq<_>>()?;
    Ok(Some(d))
}

/// Whether a duel is stored (an import may have filled it in since a backfill made its list).
/// Duels read wrong, to read again, newest first: stored with a date but no time (a site banner's date was taken for
/// the fight's, Frost Fest, Nov 2026), or a perfect K.O. with no K.O. time (the page's "PERFECT 0:06" wasn't read,
/// Dec 2026).
pub fn misread_duels(conn: &Connection) -> Result<Vec<u64>> {
    let mut st = conn.prepare(
        "SELECT id FROM duels WHERE (fought_at IS NOT NULL AND fought_at NOT LIKE '%T%') OR (ko IS NULL AND winner_hp_left = 100
         AND EXISTS (SELECT 1 FROM hits WHERE hits.duel_id = duels.id)) ORDER BY id DESC",
    )?;
    let ids = st.query_map([], |r| r.get::<_, i64>(0))?;
    Ok(ids.map(|r| r.map(|i| i as u64)).collect::<Rq<_>>()?)
}

pub fn has_duel(conn: &Connection, id: u64) -> Result<bool> {
    Ok(conn.query_row("SELECT COUNT(*) FROM duels WHERE id = ?", [id as i64], |r| r.get::<_, i64>(0))? > 0)
}

pub fn has_species(conn: &Connection, slug: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT COUNT(*) FROM species WHERE slug = ?", [slug], |r| r.get::<_, i64>(0))? > 0)
}

/// Nothing in the store yet: no calls and no duels (a fresh install).
pub fn is_empty(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row("SELECT (SELECT COUNT(*) FROM duels) + (SELECT COUNT(*) FROM predictions)", [], |r| r.get::<_, i64>(0))? == 0)
}

pub fn duel_ids(conn: &Connection) -> Result<std::collections::HashSet<u64>> {
    let mut st = conn.prepare("SELECT id FROM duels")?;
    let ids = st.query_map([], |r| r.get::<_, i64>(0))?;
    Ok(ids.map(|r| r.map(|i| i as u64)).collect::<Rq<_>>()?)
}

// --- calls ---

/// A side of a call: the model's view plus the talent rolls the site showed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallFighter {
    #[serde(flatten)]
    pub fighter: Fighter,
    #[serde(default)]
    pub ivs: std::collections::HashMap<String, Option<f64>>,
}

/// A call as made, before the result is known.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewCall {
    pub seen_at: u64,
    pub home_owner: String,
    pub away_owner: String,
    pub home_pal: String,
    pub away_pal: String,
    pub pick: String,
    pub prob: f64,
    pub p_stats: f64,
    pub p_species: f64,
    pub p_h2h: f64,
    pub estimated: bool,
    pub species_rec: [[f64; 2]; 2],
    pub pal_h2h: [f64; 2],
    pub model: crate::model::Settings,
    pub home: CallFighter,
    pub away: CallFighter,
    /// picks were open when it was made (old calls files don't say: they were)
    #[serde(default = "yes")]
    pub picks_open: bool,
    /// where each side's stats came from ("home: from their box; away: shown")
    #[serde(default)]
    pub stats_from: String,
    /// the Augur version that made it
    #[serde(default)]
    pub version: String,
}

fn yes() -> bool {
    true
}

/// The columns `call_values` fills, in its order.
const CALL_COLS: &str = "seen_at, home_owner, away_owner, home_pal, away_pal, pick, prob, p_stats, p_species, p_h2h, estimated, \
                         home_species_w, home_species_l, away_species_w, away_species_l, pal_h2h_home, pal_h2h_away, model";

fn call_values(c: &NewCall) -> Vec<rusqlite::types::Value> {
    let n = |v: f64| rusqlite::types::Value::Integer(v as i64);
    vec![
        (c.seen_at as i64).into(),
        c.home_owner.clone().into(),
        c.away_owner.clone().into(),
        c.home_pal.clone().into(),
        c.away_pal.clone().into(),
        c.pick.clone().into(),
        c.prob.into(),
        c.p_stats.into(),
        c.p_species.into(),
        c.p_h2h.into(),
        (c.estimated as i64).into(),
        n(c.species_rec[0][0]),
        n(c.species_rec[0][1]),
        n(c.species_rec[1][0]),
        n(c.species_rec[1][1]),
        n(c.pal_h2h[0]),
        n(c.pal_h2h[1]),
        serde_json::to_string(&c.model).unwrap().into(),
    ]
}

/// Record a call. Re-running the same open fight while picks are open updates it in place, until auto bet bets on it
/// (its later versions go only to its history, `revisions`). Once picks have closed the call stands as it was: a re-call (stats shown at the bell) only updates the fighters, so the model learns from
/// the real stats, and is kept as the "after the bell" pick. A fight first seen after picks closed is logged as late.
pub fn add_call(conn: &Connection, c: &NewCall) -> Result<i64> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM predictions WHERE status = 'open' AND home_owner = ?1 AND away_owner = ?2 AND home_pal = ?3 AND away_pal = ?4",
            params![c.home_owner, c.away_owner, c.home_pal, c.away_pal],
            |r| r.get(0),
        )
        .optional()?;
    let closed: bool = match existing {
        Some(id) => conn.query_row("SELECT COALESCE(closed, 0) FROM predictions WHERE id = ?", [id], |r| r.get::<_, i64>(0))? == 1,
        None => false,
    };
    if let (Some(id), true) = (existing, closed || !c.picks_open) {
        conn.execute("UPDATE predictions SET closed = 1, late_pick = ?1, late_prob = ?2 WHERE id = ?3", params![c.pick, c.prob, id])?;
        conn.execute("DELETE FROM fighters WHERE prediction_id = ?", [id])?;
        save_fighters(conn, id, c)?;
        return Ok(id);
    }
    if let Some(id) = existing {
        // auto bet has bet on it: the call stands as it was bet (later versions go to its history)
        if crate::revisions::bet_went_out(conn, id)? {
            return Ok(id);
        }
        let sets = CALL_COLS.split(", ").skip(1).enumerate().map(|(i, c)| format!("{c} = ?{}", i + 2)).collect::<Vec<_>>().join(", ");
        let mut vals = call_values(c);
        vals.push(id.into());
        conn.execute(&format!("UPDATE predictions SET {sets} WHERE id = ?19"), rusqlite::params_from_iter(vals))?;
        conn.execute("DELETE FROM fighters WHERE prediction_id = ?", [id])?;
        conn.execute("UPDATE predictions SET stats_from = ?1, app_version = ?2 WHERE id = ?3", params![c.stats_from, c.version, id])?;
        save_fighters(conn, id, c)?;
        return Ok(id);
    }
    // the same fight seen at the same moment is already here (synced in from another computer that read the same
    // site clock): it's the same call
    if c.seen_at > 0 {
        if let Some(id) = call_at(conn, &c.home_owner, &c.away_owner, c.seen_at as i64)? {
            return Ok(id);
        }
    }
    insert_call(conn, c)
}

/// Stores a call as a new row, with none of `add_call`'s matching against the fight that's up: a call synced in
/// from another computer is its own call, even when one for the same fight is open here.
pub fn insert_call(conn: &Connection, c: &NewCall) -> Result<i64> {
    let places = (1..=18).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    conn.execute(&format!("INSERT INTO predictions ({CALL_COLS}) VALUES ({places})"), rusqlite::params_from_iter(call_values(c)))?;
    let id = conn.last_insert_rowid();
    if !c.picks_open {
        conn.execute("UPDATE predictions SET closed = 1, late_only = 1 WHERE id = ?", [id])?;
    }
    conn.execute("UPDATE predictions SET stats_from = ?1, app_version = ?2 WHERE id = ?3", params![c.stats_from, c.version, id])?;
    save_fighters(conn, id, c)?;
    Ok(id)
}

/// The call for this fight seen at this moment, if it's here. What makes two calls the same call.
pub fn call_at(conn: &Connection, home_owner: &str, away_owner: &str, seen_at: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MIN(id) FROM predictions WHERE home_owner = ?1 AND away_owner = ?2 AND seen_at = ?3",
        params![home_owner, away_owner, seen_at],
        |r| r.get(0),
    )?)
}

/// Settles one call from a result recorded elsewhere (another computer's calls file), storing the duel's winner
/// when it isn't here yet. Unlike `settle`, it never touches another call with the same owners, such as a rematch
/// that's up now.
pub fn settle_call(conn: &Connection, id: i64, duel: u64, home_owner: &str, away_owner: &str, winner: &str) -> Result<()> {
    if get_duel(conn, duel)?.is_none_or(|d| d.winner.is_none()) {
        let d = Duel {
            winner: Some(winner.into()),
            home_owner: Some(home_owner.into()),
            away_owner: Some(away_owner.into()),
            ..Default::default()
        };
        save_duel(conn, duel, &d)?;
    }
    conn.execute("UPDATE predictions SET status = 'settled', duel_id = ?1 WHERE id = ?2", params![duel as i64, id])?;
    Ok(())
}

/// Picks have closed on the fight up: its open call stands as it is now. `at`: the site's clock, when it's known.
pub fn close_call(conn: &Connection, home_owner: &str, away_owner: &str, at: Option<u64>) -> Result<()> {
    conn.execute(
        "UPDATE predictions SET closed = 1, closed_at = ?3 WHERE status = 'open' AND COALESCE(closed, 0) = 0 AND home_owner = ?1 AND away_owner = ?2",
        params![home_owner, away_owner, at.map(|t| t as i64)],
    )?;
    Ok(())
}

/// The call (not a late-only one) still waiting on the fight between these two: its id, pick and chance. The one that
/// counts when there's more than one, as `FIRST_CALL` orders them.
pub fn waiting_call(conn: &Connection, home_owner: &str, away_owner: &str) -> Result<Option<(i64, String, f64)>> {
    Ok(conn
        .query_row(
            "SELECT id, pick, prob FROM predictions WHERE status = 'open' AND COALESCE(late_only, 0) = 0 AND home_owner = ?1 COLLATE NOCASE
             AND away_owner = ?2 COLLATE NOCASE ORDER BY COALESCE(seen_at, 0), pick, prob, id LIMIT 1",
            params![home_owner, away_owner],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

/// The call is still waiting on its fight (not settled or skipped).
pub fn call_open(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.query_row("SELECT status = 'open' FROM predictions WHERE id = ?", [id], |r| r.get(0)).optional()?.unwrap_or(false))
}

/// How long picks usually stay open, from the calls Augur saw open and close (seconds): the median, and over how
/// many. A call first seen part-way through its window counts short, so this leans low, which is the safe side.
pub fn picks_window(conn: &Connection) -> Result<Option<(u64, usize)>> {
    let mut secs: Vec<u64> = conn
        .prepare(
            "SELECT (closed_at - seen_at) / 1000 FROM predictions WHERE closed_at IS NOT NULL AND seen_at > 0
             AND closed_at > seen_at AND COALESCE(late_only, 0) = 0",
        )?
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<Rq<Vec<_>>>()?
        .into_iter()
        .filter(|&s| s > 0 && s < 1800)
        .map(|s| s as u64)
        .collect();
    secs.sort_unstable();
    Ok((!secs.is_empty()).then(|| (secs[secs.len() / 2], secs.len())))
}

fn save_fighters(conn: &Connection, id: i64, c: &NewCall) -> Result<()> {
    for (side, f) in [("home", &c.home), ("away", &c.away)] {
        let iv = |k: &str| f.ivs.get(k).copied().flatten().map(|v| v as i64);
        let rank = f.fighter.pal_rank.as_ref();
        conn.execute(
            "INSERT INTO fighters (prediction_id, side, pal, types, hp, atk, def, hp_iv, atk_iv, def_iv, passives, hidden_boost, speed,
                                   tier, pal_rank, rank_of, power)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                id,
                side,
                f.fighter.pal,
                serde_json::to_string(&f.fighter.types).unwrap(),
                f.fighter.hp as i64,
                f.fighter.atk as i64,
                f.fighter.def as i64,
                iv("HP"),
                iv("ATK"),
                iv("DEF"),
                serde_json::to_string(&f.fighter.passives).unwrap(),
                f.fighter.hidden_boost,
                f.fighter.speed,
                rank.map(|r| r.tier.as_str()),
                rank.map(|r| r.rank),
                rank.map(|r| r.of),
                rank.map(|r| r.power),
            ],
        )?;
        save_moves(conn, &f.fighter.pal, &f.fighter.skills)?;
    }
    Ok(())
}

/// Fills a stored call's fighter blanks (its pal rank, its IVs) from the same fighter read elsewhere; what's set stays.
/// The call is found by its fight: (home owner, away owner, seen_at). True if anything was filled.
pub fn fill_fighter_blanks(conn: &Connection, call: (&str, &str, i64), side: &str, f: &CallFighter) -> Result<bool> {
    let iv = |k: &str| f.ivs.get(k).copied().flatten().map(|v| v as i64);
    let rank = f.fighter.pal_rank.as_ref();
    let n = conn.execute(
        "UPDATE fighters SET tier = COALESCE(tier, ?5), pal_rank = COALESCE(pal_rank, ?6), rank_of = COALESCE(rank_of, ?7),
                             power = COALESCE(power, ?8), hp_iv = COALESCE(hp_iv, ?9), atk_iv = COALESCE(atk_iv, ?10),
                             def_iv = COALESCE(def_iv, ?11)
         WHERE side = ?4 AND prediction_id IN (SELECT id FROM predictions WHERE home_owner = ?1 AND away_owner = ?2 AND seen_at = ?3)
           AND ((tier IS NULL AND ?5 IS NOT NULL) OR (pal_rank IS NULL AND ?6 IS NOT NULL) OR (rank_of IS NULL AND ?7 IS NOT NULL)
             OR (power IS NULL AND ?8 IS NOT NULL) OR (hp_iv IS NULL AND ?9 IS NOT NULL) OR (atk_iv IS NULL AND ?10 IS NOT NULL)
             OR (def_iv IS NULL AND ?11 IS NOT NULL))",
        params![
            call.0,
            call.1,
            call.2,
            side,
            rank.map(|r| r.tier.as_str()),
            rank.map(|r| r.rank),
            rank.map(|r| r.of),
            rank.map(|r| r.power),
            iv("HP"),
            iv("ATK"),
            iv("DEF"),
        ],
    )?;
    Ok(n > 0)
}

/// Match open calls to finished duels in the state's recent list and store their tapes. A call is only "skipped"
/// once two other fights have finished after it was made, because the next duel is queued (and predicted) before
/// the current one is recorded.
pub fn settle(conn: &Connection, recent: &[Recent], fetch_duel: impl Fn(u64) -> Option<Duel>) -> Result<Vec<i64>> {
    let open: Vec<(i64, String, String, i64)> = conn
        .prepare("SELECT id, home_owner, away_owner, COALESCE(seen_at, 0) FROM predictions WHERE status = 'open'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Rq<_>>()?;
    let mut settled = vec![];
    for (id, home, away, seen) in open {
        let hit = recent.iter().find(|r| r.home == home && r.away == away && r.at as i64 >= seen - 3_600_000);
        if let Some(r) = hit {
            if get_duel(conn, r.id)?.is_none_or(|d| d.winner.is_none()) {
                let d = fetch_duel(r.id).unwrap_or_else(|| Duel {
                    winner: Some(r.win.clone()),
                    home_owner: Some(r.home.clone()),
                    away_owner: Some(r.away.clone()),
                    ..Default::default()
                });
                save_duel(conn, r.id, &d)?;
            }
            conn.execute("UPDATE predictions SET status = 'settled', duel_id = ?1 WHERE id = ?2", params![r.id as i64, id])?;
            settled.push(id);
        } else if recent.iter().filter(|r| r.at as i64 > seen).count() >= 2 {
            conn.execute("UPDATE predictions SET status = 'skipped' WHERE id = ?", [id])?;
        }
    }
    Ok(settled)
}

/// A finished call with its result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallRecord {
    pub id: i64,
    pub seen_at: i64,
    pub home_owner: String,
    pub away_owner: String,
    pub home_pal: String,
    pub away_pal: String,
    pub pick: String,
    pub prob: f64,
    pub p_stats: Option<f64>,
    pub p_species: Option<f64>,
    pub p_h2h: Option<f64>,
    pub species_rec: Option<[[f64; 2]; 2]>,
    pub pal_h2h: [f64; 2],
    pub duel_id: Option<u64>,
    pub winner: Option<String>,
    pub fought_at: Option<String>,
    pub ko: Option<String>,
    pub winner_hp_left: Option<u32>,
    /// what Augur suggested betting when it made the call (None for calls made before it suggested stakes)
    pub stake: Option<u64>,
    pub fighters: Option<(CallFighter, CallFighter)>,
    /// re-called after picks closed (stats shown at the bell): that pick and its chance
    #[serde(default)]
    pub late: Option<(String, f64)>,
    /// first called after picks closed: not a call you could bet on
    #[serde(default)]
    pub late_only: bool,
    /// the Augur version and model settings (JSON) that made it: an "era" of the algorithm
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub model: String,
    /// overwritten after the fight: left out of the money comparison
    #[serde(default)]
    pub damaged: bool,
    /// the staking settings its stake came from (None: not saved)
    pub staking: Option<StakeSettings>,
}

impl CallRecord {
    pub fn right(&self) -> bool {
        self.winner.as_deref() == Some(self.pick.as_str())
    }
}

fn fighters_of(conn: &Connection, id: i64, sizes: &std::collections::HashMap<String, f64>) -> Result<Option<(CallFighter, CallFighter)>> {
    let mut st = conn.prepare_cached(
        "SELECT side, pal, types, hp, atk, def, hp_iv, atk_iv, def_iv, passives, hidden_boost, speed, tier, pal_rank, rank_of, power
         FROM fighters WHERE prediction_id = ?",
    )?;
    let rows: Vec<(String, CallFighter)> = st
        .query_map([id], |r| {
            let pal: String = r.get(1)?;
            let mut ivs = std::collections::HashMap::new();
            for (k, i) in [("HP", 6), ("ATK", 7), ("DEF", 8)] {
                ivs.insert(k.to_string(), r.get::<_, Option<i64>>(i)?.map(|v| v as f64));
            }
            Ok((
                r.get(0)?,
                CallFighter {
                    fighter: Fighter {
                        pal: pal.clone(),
                        types: serde_json::from_str(&r.get::<_, Option<String>>(2)?.unwrap_or_default()).unwrap_or_default(),
                        hp: r.get::<_, i64>(3)? as f64,
                        atk: r.get::<_, i64>(4)? as f64,
                        def: r.get::<_, i64>(5)? as f64,
                        skills: vec![],
                        passives: serde_json::from_str(&r.get::<_, Option<String>>(9)?.unwrap_or_default()).unwrap_or_default(),
                        hidden_boost: r.get::<_, Option<f64>>(10)?.unwrap_or(1.0),
                        speed: r.get::<_, Option<f64>>(11)?.unwrap_or(1.0),
                        pal_rank: match (r.get::<_, Option<String>>(12)?, r.get(13)?, r.get(14)?, r.get(15)?) {
                            (Some(tier), Some(rank), Some(of), Some(power)) => Some(PalRank { tier, rank, of, power }),
                            _ => None,
                        },
                    },
                    ivs,
                },
            ))
        })?
        .collect::<Rq<_>>()?;
    let mut home = None;
    let mut away = None;
    for (side, mut f) in rows {
        f.fighter.skills = moves_of(conn, &f.fighter.pal)?;
        with_hit_sizes(&mut f.fighter.skills, sizes);
        if side == "home" {
            home = Some(f)
        } else {
            away = Some(f)
        }
    }
    Ok(home.zip(away))
}

/// Finished calls you could bet on (made while picks were open), oldest fight first: the tally, your bets and
/// History. By duel, not by row: a call synced in from another computer can arrive after newer ones made here.
pub fn settled(conn: &Connection) -> Result<Vec<CallRecord>> {
    Ok(settled_all(conn)?.into_iter().filter(|c| !c.late_only).collect())
}

/// Every finished call, including ones first made after picks closed: what the model learns from. One per duel:
/// two computers left open both call the fight that's up, and each keeps both calls once they've synced.
pub fn settled_all(conn: &Connection) -> Result<Vec<CallRecord>> {
    settled_where(conn, "AND p.nth = 1", [])
}

/// One finished call, by its id (late-only calls too, and a duel's other calls), for its breakdown.
pub fn settled_call(conn: &Connection, id: i64) -> Result<Option<CallRecord>> {
    Ok(settled_where(conn, "AND p.id = ?1", [id])?.pop())
}

/// Which of a duel's calls counts when there's more than one (`nth` = 1). Only what every computer has the same
/// goes in the order, so they all pick the same call: one made while picks were open, then the first made. Calls
/// that agree on all of it count the same whichever is kept.
const FIRST_CALL: &str = "ROW_NUMBER() OVER (PARTITION BY duel_id ORDER BY COALESCE(late_only, 0), COALESCE(seen_at, 0), pick, prob, id)";

fn settled_where(conn: &Connection, and: &str, args: impl rusqlite::Params) -> Result<Vec<CallRecord>> {
    let mut st = conn.prepare(&format!(
        "WITH p AS (SELECT *, {FIRST_CALL} AS nth FROM predictions WHERE status = 'settled')
         SELECT p.id, COALESCE(p.seen_at, 0), p.home_owner, p.away_owner, p.home_pal, p.away_pal, p.pick, p.prob, p.p_stats, p.p_species,
                p.p_h2h, p.home_species_w, p.home_species_l, p.away_species_w, p.away_species_l, p.pal_h2h_home, p.pal_h2h_away,
                p.duel_id, d.winner, d.fought_at, d.ko, d.winner_hp_left, p.stake, p.late_pick, p.late_prob, COALESCE(p.late_only, 0),
                COALESCE(p.app_version, ''), COALESCE(p.model, ''), COALESCE(p.damaged, 0), p.staking
         FROM p LEFT JOIN duels d ON d.id = p.duel_id WHERE d.winner IS NOT NULL {and} ORDER BY p.duel_id, p.id"
    ))?;
    let calls: Vec<CallRecord> = st
        .query_map(args, |r| {
            let rec: [Option<i64>; 4] = [r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?];
            Ok(CallRecord {
                id: r.get(0)?,
                seen_at: r.get(1)?,
                home_owner: r.get(2)?,
                away_owner: r.get(3)?,
                home_pal: r.get(4)?,
                away_pal: r.get(5)?,
                pick: r.get(6)?,
                prob: r.get(7)?,
                p_stats: r.get(8)?,
                p_species: r.get(9)?,
                p_h2h: r.get(10)?,
                species_rec: match rec {
                    [Some(a), Some(b), Some(c), Some(d)] => Some([[a as f64, b as f64], [c as f64, d as f64]]),
                    _ => None,
                },
                pal_h2h: [r.get::<_, Option<i64>>(15)?.unwrap_or(0) as f64, r.get::<_, Option<i64>>(16)?.unwrap_or(0) as f64],
                duel_id: r.get::<_, Option<i64>>(17)?.map(|v| v as u64),
                winner: r.get(18)?,
                fought_at: r.get(19)?,
                ko: r.get(20)?,
                winner_hp_left: r.get(21)?,
                stake: r.get::<_, Option<i64>>(22)?.map(|v| v.max(0) as u64),
                fighters: None,
                late: r.get::<_, Option<String>>(23)?.zip(r.get::<_, Option<f64>>(24)?),
                late_only: r.get::<_, i64>(25)? == 1,
                version: r.get(26)?,
                model: r.get(27)?,
                damaged: r.get::<_, i64>(28)? == 1,
                staking: r.get::<_, Option<String>>(29)?.and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?
        .collect::<Rq<_>>()?;
    let sizes = hit_sizes(conn, None)?;
    calls
        .into_iter()
        .map(|mut c| {
            c.fighters = fighters_of(conn, c.id, &sizes)?;
            Ok(c)
        })
        .collect()
}

/// Saves the stake Augur suggested with a call, and the staking settings it came from (None: not known, from a
/// computer that didn't save them).
pub fn set_call_stake(conn: &Connection, id: i64, amount: u64, command: &str, staking: Option<&StakeSettings>) -> Result<()> {
    let staking = staking.and_then(|s| serde_json::to_string(s).ok());
    // once picks have closed, or auto bet has bet on it, the stake stands too
    if crate::revisions::bet_went_out(conn, id)? {
        return Ok(());
    }
    conn.execute(
        "UPDATE predictions SET stake = ?1, stake_cmd = ?2, staking = ?3 WHERE id = ?4 AND COALESCE(closed, 0) = 0",
        params![amount as i64, command, staking, id],
    )?;
    Ok(())
}

/// Calls staked before their staking settings were saved get the default ones, once, where the default settings give
/// the stake they have: until then nobody had changed them. A stake they don't give (another strategy, on a computer
/// still running an older Augur) stays unknown rather than be put down to the wrong settings.
fn stamp_default_staking(conn: &Connection) -> Result<()> {
    const DONE: &str = "staking_stamped";
    if meta_get(conn, DONE)?.is_some() {
        return Ok(());
    }
    let s = StakeSettings::default();
    let json = serde_json::to_string(&s).unwrap_or_default();
    let rows: Vec<(i64, String, f64, i64)> = conn
        .prepare("SELECT id, pick, prob, stake FROM predictions WHERE stake IS NOT NULL AND staking IS NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Rq<_>>()?;
    for (id, pick, prob, stake) in rows {
        // the saved chance is rounded, so the stake it gives back can be a step out
        let given = crate::stake::suggest(&pick, prob, &s, &Odds::assumed()).amount as i64;
        if (given - stake).abs() <= s.round_to as i64 {
            conn.execute("UPDATE predictions SET staking = ?1 WHERE id = ?2", params![json, id])?;
        }
    }
    meta_set(conn, DONE, "1")
}

// --- the developer's bets ---

/// Stores picks from the picks list. Returns how many were new or changed (a result coming in).
pub fn save_picks(conn: &Connection, picks: &[Pick], now_ms: u64) -> Result<usize> {
    let mut changed = 0;
    for p in picks {
        let before: Option<(Option<i64>, Option<i64>)> =
            conn.query_row("SELECT result, duel_id FROM bets WHERE seq = ?", [p.seq as i64], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        // a row with no clip names no duel: that's no news, not a link to drop (`bets::link_unclipped` may have made one)
        if before.is_some_and(|(result, duel)| result == p.result && (p.duel_id.is_none() || duel.map(|d| d as u64) == p.duel_id)) {
            continue;
        }
        conn.execute(
            "INSERT INTO bets (seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, winner, stake, result, seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) ON CONFLICT (seq) DO UPDATE SET
             duel_id = COALESCE(excluded.duel_id, bets.duel_id), winner = excluded.winner, result = excluded.result",
            params![
                p.seq as i64,
                p.duel_id.map(|d| d as i64),
                p.home_owner,
                p.away_owner,
                p.home_pal,
                p.away_pal,
                p.backed,
                p.winner,
                p.stake as i64,
                p.result,
                now_ms as i64
            ],
        )?;
        changed += 1;
    }
    Ok(changed)
}

/// Every stored bet, newest first.
pub fn bets(conn: &Connection) -> Result<Vec<Pick>> {
    let mut st = conn.prepare(
        "SELECT seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, winner, stake, result FROM bets ORDER BY seq DESC",
    )?;
    let rows = st.query_map([], |r| {
        Ok(Pick {
            seq: r.get::<_, i64>(0)? as u64,
            duel_id: r.get::<_, Option<i64>>(1)?.map(|d| d as u64),
            home_owner: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            away_owner: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            home_pal: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            away_pal: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            backed: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            winner: r.get(7)?,
            stake: r.get::<_, Option<i64>>(8)?.unwrap_or(0).max(0) as u64,
            result: r.get(9)?,
            ago: String::new(),
            by_pick: false,
        })
    })?;
    Ok(rows.collect::<Rq<_>>()?)
}

/// The oldest stored bet's place in the history (1 once everything is in), None before any import.
pub fn oldest_bet(conn: &Connection) -> Result<Option<u64>> {
    Ok(conn.query_row("SELECT MIN(seq) FROM bets", [], |r| r.get::<_, Option<i64>>(0))?.map(|v| v as u64))
}

// --- backing up and merging whole stores ---

/// A complete, consistent copy of the store, safe while the app is writing to it.
pub fn backup_to(conn: &Connection, path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    conn.execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
    Ok(())
}

/// What merging another store added.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Merged {
    pub calls: usize,
    pub duels: usize,
    pub tapes: usize,
    pub species: usize,
    pub bets: usize,
    /// calls, duels and species already here that gained something they were missing (say, the pal ranks of calls
    /// made before Augur read them)
    #[serde(default)]
    pub filled: usize,
    /// auto bets from a backup
    #[serde(default)]
    pub auto_bets: usize,
    /// frames of the stream from a backup
    #[serde(default)]
    pub frames: usize,
}

/// Adds what another store (a backup from another computer) has and this one doesn't: calls with their fighters,
/// duels and tapes, species and moves, bets. Rows already here only gain what they're missing; nothing set is changed
/// or removed, so it's safe to run again.
pub fn merge_from(conn: &Connection, other: &Path) -> Result<Merged> {
    merge_from_as(conn, other, "backup", "")
}

/// `merge_from`, knowing whose store it is: its own auto bets come in as `theirs` (a computer's sync id, or "backup"
/// when it isn't known), and the ones it holds from `me` (this computer's sync id) are this computer's already.
pub fn merge_from_as(conn: &Connection, other: &Path, theirs: &str, me: &str) -> Result<Merged> {
    if !other.is_file() {
        return Err(crate::Error::Parse(format!("{}: not a file", other.display())));
    }
    // calls already here before the merge: only they count as filled in
    let before: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM predictions", [], |r| r.get(0))?;
    conn.execute("ATTACH DATABASE ?1 AS other", [other.to_string_lossy()])?;
    let out = merge_attached(conn);
    let _ = conn.execute_batch("DETACH DATABASE other");
    let mut m = out?;
    // what the calls know beyond themselves (their history, stream reads, auto bets...), read from the backup as a
    // store of its own, never written to
    let store = Connection::open_with_flags(other, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (gained, bets) = crate::calls::merge_backup(conn, &store, before, (theirs, me))?;
    m.filled += gained;
    m.auto_bets = bets;
    // what the other computer's self-tuning changed, so each computer's Model tab has the whole story
    crate::learn::merge_changes(conn, &crate::learn::changes(&store))?;
    Ok(m)
}

fn merge_attached(conn: &Connection) -> Result<Merged> {
    let has = |table: &str| -> Result<bool> {
        Ok(conn.query_row("SELECT COUNT(*) FROM other.sqlite_master WHERE type = 'table' AND name = ?", [table], |r| r.get::<_, i64>(0))?
            > 0)
    };
    if !has("predictions")? || !has("duels")? {
        return Err(crate::Error::Parse("that file: it isn't an Augur backup".into()));
    }
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map(|n| n as usize);
    let mut m = Merged::default();
    let tx = conn.unchecked_transaction()?;
    let before = (count("SELECT COUNT(*) FROM duels")?, count("SELECT COUNT(DISTINCT duel_id) FROM hits")?);
    let duel_cols = "id, fought_at, home_owner, away_owner, home_pal, away_pal, winner, ko, winner_hp_left, home_casts, away_casts";
    tx.execute(&format!("INSERT OR IGNORE INTO duels ({duel_cols}) SELECT {duel_cols} FROM other.duels"), [])?;
    // tapes for duels stored here without one
    tx.execute(
        "INSERT OR IGNORE INTO hits (duel_id, seq, side, t, move, pct) SELECT duel_id, seq, side, t, move, pct FROM other.hits
         WHERE duel_id NOT IN (SELECT DISTINCT duel_id FROM hits)",
        [],
    )?;
    (m.duels, m.tapes) = (count("SELECT COUNT(*) FROM duels")? - before.0, count("SELECT COUNT(DISTINCT duel_id) FROM hits")? - before.1);
    m.species = tx.execute(
        "INSERT OR IGNORE INTO species (pal, slug, types, power, base_hp, base_atk, base_def)
         SELECT pal, slug, types, power, base_hp, base_atk, base_def FROM other.species",
        [],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO species_moves (pal, name, element, power, unlock_lv) SELECT pal, name, element, power, unlock_lv FROM other.species_moves",
        [],
    )?;
    if has("stream_frames")? {
        m.frames = tx.execute("INSERT OR IGNORE INTO stream_frames (name, jpeg) SELECT name, jpeg FROM other.stream_frames", [])?;
    }
    if has("bets")? {
        m.bets = tx.execute(
            "INSERT OR IGNORE INTO bets (seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, winner, stake, result, seen_at)
             SELECT seq, duel_id, home_owner, away_owner, home_pal, away_pal, backed, winner, stake, result, seen_at FROM other.bets",
            [],
        )?;
    }
    // calls: the same fight seen at the same moment is the same call
    let stake_cols = conn
        .query_row("SELECT COUNT(*) FROM pragma_table_info('predictions', 'other') WHERE name = 'stake'", [], |r| r.get::<_, i64>(0))?
        > 0;
    let pcols = "seen_at, home_owner, away_owner, home_pal, away_pal, pick, prob, p_stats, p_species, p_h2h, estimated, home_species_w,                  home_species_l, away_species_w, away_species_l, pal_h2h_home, pal_h2h_away, model, status, duel_id";
    let extra = if stake_cols { ", stake, stake_cmd" } else { "" };
    // a backup from before Augur read pal ranks hasn't the columns
    let rank_cols =
        conn.query_row("SELECT COUNT(*) FROM pragma_table_info('fighters', 'other') WHERE name = 'power'", [], |r| r.get::<_, i64>(0))? > 0;
    let fx = if rank_cols { ", tier, pal_rank, rank_of, power" } else { "" };
    let new: Vec<i64> = tx
        .prepare(
            "SELECT o.id FROM other.predictions o WHERE NOT EXISTS (SELECT 1 FROM predictions p
             WHERE p.home_owner = o.home_owner AND p.away_owner = o.away_owner AND p.seen_at = o.seen_at) ORDER BY o.id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Rq<_>>()?;
    for old in new {
        // a backup can hold the same call twice (made before stores refused repeats): the first one counts
        if tx.execute(
            &format!("INSERT OR IGNORE INTO predictions ({pcols}{extra}) SELECT {pcols}{extra} FROM other.predictions WHERE id = ?"),
            [old],
        )? == 0
        {
            continue;
        }
        let id = tx.last_insert_rowid();
        tx.execute(
            &format!(
                "INSERT INTO fighters (prediction_id, side, pal, types, hp, atk, def, hp_iv, atk_iv, def_iv, passives, hidden_boost, speed{fx})
                 SELECT ?1, side, pal, types, hp, atk, def, hp_iv, atk_iv, def_iv, passives, hidden_boost, speed{fx} FROM other.fighters WHERE prediction_id = ?2"
            ),
            [id, old],
        )?;
        m.calls += 1;
    }
    m.filled = fill_blanks(&tx, "duels", "other.duels o", "o.id = duels.id", &["id"])?
        + fill_blanks(&tx, "species", "other.species o", "o.pal = species.pal", &["pal"])?
        + fill_blanks(
            &tx,
            "fighters",
            // the same call here: the same fight seen at the same moment
            "(SELECT p.id AS here, f.* FROM other.fighters f JOIN other.predictions op ON op.id = f.prediction_id
              JOIN main.predictions p ON p.home_owner = op.home_owner AND p.away_owner = op.away_owner AND p.seen_at = op.seen_at) o",
            "o.here = fighters.prediction_id AND o.side = fighters.side",
            &["prediction_id", "side"],
        )?;
    tx.commit()?;
    Ok(m)
}

/// Fills the blanks in `table`'s rows from the matching rows of `from` (aliased `o`), for every column both have
/// except the keys; values already set stay. Returns how many rows gained something (for fighters, how many calls).
fn fill_blanks(conn: &Connection, table: &str, from: &str, matching: &str, keys: &[&str]) -> Result<usize> {
    // only this store's own column names reach the SQL, so a crafted backup can't add its own
    let cols: Vec<String> = conn
        .prepare(&format!(
            "SELECT m.name FROM pragma_table_info('{table}') m JOIN pragma_table_info('{table}', 'other') o ON o.name = m.name"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<Rq<Vec<String>>>()?
        .into_iter()
        .filter(|c| !keys.contains(&c.as_str()))
        .collect();
    if cols.is_empty() {
        return Ok(0);
    }
    let set = cols.iter().map(|c| format!("{c} = COALESCE({table}.{c}, o.{c})")).collect::<Vec<_>>().join(", ");
    let gains = cols.iter().map(|c| format!("({table}.{c} IS NULL AND o.{c} IS NOT NULL)")).collect::<Vec<_>>().join(" OR ");
    let gained = if table == "fighters" { "COUNT(DISTINCT fighters.prediction_id)" } else { "COUNT(*)" };
    let n = conn.query_row(&format!("SELECT {gained} FROM {table} JOIN {from} ON {matching} WHERE {gains}"), [], |r| r.get::<_, i64>(0))?;
    conn.execute(&format!("UPDATE {table} SET {set} FROM {from} WHERE {matching} AND ({gains})"), [])?;
    Ok(n as usize)
}

/// The open call for this fight, if Augur has made one.
pub fn open_call(conn: &Connection, home_owner: &str, away_owner: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM predictions WHERE status = 'open' AND home_owner = ?1 AND away_owner = ?2 ORDER BY id DESC LIMIT 1",
            [home_owner, away_owner],
            |r| r.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Settings;

    fn fighter(pal: &str) -> CallFighter {
        CallFighter {
            fighter: Fighter {
                pal: pal.into(),
                types: vec!["fire".into()],
                hp: 5000.0,
                atk: 600.0,
                def: 700.0,
                skills: vec![],
                passives: vec![],
                hidden_boost: 1.0,
                speed: 1.0,
                pal_rank: None,
            },
            ivs: Default::default(),
        }
    }

    fn call(home: &str, away: &str) -> NewCall {
        NewCall {
            seen_at: 1_000,
            home_owner: home.into(),
            away_owner: away.into(),
            home_pal: "A".into(),
            away_pal: "B".into(),
            pick: "home".into(),
            prob: 0.7,
            p_stats: 0.7,
            p_species: 0.5,
            p_h2h: 0.5,
            estimated: false,
            species_rec: [[1.0, 1.0], [1.0, 1.0]],
            pal_h2h: [0.0, 0.0],
            model: Settings::default(),
            home: fighter("A"),
            away: fighter("B"),
            picks_open: true,
            stats_from: String::new(),
            version: String::new(),
        }
    }

    #[test]
    fn duels_dated_without_a_time_are_read_again() {
        let conn = open_memory().unwrap();
        let at = |t: Option<&str>| Duel { fought_at: t.map(String::from), home_pal: Some("A".into()), ..Default::default() };
        save_duel(&conn, 1, &at(Some("2026-11-21T20:50:06Z"))).unwrap();
        save_duel(&conn, 2, &at(Some("2026-12-01"))).unwrap();
        save_duel(&conn, 3, &at(Some("2026-12-01"))).unwrap();
        save_duel(&conn, 4, &at(None)).unwrap();
        assert_eq!(misread_duels(&conn).unwrap(), [3, 2], "newest first; a duel with no date at all is left alone");
    }

    #[test]
    fn perfect_kos_with_no_time_are_read_again() {
        let conn = open_memory().unwrap();
        let hit = Hit { side: "home".into(), t: 6, mv: "Hydro Laser".into(), pct: 100.0 };
        let perfect = |ko: Option<&str>, hits: Vec<Hit>| Duel {
            fought_at: Some("2026-12-04T21:00:43Z".into()),
            winner_hp_left: Some(100),
            ko: ko.map(String::from),
            hits,
            ..Default::default()
        };
        save_duel(&conn, 1, &perfect(None, vec![hit.clone()])).unwrap();
        save_duel(&conn, 2, &perfect(Some("0:06"), vec![hit.clone()])).unwrap();
        save_duel(&conn, 3, &perfect(None, vec![])).unwrap();
        save_duel(&conn, 4, &Duel { winner_hp_left: Some(40), hits: vec![hit], ..perfect(None, vec![]) }).unwrap();
        assert_eq!(misread_duels(&conn).unwrap(), [1], "only a perfect K.O. with a tape and no time; no tape, no K.O. time to find");
    }

    #[test]
    fn calls_settle_from_recent_results() {
        let conn = open_memory().unwrap();
        let id = add_call(&conn, &call("x", "y")).unwrap();
        assert_eq!(add_call(&conn, &call("x", "y")).unwrap(), id, "re-running the same open fight updates it");
        let recent = vec![Recent { id: 7, home: "x".into(), away: "y".into(), win: "home".into(), at: 2_000 }];
        settle(&conn, &recent, |_| None).unwrap();
        let done = settled(&conn).unwrap();
        assert_eq!(done.len(), 1);
        assert!(done[0].right());
        assert!(done[0].fighters.is_some());
    }

    #[test]
    fn calls_are_in_fight_order_whenever_they_arrive() {
        let conn = open_memory().unwrap();
        let settle_one = |home: &str, away: &str, duel: u64| {
            add_call(&conn, &call(home, away)).unwrap();
            let recent = vec![Recent { id: duel, home: home.into(), away: away.into(), win: "home".into(), at: 2_000 }];
            settle(&conn, &recent, |_| None).unwrap();
        };
        // the newer fight is called here first; the older one syncs in from another computer afterwards
        settle_one("x", "y", 9);
        settle_one("p", "q", 8);
        let duels: Vec<Option<u64>> = settled(&conn).unwrap().iter().map(|c| c.duel_id).collect();
        assert_eq!(duels, [Some(8), Some(9)]);
    }

    #[test]
    fn a_backup_merges_into_another_store_once() {
        let dir = std::env::temp_dir().join(format!("augur-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("backup.db");
        let mac = crate::seed::store();
        crate::seed::import_bets(&mac);
        mac.execute("UPDATE fighters SET tier = 'B', pal_rank = 98, rank_of = 357, power = 65", []).unwrap();
        backup_to(&mac, &file).unwrap();
        let pc = open_memory().unwrap();
        let m = merge_from(&pc, &file).unwrap();
        assert_eq!((m.calls, m.duels, m.tapes, m.species, m.bets), (19, 20, 1, 1, 13), "the 19 calls' duels and #4702 with its tape");
        assert_eq!(settled(&pc).unwrap().len(), 19, "the calls arrive settled, with their fighters");
        assert!(settled(&pc).unwrap().iter().all(|c| c.fighters.is_some()));
        assert!(settled(&pc).unwrap().iter().all(|c| c.fighters.as_ref().unwrap().0.fighter.pal_rank.is_some()), "with their pal ranks");
        let again = merge_from(&pc, &file).unwrap();
        assert_eq!((again.calls, again.duels, again.bets, again.filled), (0, 0, 0, 0), "merging twice adds nothing");
        assert!(merge_from(&pc, &dir.join("missing.db")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A backup from a computer that has since filled in what this one lacks (pal ranks on old calls, a duel's
    /// K.O. time, a species' power): the rows already here gain it, and nothing they had set changes.
    #[test]
    fn a_backup_fills_in_what_rows_already_here_are_missing() {
        let dir = std::env::temp_dir().join(format!("augur-fill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("backup.db");
        let mac = crate::seed::store();
        let pc = open_memory().unwrap();
        backup_to(&mac, &file).unwrap();
        merge_from(&pc, &file).unwrap();
        // the PC has the calls without ranks, one side's power of its own, a duel without its K.O. and a species
        // without its power
        pc.execute("UPDATE fighters SET power = 10 WHERE rowid = (SELECT MIN(rowid) FROM fighters)", []).unwrap();
        pc.execute("UPDATE duels SET ko = NULL WHERE id = 4702", []).unwrap();
        pc.execute("UPDATE species SET power = NULL", []).unwrap();
        mac.execute("UPDATE fighters SET tier = 'B', pal_rank = 98, rank_of = 357, power = 65", []).unwrap();
        backup_to(&mac, &file).unwrap();
        let m = merge_from(&pc, &file).unwrap();
        assert_eq!((m.calls, m.duels, m.filled), (0, 0, 19 + 1 + 1), "the 19 calls, duel 4702 and the species");
        let n = |sql: &str| pc.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(n("SELECT COUNT(*) FROM fighters WHERE pal_rank = 98"), 38, "every side of every call has its rank");
        assert_eq!(n("SELECT power FROM fighters WHERE rowid = (SELECT MIN(rowid) FROM fighters)"), 10, "what the PC had set stays");
        assert_eq!(n("SELECT COUNT(*) FROM duels WHERE id = 4702 AND ko IS NOT NULL"), 1);
        assert_eq!(n("SELECT COUNT(*) FROM species WHERE power IS NULL"), 0);
        assert_eq!(merge_from(&pc, &file).unwrap().filled, 0, "nothing left to fill");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_the_store_has() {
        let conn = open_memory().unwrap();
        assert!(is_empty(&conn).unwrap());
        let seeded = crate::seed::store();
        assert!(!is_empty(&seeded).unwrap());
        assert!(has_duel(&seeded, 4702).unwrap() && !has_duel(&seeded, 1).unwrap());
        assert!(has_species(&seeded, "bushi-noct").unwrap() && !has_species(&seeded, "lamball").unwrap());
    }

    #[test]
    fn unfought_calls_are_skipped_after_two_later_fights() {
        let conn = open_memory().unwrap();
        add_call(&conn, &call("x", "y")).unwrap();
        let later = |id, at| Recent { id, home: "p".into(), away: "q".into(), win: "home".into(), at };
        settle(&conn, &[later(1, 2_000)], |_| None).unwrap();
        let status: String = conn.query_row("SELECT status FROM predictions", [], |r| r.get(0)).unwrap();
        assert_eq!(status, "open", "one later fight isn't enough: the result may not be recorded yet");
        settle(&conn, &[later(1, 2_000), later(2, 3_000)], |_| None).unwrap();
        let status: String = conn.query_row("SELECT status FROM predictions", [], |r| r.get(0)).unwrap();
        assert_eq!(status, "skipped");
    }

    /// The call that counts is the one showing when picks closed. A re-call at the bell (stats shown) is kept apart:
    /// its real stats go to the fighters, and the stake stands.
    #[test]
    fn a_call_stands_once_picks_close() {
        let conn = open_memory().unwrap();
        let mut first = call("x", "y");
        (first.pick, first.prob) = ("home".into(), 0.557);
        let id = add_call(&conn, &first).unwrap();
        set_call_stake(&conn, id, 600, "!h 600", None).unwrap();
        // still open: an update replaces it
        first.prob = 0.56;
        assert_eq!(add_call(&conn, &first).unwrap(), id);
        close_call(&conn, "x", "y", Some(9_000)).unwrap();
        let mut late = call("x", "y");
        (late.pick, late.prob, late.picks_open) = ("away".into(), 0.575, false);
        late.away.fighter.def = 999.0;
        assert_eq!(add_call(&conn, &late).unwrap(), id);
        set_call_stake(&conn, id, 900, "!a 900", None).unwrap();
        let row: (String, f64, String, String, f64) = conn
            .query_row("SELECT pick, prob, stake_cmd, late_pick, late_prob FROM predictions WHERE id = ?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap();
        assert_eq!(row, ("home".into(), 0.56, "!h 600".into(), "away".into(), 0.575));
        let def: f64 = conn.query_row("SELECT def FROM fighters WHERE prediction_id = ? AND side = 'away'", [id], |r| r.get(0)).unwrap();
        assert_eq!(def, 999.0, "the real stats are kept for learning");

        // a fight first seen after picks closed: logged, learned from, not counted
        let mut seen_late = call("p", "q");
        seen_late.picks_open = false;
        let late_id = add_call(&conn, &seen_late).unwrap();
        let r = |id, home: &str, away: &str| Recent { id, home: home.into(), away: away.into(), win: "home".into(), at: 2_000 };
        settle(&conn, &[r(10, "x", "y"), r(11, "p", "q")], |_| None).unwrap();
        let counted: Vec<i64> = settled(&conn).unwrap().iter().map(|c| c.id).collect();
        let learned: Vec<i64> = settled_all(&conn).unwrap().iter().map(|c| c.id).collect();
        assert_eq!((counted, learned), (vec![id], vec![id, late_id]));
        assert_eq!(settled(&conn).unwrap()[0].late, Some(("away".into(), 0.575)));
    }

    /// A move's real hit size is its mean % per hit against the average move, pulled toward 1 when there are few
    /// hits, and only from tapes before a duel when asked.
    #[test]
    fn hit_sizes_from_tapes() {
        let conn = open_memory().unwrap();
        for (duel, mv, pct) in [(1, "Big", 40), (1, "Small", 10), (2, "Big", 40), (2, "Small", 10), (3, "Big", 90)] {
            conn.execute("INSERT OR IGNORE INTO duels (id, winner) VALUES (?, 'home')", [duel]).unwrap();
            let seq: i64 = conn.query_row("SELECT COUNT(*) FROM hits", [], |r| r.get(0)).unwrap();
            conn.execute(
                "INSERT INTO hits (duel_id, seq, side, t, move, pct) VALUES (?1, ?2, 'home', 1, ?3, ?4)",
                rusqlite::params![duel, seq, mv, pct],
            )
            .unwrap();
        }
        let before = hit_sizes(&conn, Some(3)).unwrap();
        // mean 25% per hit; Big 40% over 2 hits pulled toward 25 by 10 hits' worth = 27.5 / 25
        assert!((before["Big"] - 1.1).abs() < 1e-9 && (before["Small"] - 0.9).abs() < 1e-9, "{before:?}");
        assert!(hit_sizes(&conn, None).unwrap()["Big"] > before["Big"], "duel 3's tape counts once it's allowed");
        let mut moves = vec![Move { name: "Big".into(), el: "neutral".into(), power: 100.0, lv: 1, hit: 1.0 }];
        with_hit_sizes(&mut moves, &before);
        assert_eq!(moves[0].hit, 1.1);
    }

    /// Two computers left open both call the fight that's up, a moment apart: once synced, each has both calls, and
    /// the duel counts once, the same call on each.
    #[test]
    fn a_duel_called_twice_counts_once() {
        let conn = open_memory().unwrap();
        let first = insert_call(&conn, &NewCall { seen_at: 1_000, ..call("x", "y") }).unwrap();
        let later = insert_call(&conn, &NewCall { seen_at: 1_400, pick: "away".into(), ..call("x", "y") }).unwrap();
        for id in [later, first] {
            settle_call(&conn, id, 7, "x", "y", "home").unwrap();
        }
        let done = settled(&conn).unwrap();
        assert_eq!(done.iter().map(|c| c.id).collect::<Vec<_>>(), [first], "the first call made counts");
        assert!(settled_call(&conn, later).unwrap().is_some(), "the other is still there for its breakdown");
        // a call made after picks closed never beats one made while they were open, even when it came first
        let late = insert_call(&conn, &NewCall { seen_at: 900, picks_open: false, ..call("x", "y") }).unwrap();
        settle_call(&conn, late, 7, "x", "y", "home").unwrap();
        assert_eq!(settled_all(&conn).unwrap().iter().map(|c| c.id).collect::<Vec<_>>(), [first]);
    }

    #[test]
    fn the_same_call_is_stored_once() {
        let conn = open_memory().unwrap();
        let id = insert_call(&conn, &call("x", "y")).unwrap();
        assert!(insert_call(&conn, &call("x", "y")).is_err(), "the store refuses a repeat");
        settle_call(&conn, id, 7, "x", "y", "home").unwrap();
        // a fight read at the same site moment as a call synced in from another computer is that call
        assert_eq!(add_call(&conn, &call("x", "y")).unwrap(), id);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM predictions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    /// A store from before repeats were refused loses its repeats, but keeps calls from before seen_at was recorded:
    /// those can be different fights between the same owners.
    #[test]
    fn upgrading_drops_repeated_calls() {
        let conn = open_memory().unwrap();
        conn.execute_batch("DROP INDEX one_call").unwrap();
        let first = insert_call(&conn, &call("x", "y")).unwrap();
        let repeat = insert_call(&conn, &call("x", "y")).unwrap();
        let untimed: Vec<i64> = (0..2).map(|_| insert_call(&conn, &NewCall { seen_at: 0, ..call("x", "y") }).unwrap()).collect();
        migrate(&conn).unwrap();
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM predictions ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Rq<_>>()
            .unwrap();
        assert_eq!(ids, [first, untimed[0], untimed[1]]);
        let orphans: i64 = conn.query_row("SELECT COUNT(*) FROM fighters WHERE prediction_id = ?", [repeat], |r| r.get(0)).unwrap();
        assert_eq!(orphans, 0, "the repeat's fighters went with it");
        assert!(insert_call(&conn, &call("x", "y")).is_err(), "and repeats are refused from now on");
    }

    /// Calls staked before the settings were saved get the default ones, once, where the defaults give their stake;
    /// one they don't give (staked another way) stays unknown, and a call saved from now on keeps its own.
    #[test]
    fn calls_staked_before_saving_get_the_default_settings() {
        let conn = open_memory().unwrap();
        let mut at_default = call("a", "b");
        at_default.prob = 0.7; // the defaults: 500 + 4,500 x half the way from 55% to 85% = 2,750, so 2,800
        let a = add_call(&conn, &at_default).unwrap();
        let b = add_call(&conn, &call("c", "d")).unwrap();
        let c = add_call(&conn, &call("e", "f")).unwrap();
        let d = add_call(&conn, &call("g", "h")).unwrap();
        conn.execute("UPDATE predictions SET stake = 2800 WHERE id = ?", [a]).unwrap();
        conn.execute("UPDATE predictions SET stake = 2700 WHERE id = ?", [b]).unwrap(); // a step out: the saved chance is rounded
        conn.execute("UPDATE predictions SET stake = 5000 WHERE id = ?", [c]).unwrap(); // another strategy's
        let max = StakeSettings { strategy: crate::stake::Strategy::DefaultOrMax, ..Default::default() };
        set_call_stake(&conn, d, 5000, "!h all", Some(&max)).unwrap();
        conn.execute("DELETE FROM meta WHERE key = 'staking_stamped'", []).unwrap();
        stamp_default_staking(&conn).unwrap();
        let staking = |id: i64| -> Option<StakeSettings> {
            let s: Option<String> = conn.query_row("SELECT staking FROM predictions WHERE id = ?", [id], |r| r.get(0)).unwrap();
            s.and_then(|s| serde_json::from_str(&s).ok())
        };
        assert_eq!(staking(a), Some(StakeSettings::default()));
        assert_eq!(staking(b), Some(StakeSettings::default()));
        assert_eq!(staking(c), None, "a stake the defaults don't give isn't put down to them");
        assert_eq!(staking(d), Some(max), "one saved with its settings keeps them");
        conn.execute("UPDATE predictions SET staking = NULL WHERE id = ?", [a]).unwrap();
        stamp_default_staking(&conn).unwrap();
        assert_eq!(staking(a), None, "only once");
    }
}
