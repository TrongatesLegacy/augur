//! Whether each of Augur's palduels.com readers still understands its page. A reader that gets nothing from a page
//! with content on it (duel links, pal links, a signed-in header) says so here instead of passing on an empty list,
//! which a call or the You tab would take for "nothing there". On 27 December 2026 the site redesigned its pal,
//! player and profile pages, and calls went without their pal head-to-head and box stats for days with no warning.
//!
//! The record is kept in memory, per run of Augur: each reader's latest outcome, when it last read its page and when
//! it stopped. The app warns while any is unrecognised, and `check` (the daily site check, `augur site-check`) reads
//! one page of each kind so a change shows the day it happens.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::site;

/// A page Augur reads, and what it reads it for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reader {
    LiveState,
    DuelPage,
    Rivalry,
    PalDuels,
    Species,
    SpeciesList,
    PlayerBox,
    OwnBox,
    Picks,
    Profile,
    Titles,
    Pet,
    Hall,
    RerollPanel,
}

impl Reader {
    pub const ALL: [Reader; 14] = [
        Reader::LiveState,
        Reader::DuelPage,
        Reader::Rivalry,
        Reader::PalDuels,
        Reader::Species,
        Reader::SpeciesList,
        Reader::PlayerBox,
        Reader::OwnBox,
        Reader::Picks,
        Reader::Profile,
        Reader::Titles,
        Reader::Pet,
        Reader::Hall,
        Reader::RerollPanel,
    ];

    /// The page, as the warning names it.
    pub fn page(self) -> &'static str {
        match self {
            Reader::LiveState => "the live state",
            Reader::DuelPage => "duel pages",
            Reader::Rivalry => "owner rivalry pages",
            Reader::PalDuels => "pal pages' duel lists",
            Reader::Species => "species pages",
            Reader::SpeciesList => "the list of pals",
            Reader::PlayerBox => "players' pal boxes",
            Reader::OwnBox => "your pal box",
            Reader::Picks => "your picks list",
            Reader::Profile => "your profile",
            Reader::Titles => "your titles",
            Reader::Pet => "your pet",
            Reader::Hall => "your Hall",
            Reader::RerollPanel => "the reroll panel",
        }
    }

    /// What goes without while it can't be read.
    pub fn used_for(self) -> &'static str {
        match self {
            Reader::LiveState => "every call",
            Reader::DuelPage => "fight tapes, hidden moves and the backfill",
            Reader::Rivalry => "the owners' head-to-head in calls",
            Reader::PalDuels => "the pals' head-to-head and hidden moves in calls",
            Reader::Species => "new species' stats and moves",
            Reader::SpeciesList => "finding new species",
            Reader::PlayerBox => "stats for a side the site hides until the bell",
            Reader::OwnBox => "You › Pals",
            Reader::Picks => "importing your bets and confirming auto bets",
            Reader::Profile => "the You tab",
            Reader::Titles => "You › Titles",
            Reader::Pet => "the You tab's pet",
            Reader::Hall => "the You tab's Hall",
            Reader::RerollPanel => "rerolling in You › Pals",
        }
    }

    /// Whether only a signed-in read can check it.
    pub fn signed_in(self) -> bool {
        matches!(self, Reader::OwnBox | Reader::Picks | Reader::Profile | Reader::Titles | Reader::Pet | Reader::Hall | Reader::RerollPanel)
    }
}

/// What a reader made of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// it read what it was after
    Read,
    /// the page has nothing for it (a player with no pals): no news either way
    Empty,
    /// the page has content the reader couldn't make out: its layout has changed
    Unrecognised,
}

/// One reader's record this run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub reader: Option<Reader>,
    pub page: String,
    pub used_for: String,
    /// when it last read its page (ms)
    pub ok_at: Option<u64>,
    /// since when it hasn't recognised its page (ms), while it doesn't
    pub broken_since: Option<u64>,
    /// unrecognised reads in a row
    pub misses: u32,
    /// what it made of the latest page
    pub last: Option<Shape>,
}

impl Status {
    pub fn broken(&self) -> bool {
        self.broken_since.is_some()
    }
}

/// Notes what a reader made of a page.
pub fn saw(reader: Reader, shape: Shape) {
    saw_at(reader, shape, now_ms());
}

/// `saw`, at a given time (ms).
pub fn saw_at(reader: Reader, shape: Shape, at: u64) {
    let mut all = record().lock().unwrap_or_else(|e| e.into_inner());
    let s = all.entry(reader).or_insert_with(|| fresh(reader));
    s.last = Some(shape);
    match shape {
        Shape::Read => {
            s.ok_at = Some(at);
            s.broken_since = None;
            s.misses = 0;
        }
        Shape::Empty => {}
        Shape::Unrecognised => {
            s.misses += 1;
            s.broken_since.get_or_insert(at);
        }
    }
}

/// Every reader seen this run, in a steady order.
pub fn statuses() -> Vec<Status> {
    record().lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
}

/// The readers that don't recognise their page.
pub fn broken() -> Vec<Status> {
    statuses().into_iter().filter(Status::broken).collect()
}

/// Whether a reader is known not to recognise its page.
pub fn is_broken(reader: Reader) -> bool {
    record().lock().unwrap_or_else(|e| e.into_inner()).get(&reader).is_some_and(Status::broken)
}

/// What a reader made of its latest page this run.
pub fn last(reader: Reader) -> Option<Shape> {
    record().lock().unwrap_or_else(|e| e.into_inner()).get(&reader).and_then(|s| s.last)
}

/// One reader's part of a site check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checked {
    pub reader: Reader,
    pub shape: Option<Shape>,
    /// what it read ("12 pals"), or why it couldn't be checked
    pub note: String,
}

/// How long the check waits between pages: it's a handful of pages once a day, read one at a time.
pub const CHECK_PACE: Duration = Duration::from_millis(1500);

/// Reads one page of each kind Augur reads and notes what each reader made of it: the live state, the latest duel and
/// its owners' rivalry, its home owner's box, its home pal's species page and duel list, the list of pals, and, with
/// a sign-in, your own profile (picks, box, titles), pet and Hall. Changes nothing on the site.
pub fn check(account: Option<(&str, &str)>) -> Vec<Checked> {
    let mut out = vec![];
    // a shape given is noted here; without one, what the site function noted as it read the page (if it did)
    let mut note = |reader: Reader, shape: Option<Shape>, note: String| {
        let shape = match shape {
            Some(s) => {
                saw(reader, s);
                Some(s)
            }
            None => last(reader),
        };
        out.push(Checked { reader, shape, note });
    };
    let state = match site::State::fetch() {
        Ok(s) => {
            note(Reader::LiveState, Some(Shape::Read), format!("{} recent duels", s.recent.len()));
            Some(s)
        }
        Err(e) => {
            let shape = matches!(e, crate::Error::Parse(_)).then_some(Shape::Unrecognised);
            note(Reader::LiveState, shape, e.to_string());
            None
        }
    };
    let pause = || std::thread::sleep(CHECK_PACE);
    let latest = state.as_ref().and_then(|s| s.recent.iter().map(|r| r.id).max());
    let duel = latest.and_then(|id| {
        pause();
        match site::duel(id) {
            Ok(d) => {
                let shape = site::duel_shape(&d);
                note(Reader::DuelPage, Some(shape), format!("duel #{id}: {} hits", d.hits.len()));
                Some(d)
            }
            Err(e) => {
                note(Reader::DuelPage, None, e.to_string());
                None
            }
        }
    });
    let key = |o: &Option<String>| o.as_deref().map(str::to_lowercase);
    if let Some(d) = &duel {
        if let (Some(h), Some(a)) = (key(&d.home_owner), key(&d.away_owner)) {
            pause();
            match site::owner_rivalry(&h, &a) {
                Ok(r) => note(Reader::Rivalry, None, format!("{} meetings", r.meetings.len())),
                Err(e) => note(Reader::Rivalry, None, e.to_string()),
            }
            pause();
            match site::roster(&h) {
                Ok(b) => note(Reader::PlayerBox, None, format!("{} pals", b.len())),
                Err(e) => note(Reader::PlayerBox, None, e.to_string()),
            }
        }
        if let Some(slug) = d.home_slug.as_deref() {
            pause();
            match site::species(slug) {
                Ok(sp) => note(Reader::Species, None, format!("{}: {} moves", sp.pal, sp.moves.len())),
                Err(e) => note(Reader::Species, None, e.to_string()),
            }
            pause();
            match site::pal_pages(slug, 1) {
                Ok(p) => {
                    note(Reader::PalDuels, None, format!("{} duels on its first page", p.first().map_or(0, |p| site::duel_rows(p).len())))
                }
                Err(e) => note(Reader::PalDuels, None, e.to_string()),
            }
        }
    }
    pause();
    match site::species_slugs() {
        Ok(s) => note(Reader::SpeciesList, None, format!("{} species", s.len())),
        Err(e) => note(Reader::SpeciesList, None, e.to_string()),
    }
    let Some((user, cookie)) = account else {
        for r in Reader::ALL.into_iter().filter(|r| r.signed_in()) {
            note(r, None, "not checked: not signed in".into());
        }
        return out;
    };
    pause();
    match site::fetch_once(&format!("{}/u/{user}?bp=1", site::BASE), Some(cookie)) {
        Ok(page) => {
            let session = site::session_of(&page);
            if session != site::Session::SignedIn {
                for r in Reader::ALL.into_iter().filter(|r| r.signed_in()) {
                    note(r, None, format!("not checked: the site shows you {}", session.words()));
                }
                return out;
            }
            let picks = site::parse_picks(&page);
            note(
                Reader::Picks,
                Some(site::picks_shape(&page, picks.as_ref())),
                picks.map_or("unrecognised".into(), |p| format!("{} of {} picks", p.picks.len(), p.total)),
            );
            let account = site::parse_account(&page);
            note(Reader::Profile, Some(site::account_shape(&account)), format!("{} panels", account.panels.len()));
            note(Reader::Titles, Some(site::titles_shape(&page, &account)), format!("{} groups", account.groups.len()));
            let own = site::parse_roster(&page);
            let shape = site::roster_shape(&page, &own);
            note(
                Reader::OwnBox,
                Some(shape),
                format!("{} pals, {} with a reroll id", own.len(), own.iter().filter(|p| p.id.is_some()).count()),
            );
            // the panel as the site's own page reads it when you open it: a read, not a roll
            if let Some(id) = own.iter().find_map(|p| p.id.as_deref()) {
                pause();
                match site::reroll_panel(id, cookie) {
                    Ok(p) => note(Reader::RerollPanel, Some(Shape::Read), format!("{} rolls shown", p.rolls.len())),
                    Err(crate::Error::Parse(e)) => note(Reader::RerollPanel, Some(Shape::Unrecognised), e),
                    Err(e) => note(Reader::RerollPanel, None, e.to_string()),
                }
            }
        }
        Err(e) => note(Reader::Picks, None, e.to_string()),
    }
    pause();
    match site::pet_and_hall(cookie) {
        Ok((pet, hall)) => {
            note(
                Reader::Pet,
                Some(if pet.is_some() { Shape::Read } else { Shape::Unrecognised }),
                pet.map_or("unrecognised".into(), |p| p.name),
            );
            note(
                Reader::Hall,
                Some(if hall.is_some() { Shape::Read } else { Shape::Unrecognised }),
                hall.map_or("unrecognised".into(), |h| format!("{} of {} found", h.found, h.total)),
            );
        }
        Err(e) => note(Reader::Pet, None, e.to_string()),
    }
    out
}

/// The check as the command line prints it.
pub fn report(checked: &[Checked]) -> String {
    let mut out = vec![];
    for c in checked {
        let mark = match c.shape {
            Some(Shape::Read) => "ok     ",
            Some(Shape::Empty) => "empty  ",
            Some(Shape::Unrecognised) => "CHANGED",
            None => "-      ",
        };
        out.push(format!("{mark} {:24} {}", c.reader.page(), c.note));
    }
    let broken: Vec<&Checked> = checked.iter().filter(|c| c.shape == Some(Shape::Unrecognised)).collect();
    out.push(String::new());
    if broken.is_empty() {
        out.push("Every page checked reads as Augur expects.".into());
    } else {
        for c in broken {
            out.push(format!("palduels.com changed {}. Affected: {}.", c.reader.page(), c.reader.used_for()));
        }
    }
    out.join("\n")
}

// --- the record ---

fn record() -> &'static Mutex<BTreeMap<Reader, Status>> {
    static RECORD: OnceLock<Mutex<BTreeMap<Reader, Status>>> = OnceLock::new();
    RECORD.get_or_init(Default::default)
}

fn fresh(reader: Reader) -> Status {
    Status { reader: Some(reader), page: reader.page().into(), used_for: reader.used_for().into(), ..Default::default() }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_is_broken_until_it_reads_its_page_again() {
        // one reader only: tests share the record
        saw_at(Reader::Hall, Shape::Read, 1);
        assert!(!is_broken(Reader::Hall));
        saw_at(Reader::Hall, Shape::Unrecognised, 2);
        saw_at(Reader::Hall, Shape::Empty, 3);
        saw_at(Reader::Hall, Shape::Unrecognised, 4);
        let s = statuses().into_iter().find(|s| s.reader == Some(Reader::Hall)).unwrap();
        assert_eq!((s.broken_since, s.misses, s.ok_at), (Some(2), 2, Some(1)), "an empty page is no news");
        assert!(broken().iter().any(|s| s.page == "your Hall"));
        saw_at(Reader::Hall, Shape::Read, 5);
        assert!(!is_broken(Reader::Hall));
    }

    #[test]
    fn the_report_says_what_goes_without() {
        let checked = [
            Checked { reader: Reader::LiveState, shape: Some(Shape::Read), note: "5 recent duels".into() },
            Checked { reader: Reader::PalDuels, shape: Some(Shape::Unrecognised), note: "0 duels".into() },
        ];
        let r = report(&checked);
        assert!(r.contains("CHANGED pal pages' duel lists"), "{r}");
        assert!(r.contains("Affected: the pals' head-to-head and hidden moves in calls."), "{r}");
    }
}
