//! Fetching and parsing palduels.com: the live state API and the HTML pages for duels, pals, rivalries and
//! players. The site rate-limits bursts (HTTP 429), so `fetch` backs off and callers keep parallel fetches low.

pub use crate::error::{Error, Result};
use crate::model::{Move, PalRank, StatLine};
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

pub const BASE: &str = "https://palduels.com";
pub const STATE_URL: &str = "https://palduels.com/api/state.php";
const UA: &str = concat!("Augur/", env!("CARGO_PKG_VERSION"), " (personal PalDuels companion)");

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into())
}

/// One GET, no retries. `cookie` is a signed-in session's Cookie header, for the few pages that need it.
pub fn fetch_once(url: &str, cookie: Option<&str>) -> Result<String> {
    let mut req = agent().get(url).header("User-Agent", UA).header("Cache-Control", "no-store");
    if let Some(c) = cookie {
        req = req.header("Cookie", c);
    }
    match req.call() {
        Ok(mut resp) => resp.body_mut().read_to_string().map_err(|e| Error::Net(e.to_string())),
        Err(ureq::Error::StatusCode(code)) => Err(Error::Http(code)),
        Err(e) => Err(Error::Net(e.to_string())),
    }
}

/// GET with backoff on 429/5xx.
pub fn fetch(url: &str) -> Result<String> {
    let mut last = Error::Net("not tried".into());
    for i in 0..4u64 {
        match fetch_once(url, None) {
            Ok(body) => return Ok(body),
            Err(Error::Http(code)) if code == 429 || code >= 500 => {
                last = Error::Http(code);
                std::thread::sleep(Duration::from_millis(1500 * (i + 1)));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

pub fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    match agent().get(url).header("User-Agent", UA).call() {
        Ok(mut resp) => resp.body_mut().read_to_vec().map_err(|e| Error::Net(e.to_string())),
        Err(ureq::Error::StatusCode(code)) => Err(Error::Http(code)),
        Err(e) => Err(Error::Net(e.to_string())),
    }
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid pattern"))
}

macro_rules! regex {
    ($p:expr) => {{
        static CELL: OnceLock<Regex> = OnceLock::new();
        re(&CELL, $p)
    }};
}

/// Visible text of an HTML fragment.
pub fn text(s: &str) -> String {
    html_escape::decode_html_entities(&regex!(r"<[^>]+>").replace_all(s, "")).trim().to_string()
}

/// Text with runs of whitespace collapsed, and none left before punctuation (a tag before a full stop leaves one).
fn squash(s: &str) -> String {
    let flat = regex!(r"\s+").replace_all(&text(&regex!(r"<[^>]+>").replace_all(s, " ")), " ").trim().to_string();
    regex!(r"\s+([.,;:!?])").replace_all(&flat, "$1").into_owned()
}

fn num(s: &str) -> Option<f64> {
    let t = text(s).replace([',', '#'], "");
    regex!(r"^-?\d+$").is_match(&t).then(|| t.parse().ok()).flatten()
}

/// Pal page slug from its image path: /img/pals/bushi-noct.webp?v=1 -> bushi-noct.
pub fn slug_of(img: &str) -> Option<String> {
    regex!(r"/img/pals/([^./?]+)").captures(img).map(|c| c[1].to_string())
}

/// The slug a pal's name most likely has (used when no image path is at hand).
pub fn slug_for(pal: &str) -> String {
    pal.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

fn between<'a>(s: &'a str, start: &str, ends: &[&str]) -> Option<&'a str> {
    let i = s.find(start)?;
    let rest = &s[i..];
    let j = ends.iter().filter_map(|e| rest[start.len()..].find(e).map(|k| k + start.len())).min().unwrap_or(rest.len());
    Some(&rest[..j])
}

// --- the live state (/api/state.php) ---

/// A null in the live state reads as the field's default (an empty name), rather than failing the whole state.
fn or_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> std::result::Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A list where an entry Augur can't read (a queue slot still waiting for an opponent) is skipped, not fatal.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> std::result::Result<Vec<T>, D::Error> {
    let raw: Option<Vec<serde_json::Value>> = Option::deserialize(d)?;
    Ok(raw.unwrap_or_default().into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// One side of the duel in the live state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSide {
    #[serde(default, deserialize_with = "or_default")]
    pub actor: String,
    #[serde(default, deserialize_with = "or_default")]
    pub actor_key: String,
    #[serde(default, deserialize_with = "or_default")]
    pub pal: String,
    #[serde(default, deserialize_with = "or_default")]
    pub img: String,
    #[serde(default, deserialize_with = "or_default")]
    pub types: Vec<String>,
    #[serde(default)]
    pub hp: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recent {
    pub id: u64,
    pub home: String,
    pub away: String,
    pub win: String,
    #[serde(default)]
    pub at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QueueItem {
    #[serde(default, deserialize_with = "or_default")]
    pub pos: u32,
    /// empty while the slot waits for an opponent ("1 chatter waiting for any opponent")
    #[serde(default, deserialize_with = "or_default")]
    pub home: String,
    #[serde(default, deserialize_with = "or_default")]
    pub away: String,
}

impl QueueItem {
    /// Both players are known: a real duel to show as next up.
    pub fn matched(&self) -> bool {
        !self.home.is_empty() && !self.away.is_empty()
    }
}

/// The parts of /api/state.php Augur uses for the call. The crowd split (`call.crowd`) is deliberately not read, and
/// your picks panel with the pool (`pick_panel`) is read apart, for the money side only: picks stand
/// on stats, types, moves and history alone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default, deserialize_with = "or_default")]
    pub live: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub title: String,
    #[serde(default, deserialize_with = "or_default")]
    pub badge: String,
    pub home: Option<StateSide>,
    pub away: Option<StateSide>,
    #[serde(default)]
    pub hud: Option<String>,
    /// the two pals' cards (with each one's pal rank)
    #[serde(default)]
    pub arena: Option<String>,
    #[serde(default)]
    pub skills: Option<String>,
    #[serde(default)]
    pub bets: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "lenient")]
    pub recent: Vec<Recent>,
    #[serde(default, deserialize_with = "lenient")]
    pub queue: Vec<QueueItem>,
    #[serde(default)]
    pub now: Option<u64>,
}

impl State {
    pub fn fetch() -> Result<State> {
        let body = fetch(STATE_URL)?;
        serde_json::from_str(&body).map_err(|e| Error::Parse(format!("the live state: {e}")))
    }

    /// The duels still to come, next first. The queue's first slot is the fight about to start: once its pals are
    /// on screen it's the duel up, so it's left out; until then (the last duel still showing) it's next up. Straight
    /// after a K.O. the queue still has the fight just finished first: that's left out too. Slots still waiting for
    /// an opponent are left out.
    pub fn upcoming(&self) -> Vec<QueueItem> {
        let finished = self.hud.as_deref().and_then(parse_finished);
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let on_screen = |q: &QueueItem| match (&self.home, &self.away, &finished) {
            (Some(h), Some(a), _) => q.home == h.actor && q.away == a.actor,
            (_, _, Some(f)) => same(&q.home, &f.home_owner) && same(&q.away, &f.away_owner),
            _ => false,
        };
        self.queue.iter().filter(|q| q.matched() && !on_screen(q)).cloned().collect()
    }

    /// Picks are open for the duel on screen.
    pub fn picks_open(&self) -> bool {
        self.bets.as_ref().and_then(|b| b.get("state")).and_then(|s| s.as_str()) == Some("open")
    }

    /// Something is happening on stream: a duel is up or being fought.
    pub fn busy(&self) -> bool {
        self.live || (self.home.is_some() && self.away.is_some() && self.picks_open())
    }
}

pub type Sides<T> = HashMap<String, T>;

/// Each side's pal rank from the duel up (the state's arena): its card's "Tier C - ranked 154 of 357 species,
/// power 55/100".
pub fn parse_pal_ranks(arena: &str) -> Sides<PalRank> {
    let mut out = Sides::new();
    for card in regex!(r#"(?s)<article class="pal duel-pal duel-(home|away)[^"]*">(.*?)</article>"#).captures_iter(arena) {
        if let Some(t) = regex!(r#"title="Tier (\w+) - ranked (\d+) of (\d+) species, power (\d+)/100""#).captures(&card[2]) {
            let n = |i: usize| t[i].parse().unwrap_or(0);
            out.entry(card[1].to_string()).or_insert(PalRank { tier: t[1].to_string(), rank: n(2), of: n(3), power: n(4) });
        }
    }
    out
}

/// {side: {stat: StatLine}} from the HUD stats grid.
pub fn parse_stats(hud: &str) -> Sides<HashMap<String, StatLine>> {
    let mut out: Sides<HashMap<String, StatLine>> = HashMap::new();
    out.insert("home".into(), HashMap::new());
    out.insert("away".into(), HashMap::new());
    let Some(start) = regex!(r#"<div class="bc-st[^"]*""#).find(hud) else { return out };
    let grid = between(&hud[start.start()..], "<div", &[r#"<p class="bc-st-f""#, "</div></div>"]).unwrap_or("");
    let cells: Vec<(String, String)> = regex!(r#"(?s)<(?:b|span) class="(bc-st-(?:iv|b|t|n))[^"]*">(.*?)</(?:b|span)>"#)
        .captures_iter(grid)
        .map(|c| (c[1].to_string(), c[2].to_string()))
        .collect();
    // each stat row is: iv(home) base(home) total(home) name total(away) base(away) iv(away)
    for i in 0..cells.len() {
        if cells[i].0 == "bc-st-n" && i >= 3 && i + 3 < cells.len() {
            let name = text(&cells[i].1);
            let line = |iv: usize, base: usize, total: usize| StatLine {
                iv: num(&cells[iv].1),
                base: num(&cells[base].1),
                lv70: num(&cells[total].1),
            };
            out.get_mut("home").unwrap().insert(name.clone(), line(i - 3, i - 2, i - 1));
            out.get_mut("away").unwrap().insert(name, line(i + 3, i + 2, i + 1));
        }
    }
    out
}

/// {side: [moves]} from the state's skills panel.
pub fn parse_skills(skills_html: &str) -> Sides<Vec<Move>> {
    let mut out = HashMap::new();
    for side in ["home", "away"] {
        let sect = between(skills_html, &format!(r#"<div class="skl skl-{side}""#), &[r#"<div class="skl skl-"#]).unwrap_or("");
        let moves = regex!(r#"(?s)<span class="skl-lv">(\d+)</span>.*?alt="([^"]*)".*?<span class="skl-nm[^"]*">(.*?)</span>.*?<span class="skl-p">(\d+)</span>"#)
            .captures_iter(sect)
            .map(|c| Move { lv: c[1].parse().unwrap_or(1), el: c[2].to_lowercase(), name: text(&c[3]), power: c[4].parse().unwrap_or(0.0), hit: 1.0 })
            .collect();
        out.insert(side.to_string(), moves);
    }
    out
}

/// {side: [passives]}; "unknown until the bell" when the site hides them.
pub fn parse_passives(hud: &str) -> Sides<Vec<String>> {
    let mut out = HashMap::new();
    for side in ["home", "away"] {
        let pat = format!(r#"(?s)<div class="bc-c is-{side}".*?<span class="bc-pass-v">(.*?)</span></div>"#);
        let raw = Regex::new(&pat).unwrap().captures(hud).map(|c| c[1].to_string()).unwrap_or_default();
        let items: Vec<String> = regex!(r"(?s)<i[^>]*>(.*?)</i>").captures_iter(&raw).map(|c| text(&c[1])).collect();
        let v = text(&raw);
        let list = if v.to_uppercase().contains("NAMED") {
            vec!["unknown until the bell".to_string()]
        } else if !items.is_empty() {
            items
        } else if v.is_empty() || v.eq_ignore_ascii_case("none") {
            vec![]
        } else {
            vec![v]
        };
        out.insert(side.to_string(), list);
    }
    out
}

/// The tale of the tape: rows of (key, home, away), plus the type edge and the site's verdict.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Tale {
    pub rows: Vec<(String, String, String)>,
    pub type_edge: String,
    pub verdict: String,
}

impl Tale {
    pub fn get(&self, key: &str) -> Option<(&str, &str)> {
        self.rows.iter().find(|r| r.0 == key).map(|r| (r.1.as_str(), r.2.as_str()))
    }

    /// Species records as [[home w, l], [away w, l]].
    pub fn species_records(&self) -> [[f64; 2]; 2] {
        let parse = |s: &str| {
            let n: Vec<f64> = regex!(r"\d+").find_iter(s).filter_map(|m| m.as_str().parse().ok()).collect();
            [n.first().copied().unwrap_or(0.0), n.get(1).copied().unwrap_or(0.0)]
        };
        match self.get("SPECIES RECORD") {
            Some((h, a)) => [parse(h), parse(a)],
            None => [[0.0; 2]; 2],
        }
    }
}

pub fn parse_tale(hud: &str) -> Tale {
    let rows = regex!(r#"(?s)<div class="bc-tt-r[^"]*"><span class="bc-tt-v is-home[^"]*">(?P<h>.*?)</span><span class="bc-tt-k">(?P<k>[^<]*)</span><span class="bc-tt-v is-away[^"]*">(?P<a>.*?)</span></div>"#)
        .captures_iter(hud)
        .map(|c| {
            let clean = |s: &str| regex!(r"\s+").replace_all(&text(s), "").to_string();
            (c["k"].to_string(), clean(&c["h"]), clean(&c["a"]))
        })
        .collect();
    let type_edge = regex!(r#"<p class="bc-tt-f(?: is-(home|away))?">TYPE EDGE (?:<span class="bc-side">\w+</span> )?<b>(.*?)</b>"#)
        .captures(hud)
        .map(|c| format!("{}{}", c.get(1).map(|s| format!("{}: ", s.as_str().to_uppercase())).unwrap_or_default(), text(&c[2])))
        .unwrap_or_else(|| "?".into());
    let verdict =
        regex!(r#"(?s)<span class="bc-w-lead[^"]*">(.*?)</span>"#).captures(hud).map(|c| text(&c[1])).unwrap_or_else(|| "?".into());
    Tale { rows, type_edge, verdict }
}

// --- duel lists (pal pages, rivalry pages) ---

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RowSide {
    pub side: String,
    pub won: bool,
    pub owner: String,
    pub pal: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuelRow {
    pub id: Option<u64>,
    pub when: String,
    pub sides: [RowSide; 2],
}

impl DuelRow {
    pub fn winner(&self) -> &RowSide {
        if self.sides[0].won {
            &self.sides[0]
        } else {
            &self.sides[1]
        }
    }
}

pub fn duel_rows(page: &str) -> Vec<DuelRow> {
    regex!(r#"(?s)<li class="dl-row">(.*?)</li>"#)
        .captures_iter(page)
        .filter_map(|row| {
            let row = &row[1];
            let sides: Vec<RowSide> = regex!(r#"(?s)<div class="dl-f dl-(home|away) is-(won|lost)".*?<a class="dl-n[^"]*"[^>]*>(.*?)</a>.*?<span class="dl-paln" title="([^"]*)""#)
                .captures_iter(row)
                .map(|c| RowSide { side: c[1].into(), won: &c[2] == "won", owner: text(&c[3]), pal: text(&c[4]) })
                .collect();
            let when = regex!(r#"(?s)<span class="dl-when"[^>]*>(.*?)</span>"#)
                .captures(row)
                .map(|c| text(&regex!(r"(?s)<small.*?</small>").replace_all(&c[1], "")))
                .unwrap_or_default();
            let id = regex!(r"/duel/(\d+)").captures(row).and_then(|c| c[1].parse().ok());
            let [a, b]: [RowSide; 2] = sides.try_into().ok()?;
            Some(DuelRow { id, when, sides: [a, b] })
        })
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rivalry {
    pub summary: String,
    /// the day of their first meeting (2026-10-28), when the page says
    #[serde(default)]
    pub since: Option<String>,
    /// (owner, wins here, overall record)
    pub owners: Vec<(String, u32, String)>,
    pub meetings: Vec<DuelRow>,
}

pub fn parse_rivalry(page: &str) -> Rivalry {
    let sub = regex!(r#"(?s)<p class="sub">(.*?)</p>"#).captures(page).map(|c| c[1].to_string());
    Rivalry {
        summary: sub.as_deref().map(squash).unwrap_or_else(|| "first meeting".into()),
        since: sub.as_deref().and_then(|s| regex!(r#"<time datetime="(\d{4}-\d{2}-\d{2})""#).captures(s)).map(|c| c[1].to_string()),
        owners: regex!(r#"(?s)<p class="vs-name">(.*?)</p><p class="vs-wins"><b>(\d+)</b>.*?<p class="vs-all">(.*?)</p>"#)
            .captures_iter(page)
            .map(|c| (text(&c[1]), c[2].parse().unwrap_or(0), text(&c[3])))
            .collect(),
        meetings: duel_rows(page),
    }
}

pub fn owner_rivalry(home_key: &str, away_key: &str) -> Result<Rivalry> {
    Ok(parse_rivalry(&fetch(&format!("{BASE}/vs/{home_key}/{away_key}"))?))
}

/// Every duel list page for a species (/pal/<slug>?p=N), up to max_pages.
pub fn pal_pages(slug: &str, max_pages: usize) -> Result<Vec<String>> {
    pal_pages_by(slug, max_pages, None)
}

/// `pal_pages`, stopping at `deadline` with the pages it has by then.
pub fn pal_pages_by(slug: &str, max_pages: usize, deadline: Option<std::time::Instant>) -> Result<Vec<String>> {
    let first = fetch(&format!("{BASE}/pal/{slug}?p=1"))?;
    let pages = regex!(r"Page \d+ of (\d+)").captures(&first).and_then(|c| c[1].parse::<usize>().ok()).unwrap_or(1).min(max_pages);
    let mut out = vec![first];
    for n in 2..=pages {
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            break;
        }
        out.push(fetch(&format!("{BASE}/pal/{slug}?p={n}"))?);
    }
    Ok(out)
}

// --- species pages (/pal/<slug>) ---

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Species {
    pub pal: String,
    pub slug: String,
    pub types: Vec<String>,
    pub power: Option<u32>,
    pub base_hp: Option<u32>,
    pub base_atk: Option<u32>,
    pub base_def: Option<u32>,
    pub moves: Vec<Move>,
    /// "Who owns one": owners listed on the page
    pub owners: Vec<String>,
}

pub fn parse_moveset(page: &str) -> Vec<Move> {
    regex!(r#"(?s)<li class="mv-r[^"]*">(.*?)</li>"#) // the strongest move is "mv-r is-fin"
        .captures_iter(page)
        .filter_map(|c| {
            let li = &c[1];
            let name = regex!(r#"(?s)<span class="mv-n[^"]*">(.*?)</span>"#).captures(li)?;
            let power = regex!(r#"(?s)<span class="mv-p">.*?(\d+)</span>"#).captures(li)?;
            Some(Move {
                name: text(&name[1]),
                power: power[1].parse().unwrap_or(0.0),
                el: regex!(r#"class="mv-el"[^>]*alt="([^"]*)""#)
                    .captures(li)
                    .map(|e| e[1].to_lowercase())
                    .unwrap_or_else(|| "neutral".into()),
                lv: regex!(r#"(?s)<span class="mv-lv">.*?(\d+)</span>"#).captures(li).and_then(|l| l[1].parse().ok()).unwrap_or(1),
                hit: 1.0,
            })
        })
        .collect()
}

pub fn parse_species(page: &str, slug: &str) -> Species {
    let hero = regex!(r#"(?s)<div class="pal-hero-tags">(.*?)</div>"#).captures(page).map(|c| c[1].to_string()).unwrap_or_default();
    let stat = |k: &str| {
        Regex::new(&format!(r#"<div class="stat-v">(\d+)</div><div class="stat-k">Base {k}</div>"#))
            .unwrap()
            .captures(page)
            .and_then(|c| c[1].parse().ok())
    };
    let owners_sect = between(page, "<h2>Who owns one", &["<h2>"]).unwrap_or("");
    Species {
        pal: regex!(r"(?s)<h1>(.*?)</h1>").captures(page).map(|c| text(&c[1])).unwrap_or_else(|| slug.into()),
        slug: slug.into(),
        types: regex!(r"elements/([a-z]+)\.png").captures_iter(&hero).map(|c| c[1].to_string()).collect(),
        power: regex!(r"Power (\d+) out of 100").captures(page).and_then(|c| c[1].parse().ok()),
        base_hp: stat("HP"),
        base_atk: stat("attack"),
        base_def: stat("defence"),
        moves: parse_moveset(page),
        owners: regex!(r#"href="/u/[^"]+"[^>]*>([^<]+)</a>"#).captures_iter(owners_sect).map(|c| text(&c[1])).collect(),
    }
}

pub fn species(slug: &str) -> Result<Species> {
    Ok(parse_species(&fetch(&format!("{BASE}/pal/{slug}"))?, slug))
}

/// Every species' page slug, from /pals.
pub fn species_slugs() -> Result<Vec<String>> {
    let page = fetch(&format!("{BASE}/pals"))?;
    let mut slugs: Vec<String> = regex!(r#"href="/pal/([a-z0-9-]+)""#).captures_iter(&page).map(|c| c[1].to_string()).collect();
    slugs.sort();
    slugs.dedup();
    Ok(slugs)
}

// --- a finished duel (/duel/<id>?show=1) ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Hit {
    pub side: String,
    pub t: u32,
    /// "" for unnamed hits (likely damage over time)
    #[serde(rename = "move")]
    pub mv: String,
    /// % of the target's HP
    pub pct: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Duel {
    pub hits: Vec<Hit>,
    pub home_casts: u32,
    pub away_casts: u32,
    pub home_owner: Option<String>,
    pub away_owner: Option<String>,
    pub home_pal: Option<String>,
    pub away_pal: Option<String>,
    pub home_slug: Option<String>,
    pub away_slug: Option<String>,
    pub winner: Option<String>,
    pub fought_at: Option<String>,
    pub ko: Option<String>,
    pub winner_hp_left: Option<u32>,
}

/// Every hit in a fight's tape, as the site's "who's ahead" chart lists them: a finished duel's page, or the live
/// state's HUD while a duel is fought.
pub fn parse_hits(html: &str) -> Vec<Hit> {
    regex!(r#"(?s)<span class="lp-tip-e is-(home|away) is-h" data-t="(\d+)"[^>]*><i>\w+ HIT</i>\s*(.*?)\s*<b>(\d+)</b>"#)
        .captures_iter(html)
        .map(|c| Hit { side: c[1].into(), t: c[2].parse().unwrap_or(0), mv: text(&c[3]), pct: c[4].parse().unwrap_or(0.0) })
        .collect()
}

/// The fight that's on (or just finished) as the live state's HUD shows it: its hits so far and how long it's run.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveFight {
    pub hits: Vec<Hit>,
    /// seconds fought so far (the chart's last frame)
    pub secs: u32,
}

/// None before the bell (no chart in the HUD yet).
pub fn parse_live_fight(hud: &str) -> Option<LiveFight> {
    let secs = regex!(r#"<div class="lp-worm-p"[^>]*data-bc-frame="(\d+)""#).captures(hud)?[1].parse().ok()?;
    Some(LiveFight { hits: parse_hits(hud), secs })
}

/// The fight that just ended, as the live state's HUD shows it ("Last duel"): the site's recent list (and the duel's
/// own page) take a minute or two to catch up, and the queue still has it first.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Finished {
    pub home_owner: String,
    pub away_owner: String,
    pub home_pal: String,
    pub away_pal: String,
    /// "home" or "away"
    pub winner: String,
    pub ko: Option<String>,
    pub winner_hp_left: Option<u32>,
}

/// None unless the HUD is a finished bout with both sides and a winner.
pub fn parse_finished(hud: &str) -> Option<Finished> {
    if !hud.contains(r#"<div class="bc is-done""#) {
        return None;
    }
    let mut f = Finished::default();
    let sides = regex!(
        r#"(?s)<div class="lp-hud-s lp-hud-(home|away) is-(won|down)">.*?<a class="lp-hud-nm"[^>]*>(.*?)</a><a class="lp-hud-pal"[^>]*>(.*?)</a>"#
    );
    for c in sides.captures_iter(hud) {
        let (owner, pal) = (text(&c[3]), text(&c[4]));
        if &c[1] == "home" {
            (f.home_owner, f.home_pal) = (owner, pal);
        } else {
            (f.away_owner, f.away_pal) = (owner, pal);
        }
        if &c[2] == "won" {
            f.winner = c[1].to_string();
        }
    }
    if f.winner.is_empty() || f.home_owner.is_empty() || f.away_owner.is_empty() {
        return None;
    }
    f.ko = regex!(r#"<span class="is-end">([\d:]+)</span>"#).captures(hud).map(|c| c[1].to_string());
    f.winner_hp_left = regex!(r#"<span class="is-(home|away)">\w+ HP (\d+)%</span>"#)
        .captures_iter(hud)
        .find(|c| c[1] == f.winner)
        .and_then(|c| c[2].parse().ok());
    Some(f)
}

pub fn parse_duel(page: &str) -> Duel {
    let mut d = Duel {
        hits: parse_hits(page),
        home_casts: page.matches(r#"<span class="lp-tip-e is-home is-c""#).count() as u32,
        away_casts: page.matches(r#"<span class="lp-tip-e is-away is-c""#).count() as u32,
        ..Default::default()
    };
    if let Some(res) = regex!(r#"(?s)<h2>Result</h2>.*?<div class="clip-head">(.*?)</div>"#).captures(page) {
        for c in regex!(r#"(?s)<span class="clip-side clip-(home|away) is-(won|lost)">.*?<a class="clip-who"[^>]*>(.*?)</a>.*?<a class="clip-pal" href="/pal/([^"]+)">(.*?)</a>"#)
            .captures_iter(&res[1])
        {
            let (owner, pal, slug) = (Some(text(&c[3])), Some(text(&c[5])), Some(c[4].to_string()));
            if &c[1] == "home" {
                (d.home_owner, d.home_pal, d.home_slug) = (owner, pal, slug);
            } else {
                (d.away_owner, d.away_pal, d.away_slug) = (owner, pal, slug);
            }
            if &c[2] == "won" {
                d.winner = Some(c[1].to_string());
            }
        }
    }
    // the fight's own time is marked data-d="at": banners carry dates of their own ("Frost Fest starts Dec 1")
    d.fought_at = regex!(r#"<time datetime="([^"]+)" data-d="at""#).captures(page).map(|c| c[1].to_string());
    // a word can come first: "PERFECT 0:06" when the winner wasn't touched
    d.ko = regex!(r#"<span class="stat-v">(?:[A-Z]+ )?([\d:]+)</span><span class="stat-k">K.O. at</span>"#)
        .captures(page)
        .map(|c| c[1].to_string());
    d.winner_hp_left = regex!(r"HP (\d+)%").captures(&text(page)).and_then(|c| c[1].parse().ok());
    d
}

pub fn duel(id: u64) -> Result<Duel> {
    Ok(parse_duel(&fetch(&format!("{BASE}/duel/{id}?show=1"))?))
}

// --- players (/u/<name>) ---

/// A pal in a player's box: species, talent rolls (IVs) and rerolls.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BoxPal {
    /// the pal's own id, on your own box signed in (None on anyone else's)
    #[serde(default)]
    pub id: Option<String>,
    pub pal: String,
    pub slug: String,
    pub tier: String,
    pub power: Option<u32>,
    pub types: Vec<String>,
    /// stat -> (Lv 70 value, IV)
    pub stats: HashMap<String, (f64, f64)>,
    pub passives: Vec<String>,
    pub rerolls: u32,
    /// the IVs it hatched with, shown once rerolled
    pub born: HashMap<String, f64>,
    pub alpha: bool,
}

/// A player's pal box from their profile page. Your own page, signed in, also has each pal's reroll panel (a
/// section inside the box's), so the box runs to the next page section rather than the first `</section>`.
pub fn parse_roster(page: &str) -> Vec<BoxPal> {
    let start = r#"<section class="sect" id="pals">"#;
    let Some(sect) = between(page, start, &[r#"<section class="sect""#, "</main>", "<footer"]) else { return vec![] };
    regex!(r#"(?s)<article class="pal[^"]*"([^>]*)>(.*?)</article>"#)
        .captures_iter(sect)
        .filter_map(|c| {
            let a = &c[2];
            let name = regex!(r#"<h3 class="pal-n"><a href="/pal/([^"]+)">(.*?)</a>"#).captures(a)?;
            let foot = between(a, r#"<div class="pal-foot">"#, &["</div>"]).unwrap_or("");
            Some(BoxPal {
                // only on your own pals, signed in: what the reroll panel is asked for
                id: regex!(r#"data-rr-card="([^"]+)""#).captures(&c[1]).map(|m| m[1].to_string()),
                slug: name[1].to_string(),
                pal: text(&name[2]),
                tier: regex!(r#"title="Tier (\w)"#).captures(a).map(|t| t[1].to_string()).unwrap_or_default(),
                power: regex!(r#"pwr-v">(\d+)"#).captures(a).and_then(|p| p[1].parse().ok()),
                types: regex!(r"el el-(\w+)").captures_iter(a).map(|e| e[1].to_string()).collect(),
                stats: regex!(r#"talent roll (\d+) out of 100"><span class="st-k">(\w+)</span><span class="st-v">([\d,]+)"#)
                    .captures_iter(a)
                    .map(|s| (s[2].to_string(), (s[3].replace(',', "").parse().unwrap_or(0.0), s[1].parse().unwrap_or(0.0))))
                    .collect(),
                passives: regex!(r#"<span class="pass[^"]*">(.*?)</span>"#)
                    .captures_iter(foot)
                    .map(|p| text(&p[1]))
                    .filter(|p| !p.eq_ignore_ascii_case("no combat passives"))
                    .collect(),
                rerolls: regex!(r"RE-ROLLED &times;(\d+)").captures(a).and_then(|r| r[1].parse().ok()).unwrap_or(0),
                born: regex!(r"<span>(HP|ATK|DEF) (\d+)</span>")
                    .captures_iter(a)
                    .map(|b| (b[1].to_string(), b[2].parse().unwrap_or(0.0)))
                    .collect(),
                alpha: a.contains("alpha-tag"),
            })
        })
        .collect()
}

pub fn roster(user_key: &str) -> Result<Vec<BoxPal>> {
    Ok(parse_roster(&fetch(&format!("{BASE}/u/{user_key}"))?))
}

/// Your own box, signed in: with each pal's id for its reroll panel.
pub fn own_roster(user_key: &str, cookie: &str) -> Result<Vec<BoxPal>> {
    Ok(parse_roster(&fetch_once(&format!("{BASE}/u/{user_key}"), Some(cookie))?))
}

// --- rerolling a pal's IVs (/reroll, your own pals, signed in) ---

/// A form the reroll panel offers, exactly as the site gives it: where it posts, its fields and its button's words.
/// Augur sends these as they are rather than building its own, so a change on the site can't make it send
/// something the site didn't offer.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RerollForm {
    pub action: String,
    pub fields: Vec<(String, String)>,
    pub label: String,
}

impl RerollForm {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// "roll", "keep", "stay"…
    pub fn op(&self) -> &str {
        self.field("op").unwrap_or("")
    }

    /// The most a roll may cost (the site refuses if its price has gone up since)
    pub fn max(&self) -> Option<u64> {
        self.field("max").and_then(|m| m.replace(',', "").parse().ok())
    }
}

/// One pal's reroll panel: the rolls it shows (its label and HP, ATK, DEF: after a roll, the IVs it has and the new
/// ones), the forms it offers, what it says, and whether the site is still working on a step (busy, sync, wait: ask
/// again soon) or has finished one (done).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RerollPanel {
    /// a stat Augur couldn't read is NaN (null in JSON), never 0
    pub rolls: Vec<(String, [f64; 3])>,
    pub forms: Vec<RerollForm>,
    /// the site's flash message after a step, its status line ("Rolling your IVs…", "Kept! …"), its verdict on a
    /// new roll ("Better overall, +159") and its note ("Choose within 15 minutes, or the old IVs stay.")
    pub said: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub verdict: String,
    pub note: String,
    pub busy: bool,
    pub sync: bool,
    pub wait: bool,
    pub done: bool,
}

impl RerollPanel {
    /// What the next roll costs: the roll form's limit.
    pub fn price(&self) -> Option<u64> {
        self.forms.iter().find(|f| f.op() == "roll").and_then(RerollForm::max)
    }
}

pub fn parse_reroll_panel(body: &str) -> Result<RerollPanel> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| Error::Parse(format!("the reroll panel: {e}")))?;
    if v["ok"] == serde_json::Value::Bool(false) {
        return Err(Error::Parse(format!(
            "the reroll panel: {}",
            v["said"].as_str().or(v["error"].as_str()).unwrap_or("the site said no")
        )));
    }
    let html = v["html"].as_str().unwrap_or("");
    // each set of dice, with the label just before it ("Your IVs now", "Your new roll"). Spinning dice (the roll is
    // still being made) aren't a roll yet; after a roll each die reads "11 to 28": the IVs it has, and the new ones
    let mut rolls = vec![];
    let mut from = 0;
    for m in regex!(r#"(?s)<ul class="rr-dice([^"]*)"[^>]*>(.*?)</ul>"#).captures_iter(html) {
        let whole = m.get(0).unwrap();
        let before = &html[from..whole.start()];
        from = whole.end();
        if m[1].contains("is-spin") {
            continue;
        }
        let label = regex!(r#"(?s)<p class="rr-(?:kick|state)[^"]*"[^>]*>(.*?)</p>"#)
            .captures_iter(before)
            .last()
            .map(|l| text(&l[1]))
            .unwrap_or_default();
        let (mut had, mut now, mut moved) = ([f64::NAN; 3], [f64::NAN; 3], false);
        for die in regex!(r#"(?s)<li class="rr-die(?:\s[^"]*)?"[^>]*>(.*?)</li>"#).captures_iter(&m[2]) {
            let Some(k) = regex!(r#"(?s)rr-die-k[^"]*"[^>]*>(.*?)</span>"#)
                .captures(&die[1])
                .and_then(|k| ["HP", "ATK", "DEF"].iter().position(|s| *s == text(&k[1])))
            else {
                continue;
            };
            if let Some(c) = regex!(r"(\d+|MAX) to (\d+|MAX)").captures(&die[1]) {
                (had[k], now[k], moved) = (iv(&c[1]), iv(&c[2]), true);
            } else if let Some(v) = regex!(r#"(?s)<b class="rr-die-v[^"]*"[^>]*>(.*?)</b>"#).captures(&die[1]) {
                (had[k], now[k]) = (iv(&text(&v[1])), iv(&text(&v[1])));
            }
        }
        if moved {
            rolls.push(("Your IVs now".to_string(), had));
            rolls.push((if label.is_empty() { "Your new roll".into() } else { label }, now));
        } else {
            rolls.push((label, now));
        }
    }
    let forms = regex!(r#"(?s)<form([^>]*\bdata-rr-form\b[^>]*)>(.*?)</form>"#)
        .captures_iter(html)
        .map(|f| RerollForm {
            action: regex!(r#"action="([^"]*)""#)
                .captures(&f[1])
                .map(|a| html_escape::decode_html_entities(&a[1]).to_string())
                .unwrap_or_default(),
            fields: regex!(r#"<input([^>]*)>"#)
                .captures_iter(&f[2])
                .filter_map(|i| {
                    let name = regex!(r#"name="([^"]*)""#).captures(&i[1])?[1].to_string();
                    let value = regex!(r#"value="([^"]*)""#)
                        .captures(&i[1])
                        .map(|v| html_escape::decode_html_entities(&v[1]).to_string())
                        .unwrap_or_default();
                    Some((name, value))
                })
                .collect(),
            label: regex!(r#"(?s)<button[^>]*>(.*?)</button>"#).captures(&f[2]).map(|b| text(&b[1])).unwrap_or_default(),
        })
        .collect();
    let flag = |k: &str| v[k].as_bool().unwrap_or(false);
    Ok(RerollPanel {
        rolls,
        forms,
        said: v["said"].as_str().unwrap_or("").to_string(),
        state: regex!(r#"(?s)<p class="rr-state[^"]*"[^>]*>(.*?)</p>"#).captures(html).map(|n| text(&n[1])).unwrap_or_default(),
        verdict: regex!(r#"(?s)<p class="rr-verdict[^"]*"[^>]*>(.*?)</p>"#).captures(html).map(|n| squash(&n[1])).unwrap_or_default(),
        note: regex!(r#"(?s)<p class="rr-note[^"]*"[^>]*>(.*?)</p>"#).captures(html).map(|n| text(&n[1])).unwrap_or_default(),
        busy: flag("busy"),
        sync: flag("sync"),
        wait: flag("wait"),
        done: flag("done"),
    })
}

/// One die's number. A maxed stat may be marked up differently or read "MAX"; anything else unreadable is NaN
/// (null in JSON), never 0, which would score the roll as a real 0.
fn iv(s: &str) -> f64 {
    let s = s.trim();
    if s.eq_ignore_ascii_case("max") {
        return 100.0;
    }
    regex!(r"\d+").find(s).and_then(|n| n.as_str().parse().ok()).unwrap_or(f64::NAN)
}

/// A pal's reroll panel, read as the site's own page reads it when you open it. Changes nothing.
pub fn reroll_panel(pal_id: &str, cookie: &str) -> Result<RerollPanel> {
    let url = format!("{BASE}/reroll?pal={}&part=1&view=card", urlencoding(pal_id));
    let mut req = agent().get(&url).header("User-Agent", UA).header("Cache-Control", "no-store").header("Accept", "application/json");
    req = req.header("Cookie", cookie);
    match req.call() {
        Ok(mut resp) => parse_reroll_panel(&resp.body_mut().read_to_string().map_err(|e| Error::Net(e.to_string()))?),
        Err(ureq::Error::StatusCode(code)) => Err(Error::Http(code)),
        Err(e) => Err(Error::Net(e.to_string())),
    }
}

/// Sends one of a panel's forms, as the site's page does. A "roll" spends credits. Only forms on palduels.com's own
/// /reroll are sent.
pub fn reroll_send(form: &RerollForm, cookie: &str) -> Result<RerollPanel> {
    if form.action != "/reroll" {
        return Err(Error::Parse(format!("the reroll panel offered a form to {}, which Augur won't send", form.action)));
    }
    let req = agent()
        .post(format!("{BASE}/reroll"))
        .header("User-Agent", UA)
        .header("Accept", "application/json")
        .header("Origin", BASE)
        .header("Referer", format!("{BASE}/reroll"))
        .header("Cookie", cookie);
    match req.send_form(form.fields.iter().map(|(k, v)| (k.as_str(), v.as_str()))) {
        Ok(mut resp) => parse_reroll_panel(&resp.body_mut().read_to_string().map_err(|e| Error::Net(e.to_string()))?),
        Err(ureq::Error::StatusCode(code)) => Err(Error::Http(code)),
        Err(e) => Err(Error::Net(e.to_string())),
    }
}

/// A pal id is letters, digits and dashes; anything else is left out rather than sent.
fn urlencoding(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

// --- your picks (/u/<name>?bp=<page>#bets, only shown when signed in) ---

/// One of your bets as the picks list shows it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Pick {
    /// its place in your whole picks history, 1 = your first bet ever (doesn't move as new bets are added)
    pub seq: u64,
    /// recent rows link their duel; older ones don't
    pub duel_id: Option<u64>,
    pub home_owner: String,
    pub away_owner: String,
    pub home_pal: String,
    pub away_pal: String,
    /// "home" or "away"
    pub backed: String,
    pub winner: Option<String>,
    pub stake: u64,
    /// credits won (+) or lost (-), None while the fight is on
    pub result: Option<i64>,
    /// "5h ago": the list has no dates
    pub ago: String,
}

/// A page of the picks list. The site shows 5 a page, newest first, and has no other way to list them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PicksPage {
    pub picks: Vec<Pick>,
    pub page: u32,
    pub pages: u32,
    pub total: u64,
}

/// None when the page has no picks list: it's only there when signed in.
pub fn parse_picks(page: &str) -> Option<PicksPage> {
    let sect = between(page, r#"<section class="panel" id="bets">"#, &["</section>"])?;
    let counts = regex!(r#"<span class="muted">([\d,]+)-([\d,]+) of ([\d,]+)</span>"#).captures(sect);
    let n = |c: &regex::Captures, i: usize| c[i].replace(',', "").parse::<u64>().unwrap_or(0);
    let (first, total) = counts.as_ref().map(|c| (n(c, 1), n(c, 3))).unwrap_or((1, 0));
    let at = regex!(r"Page (\d+) of (\d+)").captures(sect);
    let picks = sect
        .split(r#"<li class="dl-row">"#)
        .skip(1)
        .enumerate()
        .filter_map(|(i, row)| {
            // each side from its opening tag's remaining classes ("is-won is-mark") to the end of its block
            let half = |side: &str, until: &str| {
                let start = format!(r#"<div class="dl-f dl-{side} "#);
                between(row, &start, &[until]).map(|h| &h[start.len()..]).unwrap_or("")
            };
            let (home, away) = (half("home", r#"<span class="dl-vs">"#), half("away", r#"<div class="dl-out">"#));
            let who = |h: &str| regex!(r#"<a class="dl-n[^"]*" href="/u/[^"]*"[^>]*>(.*?)</a>"#).captures(h).map(|c| text(&c[1]));
            let pal = |h: &str| regex!(r#"<span class="dl-paln"[^>]*><a href="/pal/[^"]*">(.*?)</a>"#).captures(h).map(|c| text(&c[1]));
            let classes = |h: &str| regex!(r#"^([^"]*)""#).captures(h).map(|c| c[1].to_string()).unwrap_or_default();
            let (hc, ac) = (classes(home), classes(away));
            let fig = |k: &str| {
                Regex::new(&format!(r#"<span class="dl-k">{k}</span><span class="dl-v[^"]*">([^<]*)</span>"#))
                    .unwrap()
                    .captures(row)
                    .map(|c| text(&c[1]).replace([',', '+'], "").replace('\u{2212}', "-"))
            };
            Some(Pick {
                seq: (total + 1).saturating_sub(first + i as u64),
                duel_id: regex!(r#"data-clip="(\d+)""#).captures(row).and_then(|c| c[1].parse().ok()),
                home_owner: who(home)?,
                away_owner: who(away)?,
                home_pal: pal(home)?,
                away_pal: pal(away)?,
                backed: if hc.contains("is-mark") {
                    "home"
                } else if ac.contains("is-mark") {
                    "away"
                } else {
                    return None;
                }
                .into(),
                winner: if hc.contains("is-won") {
                    Some("home".into())
                } else if ac.contains("is-won") {
                    Some("away".into())
                } else {
                    None
                },
                stake: fig("Credits")?.parse().ok()?,
                result: fig("Result").and_then(|r| r.parse().ok()),
                ago: regex!(r#"<span class="dl-when">(.*?)</span>"#).captures(row).map(|c| squash(&c[1])).unwrap_or_default(),
            })
        })
        .collect();
    Some(PicksPage {
        picks,
        page: at.as_ref().and_then(|c| c[1].parse().ok()).unwrap_or(1),
        pages: at.as_ref().and_then(|c| c[2].parse().ok()).unwrap_or(1),
        total,
    })
}

/// Your balance from the signed-in page header ("248k credits"), to the nearest thousand when that's all it shows.
pub fn parse_balance(page: &str) -> Option<u64> {
    let link = regex!(r##"(?s)href="/u/[^"#]+#balance"[^>]*>(.*?)</a>"##).captures(page)?;
    let shown = squash(&link[1]);
    let c = regex!(r"([\d.,]+)\s*([kKmM]?)").captures(&shown)?;
    let v: f64 = c[1].replace(',', "").parse().ok()?;
    Some(
        (v * match &c[2] {
            "k" | "K" => 1e3,
            "m" | "M" => 1e6,
            _ => 1.0,
        }) as u64,
    )
}

// --- your profile, signed in (the same page as your picks) ---

/// A panel of numbers on a profile page ("Predictions", "Duel record", "Chaos & spending").
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Panel {
    pub title: String,
    /// (label, value as shown, "good" / "bad" / "")
    pub stats: Vec<(String, String, String)>,
    /// the last 10, oldest first: true for a win
    pub form: Vec<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TitleBadge {
    pub icon: String,
    pub name: String,
    /// what earned it (the badge's tooltip)
    pub about: String,
    pub rare: bool,
    /// earned this many times ("x8"), when more than once
    pub times: Option<u32>,
}

/// What the signed-in profile page says about you: your balance (only you see it), your predictions, duels,
/// spending and titles.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AccountPage {
    pub balance: Option<u64>,
    pub panels: Vec<Panel>,
    /// (earned, of)
    pub titles_earned: Option<(u32, u32)>,
    pub titles: Vec<TitleBadge>,
    /// the titles you're closest to earning, as the page lists them
    #[serde(default)]
    pub closest: Vec<Quest>,
    /// every title on the site, by category, and how far you are with each
    #[serde(default)]
    pub groups: Vec<TitleGroup>,
}

/// A category of titles on the profile's every-title list ("In the pit", "Predictions").
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TitleGroup {
    pub name: String,
    /// the category's one-line blurb
    pub about: String,
    /// (earned, of): a ladder or an element ring counts each of its titles
    pub earned: Option<(u32, u32)>,
    pub titles: Vec<Title>,
}

/// How the page draws a title.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TitleKind {
    /// one title, earned or not, maybe with a progress bar
    #[default]
    Plain,
    /// titles earned one after another ("Duels fought": Veteran, then Pit regular), in `steps`
    Ladder,
    /// held by one chatter at a time (the most duel wins on the channel), in `holders`
    Crown,
    /// one title per element (Grass master, Dark master...), in `steps`
    Ring,
}

/// One title (or a ladder or ring of them) on the every-title list.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Title {
    pub kind: TitleKind,
    pub icon: String,
    pub name: String,
    /// what earns it
    pub about: String,
    /// earned (for a ladder or ring: every step of it)
    pub earned: bool,
    /// (have, need), when the page counts it: for a ladder, towards its next step
    pub progress: Option<(u64, u64)>,
    /// what the page says in the corner: "Locked", "Complete", "1 holder", "2 of 9 titles"
    pub status: String,
    /// a ladder's steps or a ring's elements, in order
    pub steps: Vec<TitleStep>,
    /// who holds a crown
    pub holders: Vec<String>,
}

/// A step of a ladder ("II", "PIT REGULAR") or an element of a ring ("Grass", "GRASS MASTER").
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TitleStep {
    /// the step's number (I, II) or the element's name
    pub label: String,
    pub name: String,
    pub earned: bool,
    pub progress: Option<(u64, u64)>,
}

/// A title still to earn, and how far along you are.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Quest {
    pub icon: String,
    pub name: String,
    pub have: u64,
    pub need: u64,
    pub about: String,
}

pub fn parse_account(page: &str) -> AccountPage {
    let mut out = AccountPage::default();
    for sect in regex!(r#"(?s)<section class="panel[^"]*"[^>]*>(.*?)</section>"#).captures_iter(page) {
        let body = &sect[1];
        let Some(title) = regex!(r"(?s)<h2>(.*?)</h2>").captures(body).map(|c| text(&c[1])) else { continue };
        if title.eq_ignore_ascii_case("Your balance") {
            out.balance =
                regex!(r#"<div class="stat-v[^"]*">([\d,]+)</div>"#).captures(body).and_then(|c| c[1].replace(',', "").parse().ok());
            continue;
        }
        if title.eq_ignore_ascii_case("Titles") {
            out.titles_earned =
                regex!(r"(\d+) of (\d+)(?:</strong>| earned)").captures(body).and_then(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)));
            // each badge: <span class="title-badge[ rare]" title="…"><span class="ico">🥇</span>Name [<b>x3</b>][<span class="tb-rare">Rare</span>]</span>
            // only the earned badges: the rest of the panel lists every title by category
            let earned = between(body, r#"<div class="titles">"#, &[r#"<div class="kick">"#]).unwrap_or(body);
            out.titles = earned
                .split(r#"<span class="title-badge"#)
                .skip(1)
                .map(|chunk| {
                    let head = chunk.split('>').next().unwrap_or("");
                    let inner = chunk.split_once('>').map(|(_, r)| r).unwrap_or("");
                    let inner = regex!(r#"<span class="tb-rare">[^<]*</span>"#).replace(inner, "");
                    let icon = regex!(r#"<span class="ico">(.*?)</span>"#).captures(&inner).map(|i| text(&i[1])).unwrap_or_default();
                    // the badge ends at its own closing tag, once the icon and Rare spans inside it are gone
                    let rest = regex!(r#"<span class="ico">.*?</span>"#).replace(&inner, "");
                    let rest = text(rest.split("</span>").next().unwrap_or(""));
                    TitleBadge {
                        icon,
                        name: regex!(r"\s*x\d+\s*$").replace(&rest, "").trim().to_string(),
                        about: regex!(r#"title="([^"]*)""#).captures(head).map(|t| text(&t[1])).unwrap_or_default(),
                        rare: head.starts_with(" rare"),
                        times: regex!(r"x(\d+)\s*$").captures(&rest).and_then(|t| t[1].parse().ok()),
                    }
                })
                .collect();
            // just the closest few: the every-title-by-category list follows in a <details> block
            out.closest = between(body, r#"<div class="kick">Closest to unlock</div>"#, &["<details", r#"<div class="kick">"#])
                .map(|q| {
                    regex!(r#"(?s)<div class="quest">.*?<span class="quest-n">((?:<span class="ico">.*?</span>)?[^<]*)</span><span class="quest-c">([\d,]+)<small>/([\d,]+)</small></span>.*?<div class="quest-d">(.*?)</div>"#)
                        .captures_iter(q)
                        .filter_map(|c| {
                            let icon = regex!(r#"<span class="ico">(.*?)</span>"#).captures(&c[1]).map(|i| text(&i[1])).unwrap_or_default();
                            let name = text(&regex!(r#"<span class="ico">.*?</span>"#).replace(&c[1], ""));
                            let n = |x: &str| x.replace(',', "").parse().ok();
                            Some(Quest { icon, name, have: n(&c[2])?, need: n(&c[3])?, about: text(&c[4]) })
                        })
                        .take(4)
                        .collect()
                })
                .unwrap_or_default();
            out.groups = parse_title_groups(body);
            continue;
        }
        let stats: Vec<(String, String, String)> = regex!(r#"<div class="stat-v ?([^"]*)">([^<]*)</div><div class="stat-k">([^<]*)</div>"#)
            .captures_iter(body)
            .map(|c| (text(&c[3]), text(&c[2]), c[1].trim().to_string()))
            .collect();
        if stats.is_empty() {
            continue;
        }
        let form = regex!(r#"<i class="f([wl])">"#).captures_iter(body).map(|c| &c[1] == "w").collect();
        out.panels.push(Panel { title, stats, form });
    }
    out
}

/// The Titles panel's every-title list: `<details class="qmore">` per category, each with its quests.
fn parse_title_groups(body: &str) -> Vec<TitleGroup> {
    let Some(all) = body.find("qcats-all").map(|i| &body[i..]) else { return vec![] };
    all.split(r#"<details class="qmore">"#)
        .skip(1)
        .filter_map(|cat| {
            let name = regex!(r#"<span class="qcat-n">(.*?)</span>"#).captures(cat).map(|c| text(&c[1]))?;
            let earned = regex!(r#"<span class="qcat-c">\s*(\d+) of (\d+)"#)
                .captures(cat)
                .and_then(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)));
            let about = regex!(r#"(?s)<p class="qcat-b">(.*?)</p>"#).captures(cat).map(|c| text(&c[1])).unwrap_or_default();
            // each quest runs from its opening tag to the next one's (`quests`, the list itself, doesn't match)
            let starts: Vec<_> = regex!(r#"<div class="quest(?: ([^"]*))?">"#)
                .captures_iter(cat)
                .map(|c| (c.get(0).unwrap().start(), c.get(1).map_or("", |m| m.as_str())))
                .collect();
            let titles = starts
                .iter()
                .enumerate()
                .map(|(i, &(at, class))| parse_title(class, &cat[at..starts.get(i + 1).map_or(cat.len(), |n| n.0)]))
                .collect();
            Some(TitleGroup { name, about, earned, titles })
        })
        .collect()
}

fn parse_title(class: &str, q: &str) -> Title {
    let classes: Vec<&str> = class.split_whitespace().collect();
    let kind = if classes.contains(&"qlad") {
        TitleKind::Ladder
    } else if classes.contains(&"qcrown") {
        TitleKind::Crown
    } else if classes.contains(&"qring") {
        TitleKind::Ring
    } else {
        TitleKind::Plain
    };
    let head = regex!(r#"(?s)<span class="quest-n">(.*?)</span><span class="quest-c">(.*?)</span>"#).captures(q);
    let head_n = head.as_ref().map_or("", |c| c.get(1).unwrap().as_str());
    let head_c = head.as_ref().map_or("", |c| c.get(2).unwrap().as_str());
    let icon = regex!(r#"<span class="ico"[^>]*>(.*?)</span>"#).captures(head_n).map(|i| text(&i[1])).unwrap_or_default();
    let name = text(&regex!(r#"<span class="ico"[^>]*>.*?</span>"#).replace(head_n, ""));
    let about = regex!(r#"(?s)<(?:div|p) class="quest-d">(.*?)</(?:div|p)>"#).captures(q).map(|c| text(&c[1])).unwrap_or_default();
    let steps: Vec<TitleStep> = match kind {
        TitleKind::Ladder => regex!(r#"(?s)<div class="lrung( is-got)?">.*?<span class="lnum">(.*?)</span><span class="lname">(.*?)</span><span class="lstate">(.*?)</span>"#)
            .captures_iter(q)
            .map(|c| TitleStep { label: text(&c[2]), name: text(&c[3]), earned: c.get(1).is_some(), progress: have_need(&text(&c[4])) })
            .collect(),
        TitleKind::Ring => regex!(r#"(?s)<span class="ehex[^"]*?( is-got)?"><img[^>]*><span class="ehex-c">(.*?)</span></span><span class="ecell-n[^"]*">(.*?)</span><span class="sr-only">(.*?)</span>"#)
            .captures_iter(q)
            .map(|c| TitleStep {
                label: text(&c[3]),
                // "EARTH MASTER 1 of 2" / "GRASS MASTER earned"
                name: regex!(r"\s+(?:\d+ of \d+|earned)$").replace(&text(&c[4]), "").into_owned(),
                earned: c.get(1).is_some(),
                progress: have_need(&text(&c[2])),
            })
            .collect(),
        _ => vec![],
    };
    let status = text(head_c);
    let bar = regex!(r#"<span class="quest-c">([\d,]+)<small>/([\d,]+)</small>"#)
        .captures(q)
        .and_then(|c| Some((c[1].replace(',', "").parse().ok()?, c[2].replace(',', "").parse().ok()?)));
    let progress = match kind {
        TitleKind::Ladder => steps.iter().find(|s| !s.earned).and_then(|s| s.progress),
        _ => bar,
    };
    let earned = match kind {
        TitleKind::Ladder | TitleKind::Ring => !steps.is_empty() && steps.iter().all(|s| s.earned),
        _ => classes.contains(&"is-earned"),
    };
    let holders = regex!(r#"(?s)<p class="qcrown-h">(.*?)</p>"#)
        .captures(q)
        .map(|h| regex!(r"(?s)<a [^>]*>(.*?)</a>").captures_iter(&h[1]).map(|a| text(&a[1])).collect())
        .unwrap_or_default();
    Title { kind, icon, name, about, earned, progress, status, steps, holders }
}

/// "7/9" as (7, 9)
fn have_need(s: &str) -> Option<(u64, u64)> {
    let c = regex!(r"^([\d,]+)\s*/\s*([\d,]+)$").captures(s.trim())?;
    Some((c[1].replace(',', "").parse().ok()?, c[2].replace(',', "").parse().ok()?))
}

// --- your pet (/pet) and your Hall (/hall), signed in ---

/// Your pet as /pet shows it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Pet {
    pub name: String,
    /// its path, Potato to Mythic: (stage, done, now)
    pub path: Vec<(String, bool, bool)>,
    /// "Hard Skin: Defense +10%"
    pub passives: Vec<String>,
    /// recent growth: (growth gained, what for), newest first
    pub log: Vec<(Option<i32>, String)>,
}

pub fn parse_pet(page: &str) -> Option<Pet> {
    let name = regex!(r#"(?s)<h2 class="pt-name"[^>]*>(.*?)</h2>"#).captures(page).map(|c| text(&c[1]))?;
    let path_html = between(page, r#"<ol class="pt-path""#, &["</ol>"]).unwrap_or("");
    let path = regex!(r#"(?s)<li class="([^"]*)"[^>]*>(.*?)</li>"#)
        .captures_iter(path_html)
        .map(|c| {
            // "Potato, Tier D, Done": the stage is before the first comma
            let label = regex!(r#"<span class="sr-only">([^<,]*)"#).captures(&c[2]).map(|l| text(&l[1])).unwrap_or_default();
            (label, c[1].contains("is-done"), c[1].contains("is-now"))
        })
        .collect();
    let passives = regex!(r#"(?s)<li class="pt-pass"[^>]*>(.*?)</li>"#)
        .captures_iter(page)
        .map(|c| squash(&regex!(r#"<span class="pt-passk">[^<]*</span>"#).replace(&c[1], "")))
        .collect();
    let log = regex!(r#"(?s)<ul class="pt-log-l"[^>]*>(.*?)</ul>"#)
        .captures(page)
        .map(|l| {
            regex!(r#"(?s)<li[^>]*>(.*?)</li>"#)
                .captures_iter(&l[1])
                .map(|c| {
                    let gain = regex!(r"<b>([+\-]?\d+)</b>").captures(&c[1]).and_then(|g| g[1].parse().ok());
                    let what = regex!(r#"<span class="pt-lg-w">(.*?)</span>"#).captures(&c[1]).map(|w| text(&w[1])).unwrap_or_default();
                    (gain, what)
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Pet { name, path, passives, log })
}

/// Your Hall: every pal your pets have become, by tier.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Hall {
    pub found: u32,
    pub total: u32,
    /// (tier, stage, found, of)
    pub tiers: Vec<(String, String, u32, u32)>,
    /// (pal, slug, tier, found on YYYY-MM-DD), in the page's order
    pub pals: Vec<(String, String, String, String)>,
}

pub fn parse_hall(page: &str) -> Option<Hall> {
    let sum = regex!(r"You have found <b>(\d+)</b> of (\d+)").captures(page)?;
    let mut hall = Hall { found: sum[1].parse().ok()?, total: sum[2].parse().ok()?, ..Default::default() };
    for part in page.split(r#"<h2 class="hl-th">"#).skip(1) {
        let tier = regex!(r#"<span class="hl-tn">Tier (\w+)</span>"#).captures(part).map(|c| c[1].to_string()).unwrap_or_default();
        let stage = regex!(r#"<span class="hl-ts">([^<]*)</span>"#).captures(part).map(|c| text(&c[1])).unwrap_or_default();
        if let Some(c) = regex!(r#"<span aria-hidden="true">(\d+) of (\d+)</span>"#).captures(part) {
            hall.tiers.push((tier.clone(), stage, c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0)));
        }
        let grid = part.split("</h2>").nth(1).unwrap_or("");
        for c in regex!(
            r#"(?s)<li class="hl-t is-found">.*?/img/pals/([a-z0-9-]+)\.webp.*?<span class="hl-n">(.*?)</span>.*?<time datetime="([\d-]+)""#
        )
        .captures_iter(grid)
        {
            hall.pals.push((text(&c[2]), c[1].to_string(), tier.clone(), c[3].to_string()));
        }
    }
    Some(hall)
}

/// Your pet and Hall pages, with the session cookie. None for a page the site didn't show (signed out).
pub fn pet_and_hall(cookie: &str) -> Result<(Option<Pet>, Option<Hall>)> {
    let pet = parse_pet(&fetch_once(&format!("{BASE}/pet"), Some(cookie))?);
    std::thread::sleep(Duration::from_millis(700));
    let hall = parse_hall(&fetch_once(&format!("{BASE}/hall"), Some(cookie))?);
    Ok((pet, hall))
}

/// A page of your picks, with the session cookie. Ok(None) when the site didn't show them (signed out).
pub fn picks(user_key: &str, page: u32, cookie: &str) -> Result<Option<(PicksPage, Option<u64>)>> {
    let body = fetch_once(&format!("{BASE}/u/{user_key}?bp={page}"), Some(cookie))?;
    Ok(parse_picks(&body).map(|p| (p, parse_balance(&body))))
}

/// Your picks panel (the live state's `pick.html`, which only comes signed in): the pool while picks are open and your
/// last pick's result (`pool::parse_panel`). None when the state has no panel for this session. One GET, no retries.
pub fn pick_panel(cookie: &str) -> Result<Option<String>> {
    let v: serde_json::Value =
        serde_json::from_str(&fetch_once(STATE_URL, Some(cookie))?).map_err(|e| Error::Parse(format!("the live state: {e}")))?;
    Ok(v["pick"]["html"].as_str().map(str::to_string))
}

/// Kick's channel address for a name: lower case, underscores as dashes. None for anything that isn't a Kick name.
pub fn kick_slug(name: &str) -> Option<String> {
    let slug: String = name.trim().to_ascii_lowercase().replace('_', "-");
    (!slug.is_empty() && slug.len() <= 40 && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(slug)
}

/// The profile picture's address in Kick's channel API reply. None when they haven't set one.
pub fn parse_kick_pic(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let url = v.get("user")?.get("profile_pic")?.as_str()?;
    url.starts_with("https://").then(|| url.to_string())
}

/// A Kick user's profile picture (public, no sign-in). Ok(None) when they have none or there's no such channel.
pub fn kick_pic(name: &str) -> Result<Option<Vec<u8>>> {
    let Some(slug) = kick_slug(name) else { return Ok(None) };
    let body = match fetch_once(&format!("https://kick.com/api/v2/channels/{slug}"), None) {
        Ok(b) => b,
        Err(Error::Http(404)) => return Ok(None),
        Err(e) => return Err(e),
    };
    parse_kick_pic(&body).map(|url| fetch_bytes(&url)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/pages/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// A queue slot still waiting for an opponent has null names; a broken recent entry is skipped. Neither stops the
    /// state being read (both did once: Augur showed "can't reach PalDuels").
    #[test]
    fn live_state_with_gaps() {
        let mut v: serde_json::Value = serde_json::from_str(&page("state-leaflit-wumpo.json")).unwrap();
        v["queue"] = serde_json::json!([
            { "pos": 1, "home": "player-01", "away": "player-02", "note": "waiting for the streamer to start it" },
            { "pos": 2, "home": null, "away": null, "note": "1 chatter waiting for any opponent" }
        ]);
        v["recent"].as_array_mut().unwrap().push(serde_json::json!({ "id": null, "home": null }));
        v["title"] = serde_json::Value::Null;
        let s: State = serde_json::from_value(v).unwrap();
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.queue.iter().filter(|q| q.matched()).map(|q| q.home.as_str()).collect::<Vec<_>>(), ["player-01"]);
        assert!(s.recent.iter().all(|r| r.id > 0), "the broken recent entry is skipped");
        assert_eq!(s.title, "");
    }

    #[test]
    fn live_state() {
        let s: State = serde_json::from_str(&page("state-leaflit-wumpo.json")).unwrap();
        let (h, a) = (s.home.clone().unwrap(), s.away.clone().unwrap());
        assert_eq!((h.pal.as_str(), a.pal.as_str()), ("Leaflit Slimey", "Wumpo"));
        assert!(s.picks_open());
        let hud = s.hud.unwrap();
        let stats = parse_stats(&hud);
        assert_eq!(stats["away"]["HP"], StatLine { iv: Some(46.0), base: Some(140.0), lv70: Some(8705.0) });
        assert_eq!(stats["home"]["HP"].lv70, None, "home stats are hidden until the bell");
        let tale = parse_tale(&hud);
        assert_eq!(tale.species_records(), [[57.0, 99.0], [7.0, 8.0]]);
        assert_eq!(tale.type_edge, "no type edge either way");
        let ranks = parse_pal_ranks(s.arena.as_deref().unwrap());
        assert_eq!(ranks["home"], PalRank { tier: "C".into(), rank: 154, of: 357, power: 55 });
        assert_eq!(ranks["away"], PalRank { tier: "B".into(), rank: 98, of: 357, power: 65 }, "each card's own rank, not a past duel's");
        let skills = parse_skills(&s.skills.unwrap());
        assert_eq!(skills["home"].len(), 8);
        assert!(skills["away"].iter().any(|m| m.name == "Diamond Rain" && m.power == 600.0 && m.el == "ice"));
    }

    #[test]
    fn finished_duel() {
        let d = parse_duel(&page("duel-4702.html"));
        assert_eq!(d.winner.as_deref(), Some("home"));
        assert_eq!((d.home_pal.as_deref(), d.away_pal.as_deref()), (Some("Chillet Lux"), Some("Chikipi Ryu")));
        assert_eq!(d.ko.as_deref(), Some("0:31"));
        assert_eq!(d.hits.len(), 24);
        assert_eq!(d.winner_hp_left, Some(11));
        assert_eq!(d.fought_at.as_deref(), Some("2026-11-11T21:10:58Z"), "the fight's time, not the Frost Fest banner's date");
    }

    /// The winner untouched: the site puts "PERFECT" before the K.O. time. Missing it left the K.O. unknown, so the
    /// fight's time call was never scored.
    #[test]
    fn a_perfect_ko_still_has_its_time() {
        let d = parse_duel(&page("duel-perfect.html"));
        assert_eq!(d.ko.as_deref(), Some("0:06"));
        assert_eq!((d.winner.as_deref(), d.winner_hp_left), (Some("home"), Some(100)));
    }

    #[test]
    fn species_page() {
        let sp = parse_species(&page("pal-bushi-noct.html"), "bushi-noct");
        assert_eq!(sp.pal, "Bushi Noct");
        assert_eq!(sp.types, ["fire", "dark"]);
        assert_eq!((sp.base_hp, sp.base_atk, sp.base_def), (Some(80), Some(130), Some(80)));
        assert_eq!(sp.moves.len(), 8);
        assert!(sp.moves.iter().any(|m| m.name == "Dark Whisp" && m.power == 600.0), "the strongest move is included");
        assert!(!duel_rows(&page("pal-bushi-noct.html")).is_empty());
    }

    #[test]
    fn rivalry_page() {
        let r = parse_rivalry(&page("vs-player-09-player-49.html"));
        assert_eq!(r.summary, "player-09 leads player-49 8–3. 11 meetings, the first on Wed, Oct 28.", "no space before a full stop");
        assert_eq!(r.since.as_deref(), Some("2026-10-28"));
        assert_eq!(r.owners.len(), 2);
        assert!(r.meetings.len() >= 10);
    }

    #[test]
    fn player_box() {
        let pals = parse_roster(&page("user-trongateslegacy.html"));
        assert_eq!(pals.len(), 12);
        let nyafia = pals.iter().find(|p| p.pal == "Nyafia Primo").unwrap();
        assert_eq!(nyafia.stats["HP"], (7518.0, 89.0));
        assert_eq!(nyafia.rerolls, 0);
        assert!(pals.iter().all(|p| p.id.is_none()), "someone else's box: no reroll ids");
    }

    /// Your own box, signed in: every pal (each card is followed by its reroll panel, a section of its own) with
    /// its id.
    #[test]
    fn own_box_has_reroll_ids() {
        let pals = parse_roster(&page("own-box.html"));
        assert_eq!(pals.iter().map(|p| p.pal.as_str()).collect::<Vec<_>>(), ["Broncherry Aqua", "Nyafia Primo"]);
        assert_eq!(pals[0].id.as_deref(), Some("00000000-0000-4000-8000-000000000002"));
        assert_eq!((pals[0].tier.as_str(), pals[0].power), ("B", Some(60)));
        assert_eq!(pals[0].stats["ATK"].1, 26.0);
    }

    #[test]
    fn reroll_panel_before_a_roll() {
        let p = parse_reroll_panel(&page("reroll-panel.json")).unwrap();
        assert_eq!(p.rolls, [("Your IVs now".to_string(), [72.0, 56.0, 25.0])]);
        assert_eq!(p.price(), Some(250));
        let roll = &p.forms[0];
        assert_eq!((roll.action.as_str(), roll.op(), roll.label.as_str()), ("/reroll", "roll", "Roll for 250 credits"));
        assert_eq!(roll.field("pal"), Some("00000000-0000-4000-8000-000000000001"));
        assert!(p.note.contains("price doubles"));
        assert!(!(p.busy || p.sync || p.wait || p.done));
    }

    /// A maxed stat is marked up differently (made up from the site's look: extra classes, a note inside the
    /// number); it still reads as 100, and a die that can't be read at all is NaN, never 0.
    #[test]
    fn reroll_panel_with_a_maxed_stat() {
        let p = parse_reroll_panel(&page("reroll-maxed.json")).unwrap();
        assert_eq!(p.rolls, [("Your IVs now".to_string(), [72.0, 100.0, 25.0])]);
        assert!(p.note.starts_with("Careful: ATK is already 100"));

        let html = r#"<ul class="rr-dice"><li class="rr-die"><span class="rr-die-k">HP</span><b class="rr-die-v">MAX</b></li><li class="rr-die"><span class="rr-die-k">ATK</span><b class="rr-die-v">?</b></li><li class="rr-die"><span class="rr-die-k">DEF</span><b class="rr-die-v">MAX to 61</b></li></ul>"#;
        let odd = parse_reroll_panel(&serde_json::json!({ "html": html }).to_string()).unwrap();
        let [(_, had), (_, now)] = &odd.rolls[..] else { panic!("a moved die makes two rolls: {:?}", odd.rolls) };
        assert_eq!((had[0], had[2], now[0], now[2]), (100.0, 100.0, 100.0, 61.0));
        assert!(had[1].is_nan() && now[1].is_nan(), "an unreadable die isn't a 0");
    }

    /// A real reroll, step by step (one pal's, its id made up): the dice spinning, the new roll against the old with the
    /// site's keep and stay, saving the choice, and kept, at the doubled price.
    #[test]
    fn reroll_panel_through_a_roll() {
        let rolling = parse_reroll_panel(&page("reroll-rolling.json")).unwrap();
        assert!(rolling.busy && rolling.rolls.is_empty() && rolling.forms.is_empty(), "spinning dice aren't a roll yet");
        assert_eq!(rolling.state, "Rolling your IVs…");

        let reveal = parse_reroll_panel(&page("reroll-reveal.json")).unwrap();
        assert_eq!(reveal.rolls, [("Your IVs now".to_string(), [11.0, 31.0, 14.0]), ("Your new roll".to_string(), [28.0, 92.0, 95.0])]);
        assert_eq!(
            reveal.forms.iter().map(|f| (f.op(), f.label.as_str())).collect::<Vec<_>>(),
            [("keep", "Keep new"), ("stay", "Stay with old")]
        );
        assert_eq!(reveal.forms[0].field("roll"), Some("544a91438feda0d747e797cb7242f1b1"), "the choice names the roll it's for");
        assert_eq!(reveal.verdict, "Better overall, +159 ALL THREE UP");
        assert!(reveal.note.contains("15 minutes"), "there's a time limit: {}", reveal.note);
        assert!(!(reveal.busy || reveal.sync || reveal.wait) && reveal.price().is_none());

        let saving = parse_reroll_panel(&page("reroll-saving.json")).unwrap();
        assert!(saving.busy && saving.rolls.is_empty() && saving.state.starts_with("Saving your choice"));

        let kept = parse_reroll_panel(&page("reroll-kept.json")).unwrap();
        assert!(kept.sync && kept.state.starts_with("Kept!"));
        assert_eq!(kept.rolls, [(kept.state.clone(), [28.0, 92.0, 95.0])]);
        assert_eq!(kept.price(), Some(500), "the price doubles");

        assert!(parse_reroll_panel(r#"{"ok": false, "said": "Not enough credits"}"#)
            .unwrap_err()
            .to_string()
            .contains("Not enough credits"));
        // a form posting anywhere but the site's own /reroll isn't sent (checked before any request)
        let elsewhere = RerollForm { action: "https://example.com/steal".into(), ..reveal.forms[0].clone() };
        assert!(reroll_send(&elsewhere, "session=x").unwrap_err().to_string().contains("won't send"));
    }

    /// The live HUD carries the same "who's ahead" chart as a duel's page: its hits, and how far the fight has got.
    #[test]
    fn reads_the_fight_on_from_the_hud() {
        let page = page("duel-4702.html");
        let f = parse_live_fight(&page).expect("the chart");
        assert_eq!(f.hits, parse_duel(&page).hits);
        assert!(!f.hits.is_empty() && f.secs >= f.hits.iter().map(|h| h.t).max().unwrap(), "{} hits, {}s", f.hits.len(), f.secs);
        assert_eq!(parse_live_fight(r#"<div class="lp-hud">picks open</div>"#), None, "before the bell there's no chart");
    }

    /// Straight after the K.O. ("Last duel") the HUD already says who won, though the recent list doesn't yet.
    #[test]
    fn reads_the_fight_just_finished_from_the_hud() {
        let f = parse_finished(&page("hud-done.html")).expect("a finished bout");
        assert_eq!(
            f,
            Finished {
                home_owner: "player-01".into(),
                away_owner: "player-02".into(),
                home_pal: "Turtacle Terra".into(),
                away_pal: "Souffline".into(),
                winner: "away".into(),
                ko: Some("0:12".into()),
                winner_hp_left: Some(70),
            }
        );
        let fighting = page("hud-done.html").replace(r#"<div class="bc is-done""#, r#"<div class="bc""#);
        assert_eq!(parse_finished(&fighting), None, "a fight still on has no result");
        assert_eq!(parse_finished(&page("duel-4702.html")), None);
        let q = |home: &str, away: &str| QueueItem { home: home.into(), away: away.into(), ..Default::default() };
        let state = State {
            hud: Some(page("hud-done.html")),
            queue: vec![q("player-01", "player-02"), q("player-03", "player-04")],
            ..Default::default()
        };
        let next: Vec<_> = state.upcoming().into_iter().map(|q| q.home).collect();
        assert_eq!(next, ["player-03"], "the fight just finished isn't up next");
    }

    #[test]
    fn picks_pages() {
        let p = parse_picks(&page("picks-page-1.html")).unwrap();
        assert_eq!((p.page, p.pages, p.total, p.picks.len()), (1, 3, 13, 5));
        let newest = &p.picks[0];
        assert_eq!((newest.seq, newest.duel_id, newest.backed.as_str()), (13, Some(9020), "home"));
        assert_eq!((newest.stake, newest.result, newest.winner.as_deref()), (500, Some(277), Some("home")));
        assert_eq!((newest.home_pal.as_str(), newest.away_owner.as_str(), newest.ago.as_str()), ("Lamball", "player-66", "5h ago"));
        assert_eq!((p.picks[1].backed.as_str(), p.picks[1].result), ("away", Some(-5000)));
        assert_eq!(p.picks[4].seq, 9);
        assert_eq!(parse_balance(&page("picks-page-1.html")), Some(248_000));
        let oldest = parse_picks(&page("picks-page-3.html")).unwrap();
        assert_eq!(oldest.picks.iter().map(|p| p.seq).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(oldest.picks.iter().all(|p| p.duel_id.is_none()), "older rows have no duel link");
        assert!(parse_picks(&page("user-trongateslegacy.html")).is_none(), "signed out, the profile has no picks list");
    }

    #[test]
    fn signed_in_profile() {
        let a = parse_account(&page("picks-page-1.html"));
        assert_eq!(a.balance, Some(248_120));
        let titles: Vec<&str> = a.panels.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["Duel record", "Predictions", "Chaos & spending"]);
        let pred = &a.panels[1];
        assert_eq!(pred.stats[4], ("Net".into(), "+4,310".into(), "good".into()));
        assert_eq!(pred.form.len(), 10);
        assert_eq!(a.titles_earned, Some((16, 52)));
        assert_eq!(a.titles.len(), 16);
        assert!(a.titles[0].rare && a.titles[0].name == "Tournament champion" && a.titles[0].icon == "🥇");
        assert_eq!((a.titles[2].name.as_str(), a.titles[2].times), ("Kingslayer", Some(3)));
        assert_eq!(a.titles[1].about, "Won with every element");
        assert!(a.titles.iter().all(|t| !t.name.contains("Closest") && t.name.len() < 30), "{:?}", a.titles);
        let closest: Vec<_> = a.closest.iter().map(|q| (q.icon.as_str(), q.name.as_str(), q.have, q.need)).collect();
        assert_eq!(closest[..2], [("🎯", "BIG CALL", 8_250, 10_000), ("🐾", "BEAST MASTER", 2, 3)]);
        assert_eq!(closest.len(), 4, "just the closest, not the every-title list after them");
        assert_eq!(a.closest[1].about, "Owns three or more beast pals");
        // every title, by category
        let groups: Vec<_> = a.groups.iter().map(|g| (g.name.as_str(), g.earned)).collect();
        assert_eq!(groups[0], ("In the pit", Some((2, 9))));
        assert_eq!(groups.len(), 7);
        assert_eq!(a.groups[0].about, "Send your pal in and win fights.");
        let count = |g: &TitleGroup| g.titles.iter().map(|t| t.steps.len().max(1)).sum::<usize>() as u32;
        assert!(a.groups.iter().all(|g| Some(count(g)) == g.earned.map(|e| e.1)), "each title counted once");
        assert_eq!(a.groups.iter().map(count).sum::<u32>(), 52);
        let find = |n: &str| a.groups.iter().flat_map(|g| &g.titles).find(|t| t.name == n).unwrap_or_else(|| panic!("no {n}"));
        let duels = find("Duels fought");
        assert_eq!((duels.kind, duels.earned, duels.status.as_str(), duels.steps.len()), (TitleKind::Ladder, true, "Complete", 2));
        assert_eq!((duels.steps[1].label.as_str(), duels.steps[1].name.as_str()), ("II", "PIT REGULAR"));
        let eggs = find("Eggs hatched");
        assert_eq!(
            (eggs.earned, eggs.progress, eggs.steps[0].earned, eggs.steps[1].progress),
            (false, Some((38, 50)), true, Some((38, 50)))
        );
        let top_dog = find("TOP DOG");
        assert_eq!((top_dog.kind, top_dog.icon.as_str(), top_dog.status.as_str()), (TitleKind::Crown, "♛", "1 holder"));
        assert_eq!((top_dog.about.as_str(), top_dog.holders.clone()), ("Most duel wins on the channel", vec!["player-44".to_string()]));
        assert!(find("UNLUCKIEST").holders.is_empty());
        let kingslayer = find("KINGSLAYER");
        assert_eq!(
            (kingslayer.kind, kingslayer.earned, kingslayer.icon.as_str(), kingslayer.progress),
            (TitleKind::Plain, true, "🗡", None)
        );
        assert_eq!(kingslayer.about, "Three or more wins over the channel's top duellist");
        let champ = find("CHAMPION");
        assert_eq!((champ.earned, champ.status.as_str(), champ.progress), (false, "Locked", None));
        let grinder = find("GRINDER");
        assert_eq!((grinder.earned, grinder.progress), (false, Some((312, 400))));
        let ring = find("Element masters");
        assert_eq!((ring.kind, ring.status.as_str(), ring.steps.len(), ring.earned), (TitleKind::Ring, "2 of 9 titles", 9, false));
        let ground = &ring.steps[0];
        assert_eq!(
            (ground.label.as_str(), ground.name.as_str(), ground.earned, ground.progress),
            ("Ground", "EARTH MASTER", false, Some((1, 2)))
        );
        assert_eq!((ring.steps[7].name.as_str(), ring.steps[7].earned, ring.steps[7].progress), ("GRASS MASTER", true, None));
        // the saved public profile has the same list, in the site's own spacing
        let public = parse_account(&page("user-trongateslegacy.html"));
        assert_eq!(public.groups.len(), 7);
        assert_eq!(public.groups.iter().map(count).sum::<u32>(), 52);
        assert!(public.groups.iter().all(|g| Some(count(g)) == g.earned.map(|e| e.1) && !g.about.is_empty()));
        // saved before categories were read, a profile still loads
        let old: AccountPage = serde_json::from_str(r#"{"balance":1,"panels":[],"titles_earned":[1,52],"titles":[]}"#).unwrap();
        assert!(old.groups.is_empty() && old.closest.is_empty());
        assert_eq!(public.balance, None, "signed out, there's no balance");
    }

    #[test]
    fn pet_page() {
        let p = parse_pet(&page("pet.html")).unwrap();
        assert_eq!(p.name, "Lamball Cryst");
        assert_eq!(p.path.len(), 7);
        assert_eq!(p.path.iter().find(|s| s.2).map(|s| s.0.as_str()), Some("Elder"), "the stage it's at now");
        assert_eq!(p.path.iter().filter(|s| s.1).count(), 3);
        assert_eq!(p.passives, ["Hard Skin: Defense +10%", "Swift: Speed +30%"]);
        assert_eq!(p.log[0], (Some(3), "Raid: night won, 2h ago".into()));
        assert_eq!(p.log[2], (None, "Your pick: lost, 3h ago".into()));
        assert!(parse_pet(&page("user-trongateslegacy.html")).is_none());
    }

    #[test]
    fn hall_page() {
        let h = parse_hall(&page("hall.html")).unwrap();
        assert_eq!((h.found, h.total, h.tiers.len()), (4, 356, 5));
        assert_eq!(h.tiers[0], ("D".into(), "Potato stage".into(), 2, 107));
        assert_eq!(h.pals.len(), 4);
        assert_eq!(h.pals[3], ("Rushoar".into(), "rushoar".into(), "B".into(), "2026-11-01".into()));
    }

    #[test]
    fn kick_pictures() {
        assert_eq!(kick_slug(" Some_Player42 ").as_deref(), Some("some-player42"));
        assert_eq!(kick_slug("no/such"), None);
        assert_eq!(kick_slug(""), None);
        let body = r#"{"id":1,"slug":"some-player42","user":{"id":2,"username":"Some_Player42","profile_pic":"https://files.kick.com/images/user/2/profile_image/conversion/made-up-fullsize.webp"}}"#;
        assert_eq!(
            parse_kick_pic(body).as_deref(),
            Some("https://files.kick.com/images/user/2/profile_image/conversion/made-up-fullsize.webp")
        );
        assert_eq!(parse_kick_pic(r#"{"user":{"profile_pic":null}}"#), None);
        assert_eq!(parse_kick_pic("<html>blocked</html>"), None);
    }

    /// The fight about to start is next up until its pals are on screen, then the one after it is.
    #[test]
    fn next_up_is_the_fight_about_to_start() {
        let mut s: State = serde_json::from_str(&page("state-leaflit-wumpo.json")).unwrap();
        let (h, a) = (s.home.clone().unwrap(), s.away.clone().unwrap());
        let q = |pos, home: &str, away: &str| QueueItem { pos, home: home.into(), away: away.into() };
        s.queue = vec![q(0, &h.actor, &a.actor), q(1, "player-31", "player-32"), q(2, "", "")];
        assert_eq!(s.upcoming().iter().map(|x| x.home.as_str()).collect::<Vec<_>>(), ["player-31"], "the fight on screen isn't next");
        s.home = None;
        s.away = None;
        assert_eq!(s.upcoming()[0].home, h.actor, "before its pals load, the fight about to start is next up");
    }
}
