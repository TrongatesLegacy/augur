//! The desktop app: the tray (pick in the menu bar on macOS, a confidence ring on Windows), the popover, the main
//! window, the live sync loop, the background backfill, the bets import and the commands the pages call (Settings ›
//! Sync & data's are in `sync.rs`).

use crate::journal;
use crate::secure;
use crate::settings::{self, AppSettings};
use crate::views::{self, civil_date, BetsView, HistoryView, LastResult, LiveView, ModelView, PlayerView};
use augur_engine::backfill::{self, Progress};
use augur_engine::bets;
use augur_engine::history::{self, Backtest};
use augur_engine::predict::{self, Prediction};
use augur_engine::revisions::{self, Revision, Trigger};
use augur_engine::site::{self, State};
use augur_engine::stake::{self, Stake};
use augur_engine::sync::{DeviceFile, SyncState};
use augur_engine::{autobet, db, learn, model, pool, rusqlite};
use base64::Engine;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_positioner::{Position, WindowExt};

/// Your own box (signed in) and the reroll panels read for it, each with when it was read.
#[derive(Default)]
pub struct OwnBox {
    pub pals: Option<(Instant, Vec<site::BoxPal>)>,
    pub panels: HashMap<String, (Instant, site::RerollPanel)>,
    /// a reroll has changed the box since it was read: read it again when it's next shown
    pub stale: bool,
}

pub struct Shared {
    pub dir: PathBuf,
    pub settings: Mutex<AppSettings>,
    pub live: Mutex<LiveView>,
    pub backfill: Mutex<Progress>,
    /// the picks list import
    pub bets: Mutex<Progress>,
    /// read the picks list now (a result came in, or the developer asked)
    pub bets_now: AtomicBool,
    pub backtest: Mutex<Option<(model::Settings, Backtest)>>,
    /// the model's last self-tuning run
    pub learned: Mutex<Option<learn::Learned>>,
    /// a result just came in (with its fight tape): learn from it now
    pub learn_now: AtomicBool,
    pub rosters: Mutex<HashMap<String, (Instant, Vec<site::BoxPal>)>>,
    /// You › Pals: your own box and each pal's reroll panel, as last read
    pub own: Mutex<OwnBox>,
    pub busy: AtomicBool,
    pub stop: AtomicBool,
    /// Settings › Sync: this computer's state, the other computers last seen, and "sync now"
    pub sync: Mutex<SyncState>,
    pub others: Mutex<Vec<DeviceFile>>,
    pub sync_now: AtomicBool,
    /// a fresh install: the backfill waits (up to 10 minutes) for an import or "start fresh"
    pub setup_wait: AtomicBool,
    /// Settings › Updates
    pub update: Mutex<crate::updates::UpdateView>,
    pub pending: Mutex<crate::updates::Pending>,
    pub tray: Mutex<Option<TrayIcon>>,
    /// where the tray icon is on screen (physical pixels: x, y, width, height), from its last click
    pub tray_rect: Mutex<Option<[f64; 4]>>,
    /// auto betting: what Live shows, armed for this session, Cancel pressed, and Kick's sign-in here
    pub auto: Mutex<crate::autobet::AutoView>,
    pub armed: AtomicBool,
    pub cancel: Mutex<bool>,
    /// the chat is showing on Live (bets are typed); hidden, they're sent by the chat page. And: check now that auto
    /// betting can bet (just armed)
    pub chat_shown: AtomicBool,
    pub auto_check: AtomicBool,
    /// the channel the chat was last pointed at: it's sent somewhere new only when this changes (going by its
    /// address while it loads sent it again and again)
    pub chat_channel: Mutex<String>,
    pub kick: Mutex<crate::autobet::KickLogin>,
    /// the tray menu's Arm auto bet item
    pub arm_item: Mutex<Option<MenuItem<tauri::Wry>>>,
    /// the main window's page zoom, to place the chat on Live
    pub zoom: Mutex<f64>,
    /// the live loop's heartbeat: when it last moved on, and what it was doing then
    pub beat: Mutex<(Instant, String)>,
    /// which live loop is the current one: a stalled one is replaced, and stops once it comes back
    pub loop_gen: AtomicU64,
    /// the stream above the chat, and reading it for hidden stats
    pub stream: Mutex<crate::stream::StreamState>,
}

impl Shared {
    /// Nothing running yet: no tray, nothing armed, the live loop's heartbeat starting now.
    pub(crate) fn new(dir: PathBuf, settings: AppSettings, sync: SyncState, learned: Option<learn::Learned>, first_run: bool) -> Self {
        Shared {
            settings: Mutex::new(settings),
            dir,
            live: Mutex::new(LiveView::default()),
            backfill: Mutex::new(Progress::default()),
            bets: Mutex::new(Progress::default()),
            bets_now: AtomicBool::new(false),
            backtest: Mutex::new(None),
            learned: Mutex::new(learned),
            learn_now: AtomicBool::new(false),
            rosters: Mutex::new(HashMap::new()),
            own: Mutex::new(OwnBox::default()),
            busy: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            sync: Mutex::new(sync),
            others: Mutex::new(vec![]),
            sync_now: AtomicBool::new(false),
            setup_wait: AtomicBool::new(first_run),
            update: Mutex::new(Default::default()),
            pending: Mutex::new(Default::default()),
            tray: Mutex::new(None),
            tray_rect: Mutex::new(None),
            auto: Mutex::new(Default::default()),
            armed: AtomicBool::new(false),
            cancel: Mutex::new(false),
            chat_shown: AtomicBool::new(false),
            auto_check: AtomicBool::new(false),
            chat_channel: Mutex::new(String::new()),
            kick: Mutex::new(Default::default()),
            arm_item: Mutex::new(None),
            zoom: Mutex::new(1.0),
            beat: Mutex::new((Instant::now(), "starting".into())),
            loop_gen: AtomicU64::new(0),
            stream: Mutex::new(Default::default()),
        }
    }

    pub(crate) fn db(&self) -> Result<rusqlite::Connection, String> {
        db::open(&settings::db_path(&self.dir)).map_err(|e| e.to_string())
    }

    /// The model settings in use: learned, or your own (Settings › Model).
    pub fn model(&self) -> model::Settings {
        let learned = self.learned.lock().unwrap().as_ref().map(|l| l.settings.clone());
        self.settings.lock().unwrap().model_for(learned.as_ref())
    }
}

/// A random number in 0..1, for polling at uneven times (no need for a random-number crate).
fn roll() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    (h.finish() >> 11) as f64 / (1u64 << 53) as f64
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The stake for a call: the staking settings, the payout the developer's wins have had and their last balance. No
/// more than the default bet while some stats are hidden, the same as auto bet bets, so what Augur says it bets is
/// what it bets.
fn stake_for(conn: &rusqlite::Connection, settings: &AppSettings, p: &Prediction) -> Stake {
    let mut st = stake::suggest(&p.pick, p.prob, &settings.staking, &bets::odds(conn).unwrap_or_default());
    let me = db::meta_get(conn, "account").ok().flatten();
    if stake::own_duel(&p.home.owner, &p.away.owner, me.as_deref()) {
        st = stake::for_own_duel(st, p.prob, &settings.staking);
    }
    autobet::stake_for(&st, &p.pick, p.estimated(), &settings.staking)
}

/// A 32px tray icon: a gold ring filled to the chance around a dot in the favourite's colour (cyan home, pink away).
/// Windows can't show text in the tray, so the icon carries the call. `trouble`: a red dot in the corner, auto
/// betting is armed but can't bet.
fn ring_icon(chance: Option<f64>, home: bool, trouble: bool) -> Image<'static> {
    let n = 32u32;
    let mut px = vec![0u8; (n * n * 4) as usize];
    let c = (n as f64 - 1.0) / 2.0;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f64 - c, y as f64 - c);
            let r = (dx * dx + dy * dy).sqrt();
            // angle clockwise from the top, 0..1
            let a = ((dx.atan2(-dy) / std::f64::consts::TAU) + 1.0) % 1.0;
            let corner = ((x as f64 - 26.0).powi(2) + (y as f64 - 5.5).powi(2)).sqrt();
            let rgba: Option<[u8; 4]> = if trouble && corner <= 5.5 {
                Some(if corner <= 4.2 { [255, 95, 109, 255] } else { [13, 11, 22, 255] })
            } else if (11.0..=15.0).contains(&r) {
                match chance {
                    Some(p) if a <= p => Some([255, 207, 107, 255]),
                    _ => Some([255, 255, 255, 60]),
                }
            } else if r <= 6.5 {
                Some(match chance {
                    None => [255, 207, 107, 255],
                    Some(_) if home => [79, 227, 255, 255],
                    Some(_) => [255, 92, 168, 255],
                })
            } else {
                None
            };
            if let Some(v) = rgba {
                let i = ((y * n + x) * 4) as usize;
                px[i..i + 4].copy_from_slice(&v);
            }
        }
    }
    Image::new_owned(px, n, n)
}

/// Re-works the stake for the call that's up (the staking settings or the payout changed).
pub fn restake(app: &AppHandle, shared: &Shared) {
    let Ok(conn) = shared.db() else { return };
    let settings = shared.settings.lock().unwrap().clone();
    let mut live = shared.live.lock().unwrap();
    if let Some(p) = live.prediction.clone() {
        let st = stake_for(&conn, &settings, &p);
        if let Ok(Some(id)) = db::open_call(&conn, &p.home.owner, &p.away.owner) {
            let _ = db::set_call_stake(&conn, id, st.amount, &st.command, Some(&settings.staking));
            let at = live.site_now.map_or(p.seen_at, |n| n + now_ms().saturating_sub(live.synced_at));
            let _ = revisions::record(&conn, id, Revision::of(&p, Some(&st), Trigger::Restake, at));
        }
        live.stake = Some(st);
    }
    let _ = app.emit("live", &*live);
    drop(live);
    update_tray(app, shared);
}

pub(crate) fn update_tray(app: &AppHandle, shared: &Shared) {
    let Some(tray) = shared.tray.lock().unwrap().clone() else { return };
    let live = shared.live.lock().unwrap().clone();
    let show = shared.settings.lock().unwrap().tray_pick;
    // auto betting armed but unable to bet: a warning on the icon, so it's seen with Augur in the tray
    let trouble = {
        let a = shared.auto.lock().unwrap();
        (a.enabled && a.armed).then(|| a.problem.clone()).flatten()
    };
    let bet = live.stake.as_ref().filter(|s| !s.command.is_empty()).map(|s| format!(" · {}", s.command)).unwrap_or_default();
    let (title, tip) = match &live.prediction {
        Some(p) => (
            format!("{} {:.0}%", p.favourite().pal, p.prob * 100.0),
            format!(
                "Augur · {} {:.0}%{bet} · {}",
                p.favourite().pal,
                p.prob * 100.0,
                if live.picks_open { "picks open" } else { "fight on" }
            ),
        ),
        None => (String::new(), format!("Augur · {}", if live.title.is_empty() { "no duel up" } else { &live.title })),
    };
    let tip = match &trouble {
        Some(why) => format!("{tip} · auto bet can't bet: {why}"),
        None => tip,
    };
    let _ = tray.set_tooltip(Some(&tip));
    if cfg!(target_os = "macos") {
        let title = if show { title } else { String::new() };
        let title = match (&trouble, title.is_empty()) {
            (Some(_), true) => "⚠ Auto bet".to_string(),
            (Some(_), false) => format!("⚠ {title}"),
            (None, _) => title,
        };
        let _ = tray.set_title(if title.is_empty() { None } else { Some(title) });
    } else {
        let p = live.prediction.as_ref().filter(|_| show);
        let _ = tray.set_icon(Some(ring_icon(p.map(|p| p.prob), p.is_none_or(|p| p.pick == "home"), trouble.is_some())));
    }
    let _ = app;
}

/// A fight's result, as a notification (when they're on).
fn announce(app: &AppHandle, shared: &Shared, r: &LastResult) {
    if shared.settings.lock().unwrap().notify_result {
        let ko = r.ko.as_ref().map(|k| format!(" · K.O. {k}")).unwrap_or_default();
        notify(app, &format!("{} won {}", r.winner_pal, if r.right { "✓" } else { "✕" }), &format!("{} vs {}{ko}", r.home_pal, r.away_pal));
    }
}

pub(crate) fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Polls the live state, settles finished calls, makes the call for each new duel and keeps the tray current. `gen`
/// is this loop's place in `loop_gen`: one the watchdog has replaced stops as soon as it comes back.
fn sync_loop(app: AppHandle, shared: Arc<Shared>, gen: u64) {
    let mut last_key = String::new();
    // when a duel was last up: once none has been for a while the stream has ended, and the sync writes this
    // computer's snapshot (the frames it kept get across that way)
    let mut last_duel: Option<Instant> = None;
    let current = || shared.loop_gen.load(Ordering::Relaxed) == gen;
    let beat = |what: &str| {
        if current() {
            *shared.beat.lock().unwrap() = (Instant::now(), what.to_string());
        }
    };
    let mut last_error = String::new();
    let mut panel = PanelReader::default();
    // the call on the fight just finished, from the HUD, until the site's recent list has it and it settles; and the
    // last call whose result was announced, so settling it doesn't say so again
    let mut finished: Option<views::JustFinished> = None;
    let mut announced: Option<i64> = None;
    while !shared.stop.load(Ordering::Relaxed) && current() {
        let poll = shared.settings.lock().unwrap().poll_wait(roll());
        let mut has_duel = false;
        beat("reading the site's live state");
        let fetched = State::fetch();
        if !current() {
            return;
        }
        // what went wrong reading the site, once each time it changes
        let error = fetched.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
        if error != last_error {
            journal::line(
                &shared.dir,
                &if error.is_empty() { "reading the site again".to_string() } else { format!("couldn't read the site: {error}") },
            );
            last_error = error;
        }
        match fetched {
            Ok(state) => {
                shared.busy.store(state.busy(), Ordering::Relaxed);
                panel.look(&shared, &state);
                has_duel = state.home.is_some() && state.away.is_some();
                if let Ok(conn) = shared.db() {
                    // picks have closed on the fight up: its call stands as it is now (a re-call at the bell is kept apart)
                    if let (true, Some(h), Some(a)) = (has_duel && !state.picks_open(), &state.home, &state.away) {
                        let _ = db::close_call(&conn, &h.actor, &a.actor, state.now);
                    }
                    beat("settling finished fights");
                    if let Ok(settled) = db::settle(&conn, &state.recent, |id| site::duel(id).ok()) {
                        if !settled.is_empty() {
                            shared.bets_now.store(true, Ordering::Relaxed);
                            shared.learn_now.store(true, Ordering::Relaxed);
                            // the pages that show the calls catch up without being opened again
                            let _ = app.emit("calls", settled.len());
                            if let Some(c) = db::settled(&conn).ok().and_then(|all| all.into_iter().rev().find(|c| settled.contains(&c.id)))
                            {
                                let winner_pal = if c.winner.as_deref() == Some("home") { c.home_pal.clone() } else { c.away_pal.clone() };
                                let r = LastResult {
                                    home_pal: c.home_pal.clone(),
                                    away_pal: c.away_pal.clone(),
                                    winner_pal,
                                    right: c.right(),
                                    prob: c.prob,
                                    ko: c.ko.clone(),
                                    hp_left: c.winner_hp_left,
                                };
                                if announced != Some(c.id) {
                                    announce(&app, &shared, &r);
                                }
                                shared.live.lock().unwrap().last_result = Some(r);
                            }
                        }
                    }
                    // the fight just finished, straight from the HUD: the recent list (and so settling) is a minute
                    // or two behind
                    if let Some(j) =
                        state.hud.as_deref().and_then(site::parse_finished).and_then(|f| views::just_finished(&conn, &f).ok().flatten())
                    {
                        if announced != Some(j.call) {
                            announced = Some(j.call);
                            announce(&app, &shared, &j.result);
                        }
                        shared.live.lock().unwrap().last_result = Some(j.result.clone());
                        finished = Some(j);
                    }
                    finished = finished.filter(|j| db::call_open(&conn, j.call).unwrap_or(false));
                    let est = |side: &str| {
                        site::parse_stats(state.hud.as_deref().unwrap_or(""))
                            .get(side)
                            .and_then(|s| s.get("HP"))
                            .and_then(|h| h.lv70)
                            .is_none()
                    };
                    let duel = match (&state.home, &state.away) {
                        (Some(h), Some(a)) => format!("{}|{}|{}|{}", h.actor, a.actor, h.pal, a.pal),
                        _ => String::new(),
                    };
                    // a hidden side read off the stream calls the fight again
                    let read = crate::stream::reading_for(&shared, &duel);
                    let key =
                        if duel.is_empty() { String::new() } else { format!("{duel}|{}|{}|{}", est("home"), est("away"), read.is_some()) };
                    // once a fight is over ("Last duel") the site still shows both pals but not the tale of the
                    // tape, and the pal head-to-head already includes it: don't call it again from that
                    let callable = key.is_empty() || state.picks_open() || state.live;
                    if key != last_key && callable {
                        let settings = shared.settings.lock().unwrap().clone();
                        let fight =
                            state.home.as_ref().zip(state.away.as_ref()).map(|(h, a)| format!("{} v {}", h.pal, a.pal)).unwrap_or_default();
                        beat(&format!("working out the call on {fight}"));
                        let started = Instant::now();
                        let p = predict::predict(
                            &state,
                            &predict::Options {
                                lookups: true,
                                db_path: settings::db_path(&shared.dir),
                                settings: shared.model(),
                                stream: read,
                            },
                        );
                        // replaced while it worked (a stall): the loop that took over calls this fight
                        if !current() {
                            return;
                        }
                        let took = started.elapsed();
                        if took >= SLOW_CALL {
                            journal::line(&shared.dir, &format!("the call on {fight} took {}s", took.as_secs()));
                        }
                        beat(&format!("saving the call on {fight}"));
                        let stake = p.as_ref().map(|p| stake_for(&conn, &settings, p));
                        // a call that couldn't be saved is tried again at the next poll, not lost
                        let mut saved = true;
                        if let (Some(p), Some(st)) = (&p, &stake) {
                            match db::add_call(&conn, &p.to_call()) {
                                Ok(id) => {
                                    let _ = db::set_call_stake(&conn, id, st.amount, &st.command, Some(&settings.staking));
                                    // nothing called yet since Augur started: it may have called this fight before
                                    let why = if last_key.is_empty() { Trigger::Launch } else { Trigger::Seen };
                                    let _ = revisions::record(&conn, id, Revision::of(p, Some(st), why, p.seen_at));
                                    if settings.notify_new_pick && !last_key.starts_with(&format!("{}|{}|", p.home.owner, p.away.owner)) {
                                        let bet = if st.command.is_empty() { String::new() } else { format!(" · {}", st.command) };
                                        notify(&app, &format!("{} {:.0}%{bet}", p.favourite().pal, p.prob * 100.0), &p.lines[0]);
                                    }
                                }
                                Err(e) => {
                                    saved = false;
                                    journal::line(&shared.dir, &format!("couldn't save the call on {fight}, trying again: {e}"));
                                }
                            }
                        }
                        let mut live = shared.live.lock().unwrap();
                        live.detail = p.as_ref().map(|p| views::live_detail(p, stake.as_ref()));
                        live.prediction = p;
                        live.stake = stake;
                        if saved {
                            last_key = key;
                        }
                    }
                    let today = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let day = civil_date(today);
                    let calls = db::settled(&conn).unwrap_or_default();
                    let t = history::tally(&calls, Some(&day));
                    let staking = shared.settings.lock().unwrap().staking.clone();
                    let off_air = if has_duel { None } else { views::off_air(&conn, &staking).ok() };
                    let (t, off_air) = match &finished {
                        Some(j) => ((t.right + j.result.right as usize, t.total + 1), off_air.map(|o| o.with_finished(j, &day))),
                        None => ((t.right, t.total), off_air),
                    };
                    let profit = bets::profit_on(&conn, &day).ok().flatten();
                    let mut live = shared.live.lock().unwrap();
                    live.today = t;
                    live.today_profit = profit;
                    live.off_air = off_air;
                }
                let mut live = shared.live.lock().unwrap();
                live.first_run = shared.setup_wait.load(Ordering::Relaxed);
                live.title = state.title.clone();
                live.live = state.live;
                live.picks_open = state.picks_open();
                live.site_now = state.now;
                live.fight = state.hud.as_deref().and_then(site::parse_live_fight);
                live.queue = state.upcoming().into_iter().take(4).collect();
                live.synced_at = now_ms();
                live.error = None;
            }
            Err(e) => shared.live.lock().unwrap().error = Some(e.to_string()),
        }
        let view = shared.live.lock().unwrap().clone();
        let _ = app.emit("live", &view);
        update_tray(&app, &shared);
        if has_duel {
            last_duel = Some(Instant::now());
        } else if last_duel.is_some_and(|at| at.elapsed() >= STREAM_ENDED_AFTER) {
            last_duel = None;
            shared.sync.lock().unwrap().snapshot_now = true;
            shared.sync_now.store(true, Ordering::Relaxed);
        }
        // a fight just finished and not settled yet: keep up the pace so its result lands while it's still news
        let wait = if has_duel || finished.is_some() { poll } else { Duration::from_secs(30) };
        let end = Instant::now() + wait;
        while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) {
            beat("waiting for the next look at the site");
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// A call that takes longer than this goes in the log (most take a second or two).
const SLOW_CALL: Duration = Duration::from_secs(10);
/// The live loop hasn't moved on for this long: it's stuck (a call's lookups are cut off well before this, at
/// `predict::LOOKUP_LIMIT`, and the waits between polls keep the heartbeat going).
const STALLED_AFTER: Duration = Duration::from_secs(150);

/// Watches the live loop's heartbeat. If it stops (on 27 November 2026 the loop made no calls for over an hour while
/// the rest of Augur carried on), it's logged, Live says calls were missed, and a fresh loop takes over; the stuck one
/// stops as soon as it comes back.
fn watchdog(app: AppHandle, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(15));
        let (at, doing) = shared.beat.lock().unwrap().clone();
        if at.elapsed() < STALLED_AFTER {
            continue;
        }
        let since = now_ms().saturating_sub(at.elapsed().as_millis() as u64);
        let t = (since / 1000) % 86_400;
        let note = format!(
            "Augur stopped following the site at {:02}:{:02} UTC (stuck {doing}) and started again: fights in between weren't called",
            t / 3600,
            t % 3600 / 60
        );
        journal::line(&shared.dir, &format!("the live loop was stuck for {}s {doing}: started a fresh one", at.elapsed().as_secs()));
        let gen = shared.loop_gen.fetch_add(1, Ordering::Relaxed) + 1;
        *shared.beat.lock().unwrap() = (Instant::now(), "starting again".into());
        shared.live.lock().unwrap().stalled = Some(note);
        // the stall goes into this computer's log, and the log into the sync folder with a snapshot now, so it can be
        // read from another computer
        shared.sync.lock().unwrap().snapshot_now = true;
        shared.sync_now.store(true, Ordering::Relaxed);
        let view = shared.live.lock().unwrap().clone();
        let _ = app.emit("live", &view);
        let (h, s) = (app.clone(), shared.clone());
        std::thread::spawn(move || sync_loop(h, s, gen));
    }
}

/// Fetches species and past duels in the background, pausing whenever a duel is up. Runs again every 6 hours to pick
/// up new duels. First, at launch, a quick catch-up on the duels fought while Augur was closed.
fn backfill_loop(app: AppHandle, shared: Arc<Shared>) {
    std::thread::sleep(Duration::from_secs(CATCH_UP_AFTER));
    if shared.settings.lock().unwrap().backfill && !shared.setup_wait.load(Ordering::Relaxed) {
        catch_up(&app, &shared);
    }
    std::thread::sleep(Duration::from_secs(20 - CATCH_UP_AFTER));
    // a fresh install: wait for an import (it fills most of this in) or "start fresh", at most 10 minutes
    let asked = Instant::now();
    while shared.setup_wait.load(Ordering::Relaxed) && asked.elapsed() < Duration::from_secs(600) && !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
    }
    finish_setup(&app, &shared);
    while !shared.stop.load(Ordering::Relaxed) {
        if shared.settings.lock().unwrap().backfill {
            if let Ok(conn) = shared.db() {
                let busy = || shared.busy.load(Ordering::Relaxed);
                let progress = |p: &Progress| {
                    *shared.backfill.lock().unwrap() = p.clone();
                    let _ = app.emit("backfill", p);
                };
                let ctl = backfill::Control { stop: &shared.stop, busy: &busy, progress: &progress };
                if let Err(e) = backfill::run(&conn, &ctl) {
                    shared.backfill.lock().unwrap().last_error = Some(e.to_string());
                }
                *shared.backtest.lock().unwrap() = None;
            }
        }
        let end = Instant::now() + Duration::from_secs(6 * 3600);
        while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// The model tunes itself: straight after each result (its fight tape is stored as it settles), and every 10
/// minutes for duels the backfill brings in (25 more). It re-fits its settings and keeps a change only if it predicts
/// held-back duels better. Local only and well under a second, so it doesn't wait for a gap between duels.
fn learn_loop(app: AppHandle, shared: Arc<Shared>) {
    std::thread::sleep(Duration::from_secs(60));
    while !shared.stop.load(Ordering::Relaxed) {
        shared.learn_now.store(false, Ordering::Relaxed);
        if let (false, Ok(conn)) = (shared.setup_wait.load(Ordering::Relaxed), shared.db()) {
            let last = shared.learned.lock().unwrap().clone();
            if learn::due(&conn, last.as_ref()) {
                let from = last.as_ref().map(|l| l.settings.clone()).unwrap_or_default();
                if let Ok(l) = learn::learn(&conn, &from, now_ms()) {
                    if learn::save(&conn, &l).is_ok() {
                        *shared.learned.lock().unwrap() = Some(l);
                        *shared.backtest.lock().unwrap() = None;
                        let _ = app.emit("model", ());
                    }
                }
            }
        }
        let end = Instant::now() + Duration::from_secs(600);
        while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) && !shared.learn_now.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// No duel up for this long after one was: the stream has ended.
const STREAM_ENDED_AFTER: Duration = Duration::from_secs(20 * 60);

/// Seconds after launch before the catch-up: the live poll and the sync go first.
const CATCH_UP_AFTER: u64 = 8;
/// The catch-up's pace. It runs while duels are up, alongside the live poll, so slower than the full run's.
const CATCH_UP_PACE: Duration = Duration::from_secs(2);

fn catch_up(app: &AppHandle, shared: &Shared) {
    let Ok(conn) = shared.db() else { return };
    let Some(latest) = site::State::fetch().ok().and_then(|s| s.recent.iter().map(|r| r.id).max()) else { return };
    let busy = || false;
    let progress = |p: &Progress| {
        *shared.backfill.lock().unwrap() = p.clone();
        let _ = app.emit("backfill", p);
    };
    let ctl = backfill::Control { stop: &shared.stop, busy: &busy, progress: &progress };
    match backfill::catch_up(&conn, latest, &mut backfill::Pacer::new(CATCH_UP_PACE), &ctl) {
        Ok(n) if n > 0 => {
            *shared.backtest.lock().unwrap() = None;
            shared.learn_now.store(true, Ordering::Relaxed);
        }
        Ok(_) => {}
        Err(e) => shared.backfill.lock().unwrap().last_error = Some(e.to_string()),
    }
    progress(&Progress { phase: "done".into(), ..Default::default() });
}

/// How often the titles' group pages are read: titles change rarely, and it's a page a group.
const TITLES_EVERY_MS: u64 = 6 * 3_600_000;

/// Reads the developer's picks list (signed in) every 5 minutes and soon after each result: the first time all of it,
/// a page at a time, pausing while a duel is up; afterwards only what's new.
fn bets_loop(app: AppHandle, shared: Arc<Shared>) {
    std::thread::sleep(Duration::from_secs(30));
    let mut pacer = backfill::Pacer::new(Duration::from_millis(1000));
    while !shared.stop.load(Ordering::Relaxed) {
        shared.bets_now.store(false, Ordering::Relaxed);
        pacer.gave_up = false;
        let on = shared.settings.lock().unwrap().import_bets;
        let conn = shared.db().ok();
        let user = conn.as_ref().and_then(|c| db::meta_get(c, "account").ok().flatten()).filter(|u| !u.is_empty());
        if let (true, Some(conn), Some(user), Some(cookie)) = (on, conn, user, secure::load(&shared.dir)) {
            pacer.cookie = Some(cookie);
            let busy = || shared.busy.load(Ordering::Relaxed);
            let progress = |p: &Progress| {
                *shared.bets.lock().unwrap() = p.clone();
                let _ = app.emit("bets", p);
            };
            let ctl = backfill::Control { stop: &shared.stop, busy: &busy, progress: &progress };
            let mut page = |n: u32, p: &mut Progress| pacer.get(&format!("{}/u/{user}?bp={n}", site::BASE), |b| b.to_string(), &ctl, p);
            let outcome = bets::import(&conn, &mut page, &ctl, now_ms());
            // the page's header says whether the sign-in still works; a picks list Augur can't read is the site's
            // change, not an expired sign-in, and a page that says neither leaves the sign-in as it was
            if let Ok(imp) = &outcome {
                match imp.session {
                    site::Session::SignedIn => note_session(&app, &shared, false),
                    site::Session::SignedOut => note_session(&app, &shared, true),
                    site::Session::Unknown => {}
                }
            }
            let outcome = outcome.and_then(|imp| match (imp.session, imp.unreadable) {
                (site::Session::SignedOut, _) => {
                    Err(augur_engine::Error::Parse("your PalDuels sign-in has expired: sign in again in Settings › Account".into()))
                }
                (site::Session::SignedIn, true) => Err(augur_engine::Error::Parse(
                    "your picks list: palduels.com has changed it, and Augur doesn't recognise it yet (your sign-in still works)".into(),
                )),
                (site::Session::Unknown, _) => Err(augur_engine::Error::Parse(
                    "your profile: palduels.com showed a page that's neither signed in nor out, so the sign-in is left as it was".into(),
                )),
                _ => Ok(imp),
            });
            // an auto bet the chat couldn't confirm is confirmed once your picks list shows it
            if outcome.is_ok() {
                let seen: std::collections::HashMap<u64, u64> = conn
                    .prepare("SELECT seq, COALESCE(seen_at, 0) FROM bets")
                    .and_then(|mut st| st.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?.max(0) as u64)))?.collect())
                    .unwrap_or_default();
                if let Ok(all) = db::bets(&conn) {
                    if augur_engine::autobet::confirm_from_picks(&conn, &all, &seen, now_ms()).unwrap_or(0) > 0 {
                        crate::autobet::refresh(&app, &shared);
                    }
                }
                // the payouts are in: how each settled time call went, and anything the rule didn't foresee
                for note in augur_engine::autobet::score_time_calls(&conn).unwrap_or_default() {
                    journal::line(&shared.dir, &note);
                }
            }
            // your titles, a page a group since December 2026: at most every 6 hours
            let titles_at: u64 = db::meta_get(&conn, "titles_pages_at").ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0);
            if outcome.is_ok() && now_ms().saturating_sub(titles_at) > TITLES_EVERY_MS {
                if let Some(cookie) = pacer.cookie.as_deref() {
                    let mut get = |key: &str| {
                        std::thread::sleep(Duration::from_millis(1000));
                        site::fetch_once(&format!("{}/u/{user}?tg={key}&bp=1", site::BASE), Some(cookie)).ok()
                    };
                    if bets::read_titles(&conn, &mut get).is_ok() {
                        let _ = db::meta_set(&conn, "titles_pages_at", &now_ms().to_string());
                    }
                }
            }
            // your pet and Hall: two more pages, at most every 30 minutes
            let last: u64 = db::meta_get(&conn, "pet_page_at").ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0);
            if outcome.is_ok() && now_ms().saturating_sub(last) > 30 * 60_000 {
                if let Some(cookie) = pacer.cookie.as_deref() {
                    if let Ok((pet, hall)) = site::pet_and_hall(cookie) {
                        let _ = db::meta_set(&conn, "pet_page", &serde_json::to_string(&pet).unwrap_or_default());
                        let _ = db::meta_set(&conn, "hall_page", &serde_json::to_string(&hall).unwrap_or_default());
                        let _ = db::meta_set(&conn, "pet_page_at", &now_ms().to_string());
                    }
                }
            }
            let mut p = shared.bets.lock().unwrap();
            p.phase = "done".into();
            p.last_error = outcome.err().map(|e| e.to_string());
            let _ = app.emit("bets", &*p);
        }
        let end = Instant::now() + Duration::from_secs(300);
        while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) && !shared.bets_now.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
        }
        // a result shows in the picks list a little after the duel ends
        if shared.bets_now.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(20));
        }
    }
}

/// The main window and its page. Looked up as a window and a webview, never as a "webview window": with the Kick chat
/// in it (auto betting) the window holds two webviews, and Tauri no longer finds it that way.
pub(crate) fn main_window(app: &AppHandle) -> Option<tauri::Window> {
    app.get_window("main")
}

fn main_page(app: &AppHandle) -> Option<tauri::Webview> {
    app.get_webview("main")
}

/// The pages are laid out for 1280x720. A bigger or smaller window zooms them to fit, so they look the same at any
/// size instead of stretching (or crowding) the layout.
fn fit_zoom(app: &AppHandle) {
    let (Some(w), Some(page)) = (main_window(app), main_page(app)) else { return };
    let (Ok(size), Ok(scale)) = (w.inner_size(), w.scale_factor()) else { return };
    let size = size.to_logical::<f64>(scale);
    let zoom = (size.width / 1280.0).min(size.height / 720.0).clamp(0.8, 2.0);
    *app.state::<Arc<Shared>>().zoom.lock().unwrap() = zoom;
    let _ = page.set_zoom(zoom);
    // the page re-lays itself out at the new zoom: Live puts the chat and the stream back over their boxes
    let _ = page.emit("zoomed", zoom);
}

/// The page says how wide it is (CSS pixels) as it starts and whenever it's shown or resized: if the zoom Augur set
/// hasn't taken (WebView2 ignores one set before a freshly opened window is ready, so the page first showed at its
/// 1280x720 layout spread across a big window until it was hidden to the tray and shown again), it's set again.
#[tauri::command]
fn zoom_check(app: AppHandle, page_width: f64) {
    let Some(w) = main_window(&app) else { return };
    let (Ok(size), Ok(scale)) = (w.inner_size(), w.scale_factor()) else { return };
    let set = *app.state::<Arc<Shared>>().zoom.lock().unwrap();
    let real = crate::autobet::zoom_from(Some(size.to_logical::<f64>(scale).width), Some(page_width), set);
    if zoom_off(real, set) {
        fit_zoom(&app);
    }
}

/// The page isn't at the zoom Augur set: more than 2% out.
fn zoom_off(real: f64, set: f64) -> bool {
    (real - set).abs() > set * 0.02
}

/// What each staking choice would suggest at a spread of chances, for Settings › Staking.
#[tauri::command]
fn stake_preview(shared: tauri::State<'_, Arc<Shared>>, staking: stake::StakeSettings) -> Cmd<Vec<(f64, Stake)>> {
    let conn = shared.db()?;
    let odds = bets::odds(&conn).unwrap_or_default();
    Ok([0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9].iter().map(|&p| (p, stake::suggest("home", p, &staking, &odds))).collect())
}

fn toggle_popover(app: &AppHandle) {
    let Some(w) = app.get_webview_window("tray") else { return };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
    } else {
        place_popover(app, &w);
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Where the popover goes, in physical pixels: centred on the tray icon, on the side away from the taskbar or menu bar
/// (above a bottom taskbar, below a top one) with a small gap, and kept inside the screen's work area (the screen
/// without the taskbar), as Pear Drops does. tray and area are [x, y, width, height]; size is [width, height].
fn popover_spot(tray: [f64; 4], area: [f64; 4], size: [f64; 2], scale: f64) -> (f64, f64) {
    let [tx, ty, tw, th] = tray;
    let [ax, ay, aw, ah] = area;
    let [w, h] = size;
    let (gap, margin) = (6.0 * scale, 8.0 * scale);
    let x = (tx + tw / 2.0 - w / 2.0).round();
    let y = if ty < ay + ah / 2.0 { ty + th + gap } else { ty - h - gap };
    (x.min(ax + aw - w - margin).max(ax + margin), y.min(ay + ah - h - margin / 2.0).max(ay + margin / 2.0))
}

/// Puts the popover by the tray icon. macOS uses the menu bar's own placement; Windows and Linux work it out from
/// the icon's last click and the screen's work area, so it opens above the taskbar instead of over it.
fn place_popover(app: &AppHandle, w: &tauri::WebviewWindow) {
    if cfg!(target_os = "macos") {
        let _ = w.move_window(Position::TrayCenter);
        return;
    }
    let tray = *app.state::<Arc<Shared>>().tray_rect.lock().unwrap();
    let (Some(tray), Ok(size)) = (tray, w.outer_size()) else {
        let _ = w.move_window(Position::BottomRight);
        return;
    };
    let Ok(Some(monitor)) = app.monitor_from_point(tray[0] + tray[2] / 2.0, tray[1] + tray[3] / 2.0) else {
        let _ = w.move_window(Position::BottomRight);
        return;
    };
    let a = monitor.work_area();
    let area = [a.position.x as f64, a.position.y as f64, a.size.width as f64, a.size.height as f64];
    let (x, y) = popover_spot(tray, area, [size.width as f64, size.height as f64], monitor.scale_factor());
    let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
}

/// macOS: in the Dock (and ⌘-Tab) while the main window is open, menu bar only while it isn't.
fn in_dock(app: &AppHandle, shown: bool) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(if shown { tauri::ActivationPolicy::Regular } else { tauri::ActivationPolicy::Accessory });
    let _ = (app, shown);
}

/// What's remembered of the main window: its size, place and whether it's maximised (not whether it's showing: Start in
/// the tray decides that).
const WINDOW_STATE: tauri_plugin_window_state::StateFlags = tauri_plugin_window_state::StateFlags::SIZE
    .union(tauri_plugin_window_state::StateFlags::POSITION)
    .union(tauri_plugin_window_state::StateFlags::MAXIMIZED);

/// Saves the main window's size and place. Closing only hides it, so the plugin's own save on close never runs: this
/// runs when it's hidden, before quitting and before an update restarts Augur.
pub fn remember_window(app: &AppHandle) {
    use tauri_plugin_window_state::AppHandleExt;
    let _ = app.save_window_state(WINDOW_STATE);
}

pub fn open_main(app: &AppHandle, tab: Option<&str>) {
    in_dock(app, true);
    if let Some(w) = main_window(app) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        if let Some(t) = tab {
            let _ = app.emit_to("main", "navigate", t);
        }
    }
    if let Some(t) = app.get_webview_window("tray") {
        let _ = t.hide();
    }
}

// --- commands the pages call ---

type Cmd<T> = Result<T, String>;

#[tauri::command]
fn live(shared: tauri::State<'_, Arc<Shared>>) -> LiveView {
    shared.live.lock().unwrap().clone()
}

#[tauri::command]
async fn history(shared: tauri::State<'_, Arc<Shared>>, range: String) -> Cmd<HistoryView> {
    let s = shared.model();
    views::history_view(&shared.db()?, &s, &range, now_ms() / 1000).map_err(|e| e.to_string())
}

/// One call's breakdown, opened from History (None if it isn't a settled call).
#[tauri::command]
async fn call_detail(shared: tauri::State<'_, Arc<Shared>>, id: i64) -> Cmd<Option<views::CallDetail>> {
    let staking = shared.settings.lock().unwrap().staking.clone();
    views::call_detail(&shared.db()?, id, &staking).map_err(|e| e.to_string())
}

#[tauri::command]
async fn bets_view(shared: tauri::State<'_, Arc<Shared>>, range: String) -> Cmd<BetsView> {
    let staking = shared.settings.lock().unwrap().staking.clone();
    let import = shared.bets.lock().unwrap().clone();
    views::bets_view(&shared.db()?, &staking, &range, now_ms() / 1000, import).map_err(|e| e.to_string())
}

/// A fresh install has chosen (or waited long enough): stop asking and let the backfill start.
pub fn finish_setup(app: &AppHandle, shared: &Shared) {
    if shared.setup_wait.swap(false, Ordering::Relaxed) {
        if let Ok(conn) = shared.db() {
            let _ = db::meta_set(&conn, "setup", "done");
        }
        let mut live = shared.live.lock().unwrap();
        live.first_run = false;
        let _ = app.emit("live", &*live);
    }
}

#[tauri::command]
fn start_fresh(app: AppHandle, shared: tauri::State<'_, Arc<Shared>>) {
    finish_setup(&app, &shared);
}

#[tauri::command]
fn backfill_progress(shared: tauri::State<'_, Arc<Shared>>) -> Progress {
    shared.backfill.lock().unwrap().clone()
}

#[tauri::command]
async fn you_view(shared: tauri::State<'_, Arc<Shared>>) -> Cmd<views::YouView> {
    let staking = shared.settings.lock().unwrap().staking.clone();
    views::you_view(&shared.db()?, &staking).map_err(|e| e.to_string())
}

#[tauri::command]
fn import_bets(shared: tauri::State<'_, Arc<Shared>>) {
    shared.bets_now.store(true, Ordering::Relaxed);
}

#[tauri::command]
async fn species_list(shared: tauri::State<'_, Arc<Shared>>) -> Cmd<Vec<history::SpeciesRecord>> {
    history::species_records(&shared.db()?).map_err(|e| e.to_string())
}

#[tauri::command]
async fn species(shared: tauri::State<'_, Arc<Shared>>, pal: String) -> Cmd<history::SpeciesDetail> {
    history::species_detail(&shared.db()?, &pal).map_err(|e| e.to_string())
}

#[tauri::command]
async fn player(shared: tauri::State<'_, Arc<Shared>>, name: String) -> Cmd<PlayerView> {
    let key = name.to_lowercase();
    let cached = shared.rosters.lock().unwrap().get(&key).filter(|(t, _)| t.elapsed() < Duration::from_secs(600)).map(|(_, r)| r.clone());
    let roster = match cached {
        Some(r) => Ok(r),
        None => site::roster(&key).inspect(|r| {
            shared.rosters.lock().unwrap().insert(key, (Instant::now(), r.clone()));
        }),
    };
    let s = shared.model();
    views::player_view(&shared.db()?, &s, &name, roster).map_err(|e| e.to_string())
}

// --- You › Pals: your own box and rerolling ---

/// How long your box and a pal's price stand before they're read again (the reroll panel itself is always read fresh).
const OWN_FRESH: Duration = Duration::from_secs(600);
/// The pause between reading one pal's price and the next.
const PRICE_PACE: Duration = Duration::from_millis(900);

/// Reads your picks panel (signed in) while a fight is up and for a while after, for the money breakdown
/// (`augur_engine::pool`): the pool before picks lock, and your last pick's result with what its time call made. It
/// never reaches a call, a stake or auto betting's decisions.
#[derive(Default)]
struct PanelReader {
    last: Option<Instant>,
    until: Option<Instant>,
    /// the session, read again now and then rather than on every look
    cookie: Option<(Instant, String)>,
}

/// How often the panel is read while a fight is up.
const PANEL_EVERY: Duration = Duration::from_secs(10);
/// How long after a fight it's still read: your last pick's result, with its time call's line, shows then (and later
/// without it).
const PANEL_AFTER: Duration = Duration::from_secs(120);
const COOKIE_FOR: Duration = Duration::from_secs(300);

impl PanelReader {
    fn look(&mut self, shared: &Shared, state: &State) {
        let phase = state.bets.as_ref().and_then(|b| b.get("state")).and_then(|s| s.as_str());
        let now = Instant::now();
        if state.live || matches!(phase, Some("open" | "locked")) {
            self.until = Some(now + PANEL_AFTER);
        }
        let due = self.until.is_some_and(|t| now < t) && self.last.is_none_or(|t| now - t >= PANEL_EVERY);
        // reading your own picks is what Settings' bets import is for
        if !due || !shared.settings.lock().unwrap().import_bets {
            return;
        }
        self.last = Some(now);
        if !self.cookie.as_ref().is_some_and(|(at, _)| at.elapsed() < COOKIE_FOR) {
            self.cookie = secure::load(&shared.dir).map(|c| (now, c));
        }
        let Some((_, cookie)) = &self.cookie else { return };
        let (Ok(Some(html)), Ok(conn)) = (site::pick_panel(cookie), shared.db()) else { return };
        if let Some(p) = pool::parse_panel(&html) {
            let _ = pool::record(&conn, &p, now_ms());
        }
    }
}

/// Your account name and session, when signed in.
pub(crate) fn signed_in(shared: &Shared) -> Option<(String, String)> {
    let name = shared.db().ok().and_then(|c| db::meta_get(&c, "account").ok().flatten()).filter(|n| !n.is_empty())?;
    Some((name, secure::load(&shared.dir)?))
}

/// Your box with each pal's reroll advice. `prices`: also read the price of any pal whose panel hasn't been read
/// lately (one at a time, gently), so the advice is at its real price.
#[tauri::command]
async fn own_box(shared: tauri::State<'_, Arc<Shared>>, prices: bool, refresh: Option<bool>) -> Cmd<views::OwnBoxView> {
    let Some((name, cookie)) = signed_in(&shared) else { return Ok(views::OwnBoxView::default()) };
    // `refresh`: read from the site whatever's cached (after a reroll the site's box is the only one to trust)
    let cached = {
        let own = shared.own.lock().unwrap();
        own.pals.clone().filter(|(t, _)| t.elapsed() < OWN_FRESH && !own.stale && refresh != Some(true)).map(|(_, p)| p)
    };
    let pals = match cached {
        Some(p) => Ok(p),
        None => site::own_roster(&name.to_lowercase(), &cookie).map_err(|e| e.to_string()).inspect(|p| {
            let mut own = shared.own.lock().unwrap();
            (own.pals, own.stale) = (Some((Instant::now(), p.clone())), false);
        }),
    };
    if prices {
        for id in pals.iter().flatten().filter_map(|p| p.id.clone()) {
            let fresh = shared.own.lock().unwrap().panels.get(&id).is_some_and(|(t, _)| t.elapsed() < OWN_FRESH);
            if !fresh {
                if let Ok(panel) = site::reroll_panel(&id, &cookie) {
                    shared.own.lock().unwrap().panels.insert(id, (Instant::now(), panel));
                }
                std::thread::sleep(PRICE_PACE);
            }
        }
    }
    let prices: HashMap<String, u64> =
        shared.own.lock().unwrap().panels.iter().filter_map(|(id, (_, p))| p.price().map(|price| (id.clone(), price))).collect();
    Ok(views::own_box_view(&shared.db()?, &shared.model(), Some(name), pals, &prices))
}

/// The pal in your box with this id, from the box as last read.
fn own_pal(shared: &Shared, id: &str) -> Result<site::BoxPal, String> {
    let own = shared.own.lock().unwrap();
    own.pals
        .as_ref()
        .and_then(|(_, p)| p.iter().find(|p| p.id.as_deref() == Some(id)).cloned())
        .ok_or_else(|| "That pal isn't in your box as last read: refresh it".into())
}

/// A pal's reroll panel, read fresh (its price can't be stale when you're about to spend it).
#[tauri::command]
async fn reroll_open(shared: tauri::State<'_, Arc<Shared>>, id: String) -> Cmd<views::RerollSheet> {
    let (_, cookie) = signed_in(&shared).ok_or("Sign in to PalDuels first (Settings › Account)")?;
    let pal = own_pal(&shared, &id)?;
    let panel = site::reroll_panel(&id, &cookie).map_err(|e| e.to_string())?;
    shared.own.lock().unwrap().panels.insert(id.clone(), (Instant::now(), panel.clone()));
    Ok(views::reroll_sheet(&shared.db()?, &shared.model(), &id, &pal, panel))
}

/// Sends one of the forms the panel Augur last read offered (by its place in the panel). A roll spends credits, so
/// it's sent only with the price you confirmed, and only when that's the form's own limit: the site then won't charge
/// more even if its price has moved.
#[tauri::command]
async fn reroll_send(shared: tauri::State<'_, Arc<Shared>>, id: String, form: usize, price: Option<u64>) -> Cmd<views::RerollSheet> {
    let (_, cookie) = signed_in(&shared).ok_or("Sign in to PalDuels first (Settings › Account)")?;
    let pal = own_pal(&shared, &id)?;
    let panel = shared.own.lock().unwrap().panels.get(&id).filter(|(t, _)| t.elapsed() < OWN_FRESH).map(|(_, p)| p.clone());
    let chosen = panel.as_ref().and_then(|p| p.forms.get(form)).cloned().ok_or("The reroll panel has changed: open it again")?;
    if chosen.op() == "roll" && (price.is_none() || chosen.max() != price) {
        return Err("The price has changed since you confirmed: check it and confirm again".into());
    }
    let result = site::reroll_send(&chosen, &cookie).map_err(|e| e.to_string())?;
    let mut own = shared.own.lock().unwrap();
    own.panels.insert(id.clone(), (Instant::now(), result.clone()));
    // whatever was sent (a roll spends credits and doubles the price; a choice changes the IVs), the box as last read
    // is out of date: read it again when it's next asked for
    own.stale = true;
    drop(own);
    Ok(views::reroll_sheet(&shared.db()?, &shared.model(), &id, &pal, result))
}

/// What the model has learned (the built-in values before its first run), to start your own settings from.
#[tauri::command]
fn learned_settings(shared: tauri::State<'_, Arc<Shared>>) -> model::Settings {
    shared.learned.lock().unwrap().as_ref().map(|l| l.settings.clone()).unwrap_or_default()
}

/// Model tab › Learn now: re-fit straight away, even with no new results.
#[tauri::command]
async fn learn_now(shared: tauri::State<'_, Arc<Shared>>) -> Cmd<()> {
    let conn = shared.db()?;
    let from = shared.learned.lock().unwrap().as_ref().map(|l| l.settings.clone()).unwrap_or_default();
    let l = learn::learn(&conn, &from, now_ms()).map_err(|e| e.to_string())?;
    learn::save(&conn, &l).map_err(|e| e.to_string())?;
    *shared.learned.lock().unwrap() = Some(l);
    *shared.backtest.lock().unwrap() = None;
    Ok(())
}

#[tauri::command]
async fn model_view(shared: tauri::State<'_, Arc<Shared>>) -> Cmd<ModelView> {
    let s = shared.model();
    let cached = shared.backtest.lock().unwrap().clone().filter(|(cs, _)| *cs == s).map(|(_, b)| b);
    let backfill = shared.backfill.lock().unwrap().clone();
    let synced_at = shared.live.lock().unwrap().synced_at;
    let auto = shared.settings.lock().unwrap().model_auto;
    let v = views::model_view(&shared.db()?, &s, auto, cached, backfill, synced_at).map_err(|e| e.to_string())?;
    *shared.backtest.lock().unwrap() = v.backtest.clone().map(|b| (s, b));
    Ok(v)
}

#[tauri::command]
fn get_settings(shared: tauri::State<'_, Arc<Shared>>) -> AppSettings {
    shared.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(app: AppHandle, shared: tauri::State<'_, Arc<Shared>>, settings: AppSettings) -> Cmd<()> {
    use tauri_plugin_autostart::ManagerExt;
    let was = shared.settings.lock().unwrap().auto_bet.enabled;
    if settings.auto_bet.enabled && !was {
        let now = now_ms();
        if let Some(o) = shared.others.lock().unwrap().iter().find(|o| o.auto_bet && now.saturating_sub(o.at) < 10 * 60_000) {
            return Err(format!("{} has auto betting on: turn it off there first, so only one computer bets.", o.name));
        }
    }
    settings.save(&shared.dir)?;
    let autostart = app.autolaunch();
    let _ = if settings.launch_at_login { autostart.enable() } else { autostart.disable() };
    let _ = app.emit("settings", &settings);
    *shared.settings.lock().unwrap() = settings;
    // the staking settings may have changed: re-work the stake for the call that's up
    restake(&app, &shared);
    crate::autobet::refresh(&app, &shared);
    shared.sync_now.store(true, Ordering::Relaxed);
    Ok(())
}

/// A pal's art from palduels.com, downloaded the first time it's needed and cached (personal use).
#[tauri::command]
async fn pal_image(shared: tauri::State<'_, Arc<Shared>>, slug: String) -> Cmd<Option<String>> {
    if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Ok(None);
    }
    let path = shared.dir.join("img").join("pals").join(format!("{slug}.webp"));
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(30 * 86_400))
        .unwrap_or(false);
    if !fresh {
        if let Ok(bytes) = site::fetch_bytes(&format!("{}/img/pals/{slug}.webp", site::BASE)) {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, bytes);
        }
    }
    Ok(std::fs::read(&path).ok().map(|b| format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(b))))
}

/// A player's Kick profile picture, fetched the first time it's needed and cached for a week. A player with none is
/// remembered for a day, so a page full of them doesn't ask Kick again on every visit.
#[tauri::command]
async fn player_image(shared: tauri::State<'_, Arc<Shared>>, name: String) -> Cmd<Option<String>> {
    let Some(slug) = site::kick_slug(&name) else { return Ok(None) };
    let dir = shared.dir.join("img").join("players");
    let (path, none) = (dir.join(format!("{slug}.img")), dir.join(format!("{slug}.none")));
    let age = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok().map(|t| t.elapsed().unwrap_or_default());
    let fresh =
        age(&path).is_some_and(|a| a < Duration::from_secs(7 * 86_400)) || age(&none).is_some_and(|a| a < Duration::from_secs(86_400));
    if !fresh {
        let _ = std::fs::create_dir_all(&dir);
        match tauri::async_runtime::spawn_blocking(move || site::kick_pic(&name)).await {
            Ok(Ok(Some(bytes))) if image_type(&bytes).is_some() => {
                let _ = std::fs::write(&path, bytes);
                let _ = std::fs::remove_file(&none);
            }
            Ok(Ok(_)) => {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::write(&none, b"");
            }
            _ => {} // Kick didn't answer: keep whatever we had, and try again next time
        }
    }
    let bytes = std::fs::read(&path).ok();
    Ok(bytes.and_then(|b| image_type(&b).map(|t| format!("data:{t};base64,{}", base64::engine::general_purpose::STANDARD.encode(&b)))))
}

/// The kind of image in some bytes, for the ones Kick serves.
fn image_type(b: &[u8]) -> Option<&'static str> {
    match b {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        _ => None,
    }
}

#[tauri::command]
fn open_window(app: AppHandle, tab: Option<String>) {
    open_main(&app, tab.as_deref());
}

/// The popover's height follows what it shows (the page measures itself).
#[tauri::command]
fn fit_popover(app: AppHandle, height: f64) {
    if let Some(w) = app.get_webview_window("tray") {
        let _ = w.set_size(tauri::LogicalSize::new(340.0, height.clamp(160.0, 640.0)));
        // Windows: the popover sits above the taskbar, so keep its bottom edge there as it grows
        if !cfg!(target_os = "macos") && w.is_visible().unwrap_or(false) {
            place_popover(&app, &w);
        }
    }
}

#[derive(Serialize)]
struct About {
    version: String,
    data_dir: String,
    /// calls, duels, fight tapes, species, your bets
    counts: [i64; 5],
}

/// Settings › General's About panel: the version, where the data lives and how much there is.
#[tauri::command]
fn about(shared: tauri::State<'_, Arc<Shared>>) -> Cmd<About> {
    let conn = shared.db()?;
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    Ok(About {
        version: env!("CARGO_PKG_VERSION").into(),
        data_dir: shared.dir.display().to_string(),
        counts: [
            count("SELECT COUNT(DISTINCT duel_id) FROM predictions WHERE status = 'settled'"),
            count("SELECT COUNT(*) FROM duels"),
            count("SELECT COUNT(DISTINCT duel_id) FROM hits"),
            count("SELECT COUNT(*) FROM species"),
            count("SELECT COUNT(*) FROM bets"),
        ],
    })
}

/// The popover's power button: quit Augur.
#[tauri::command]
fn quit_app(app: AppHandle, shared: tauri::State<'_, Arc<Shared>>) {
    shared.stop.store(true, Ordering::Relaxed);
    remember_window(&app);
    app.exit(0);
}

#[tauri::command]
fn hide_popover(app: AppHandle) {
    if let Some(w) = app.get_webview_window("tray") {
        let _ = w.hide();
    }
}

/// Your PalDuels sign-in: whether one is saved, and whether the site still takes it.
#[derive(Clone, Default, Serialize)]
pub struct Account {
    signed_in: bool,
    name: Option<String>,
    /// the saved sign-in's last check against the site (reading your picks list): "ok", "expired", or "" before the
    /// first check (and while bets import is off, which is what checks it)
    session: String,
    /// when it was last checked (ms), and when it was first found expired
    checked_at: u64,
    expired_at: u64,
}

/// What the site last said about the saved sign-in, kept in the store so it shows straight away at the next start.
#[derive(Default, serde::Deserialize, Serialize)]
struct Session {
    state: String,
    checked_at: u64,
    expired_at: u64,
}

fn account_of(shared: &Shared) -> Account {
    let conn = shared.db().ok();
    let meta = |k: &str| conn.as_ref().and_then(|c| db::meta_get(c, k).ok().flatten());
    let signed_in = secure::load(&shared.dir).is_some();
    let s: Session = meta("session").and_then(|v| serde_json::from_str(&v).ok()).filter(|_| signed_in).unwrap_or_default();
    Account { signed_in, name: meta("account"), session: s.state, checked_at: s.checked_at, expired_at: s.expired_at }
}

/// Records what reading your picks list found out about the sign-in, and tells the windows when it changes.
fn note_session(app: &AppHandle, shared: &Shared, expired: bool) {
    let Ok(conn) = shared.db() else { return };
    let was: Session = db::meta_get(&conn, "session").ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    let state = if expired { "expired" } else { "ok" };
    let expired_at = if !expired {
        0
    } else if was.state == "expired" {
        was.expired_at
    } else {
        now_ms()
    };
    let now = Session { state: state.into(), checked_at: now_ms(), expired_at };
    let _ = db::meta_set(&conn, "session", &serde_json::to_string(&now).unwrap_or_default());
    if was.state != state {
        journal::line(
            &shared.dir,
            &format!("PalDuels sign-in: {}", if expired { "expired (the picks list didn't show)" } else { "working" }),
        );
        let _ = app.emit("session", account_of(shared));
    }
}

#[tauri::command]
fn account(shared: tauri::State<'_, Arc<Shared>>) -> Account {
    account_of(&shared)
}

/// Opens palduels.com's sign-in in its own window. Once the site lands on a profile page the session cookie is saved,
/// encrypted, and the window closes. Augur never sees the password.
// async: on Windows, building a window inside a synchronous command deadlocks WebView2 (a blank white window
// that won't close)
#[tauri::command]
async fn sign_in(app: AppHandle) -> Cmd<()> {
    if let Some(w) = app.get_webview_window("signin") {
        let _ = w.set_focus();
        return Ok(());
    }
    let url = tauri::Url::parse("https://palduels.com/login").map_err(|e| e.to_string())?;
    let handle = app.clone();
    WebviewWindowBuilder::new(&app, "signin", WebviewUrl::External(url))
        .title("Sign in to PalDuels")
        .inner_size(520.0, 720.0)
        .on_page_load(move |w, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let page = payload.url().clone();
            if page.host_str() != Some("palduels.com") || !page.path().starts_with("/u/") {
                return;
            }
            let name = page.path().trim_start_matches("/u/").trim_end_matches('/').to_string();
            let handle = handle.clone();
            // reading cookies on the UI thread deadlocks on Windows (WebView2), so do it from a thread
            std::thread::spawn(move || {
                let Ok(cookies) = w.cookies_for_url(tauri::Url::parse("https://palduels.com").unwrap()) else { return };
                let header = cookies.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; ");
                let shared = handle.state::<Arc<Shared>>();
                if !header.is_empty() && secure::store(&shared.dir, &header).is_ok() {
                    if let Ok(conn) = shared.db() {
                        let _ = db::meta_set(&conn, "account", &name);
                        // a new sign-in: unchecked until the picks list is read again (straight away)
                        let _ = conn.execute("DELETE FROM meta WHERE key = 'session'", []);
                    }
                    let _ = handle.emit("session", account_of(&shared));
                    shared.bets_now.store(true, Ordering::Relaxed);
                    let _ = handle.emit("account", &name);
                    let _ = w.close();
                }
            });
        })
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn sign_out(app: AppHandle, shared: tauri::State<'_, Arc<Shared>>) {
    secure::clear(&shared.dir);
    if let Ok(conn) = shared.db() {
        let _ = conn.execute("DELETE FROM meta WHERE key IN ('account', 'session')", []);
    }
    let _ = app.emit("account", "");
    let _ = app.emit("session", account_of(&shared));
}

pub fn run() {
    let dir = settings::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    // a fresh install waits for the developer to import a backup or start fresh before fetching anything
    let first_run = db::open(&settings::db_path(&dir))
        .ok()
        .is_some_and(|c| db::is_empty(&c).unwrap_or(false) && db::meta_get(&c, "setup").ok().flatten().is_none());
    let mut sync_state = SyncState::load(&dir);
    if sync_state.name.is_empty() {
        sync_state.name = crate::sync::default_name();
    }
    let learned = db::open(&settings::db_path(&dir)).ok().and_then(|c| learn::load(&c));
    let shared = Arc::new(Shared::new(dir.clone(), AppSettings::load(&dir), sync_state, learned, first_run));
    tauri::Builder::default()
        // one Augur per computer: two copies importing the same calls file at once once stored a call twice. Opening
        // it again opens the one that's running. First, so a second copy stops before anything else starts.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| open_main(app, None)))
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        // the main window opens at the size and place it was last left (the popover and sign-in place themselves)
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(WINDOW_STATE)
                .with_denylist(&["tray", "signin", "kicksignin", "kickchat"])
                .build(),
        )
        .manage(shared.clone())
        // WebView2 resets the zoom when a page loads, and the restored size may arrive before the resize handler is
        // set, so zoom again once the page is in
        .on_page_load(|page, load| {
            if load.event() == PageLoadEvent::Finished && page.label() == "main" {
                fit_zoom(page.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            own_box,
            reroll_open,
            reroll_send,
            live,
            history,
            call_detail,
            bets_view,
            import_bets,
            you_view,
            stake_preview,
            start_fresh,
            backfill_progress,
            species_list,
            species,
            player,
            model_view,
            get_settings,
            save_settings,
            pal_image,
            player_image,
            learned_settings,
            learn_now,
            open_window,
            hide_popover,
            fit_popover,
            quit_app,
            about,
            account,
            sign_in,
            sign_out,
            crate::sync::sync_view,
            crate::sync::sync_set,
            crate::sync::choose_sync_folder,
            crate::sync::backup,
            crate::sync::import_file,
            crate::updates::update_view,
            crate::updates::update_check,
            crate::updates::update_install,
            crate::updates::update_seen,
            crate::autobet::kick_sign_in,
            crate::autobet::kick_sign_out,
            crate::autobet::chat_place,
            zoom_check,
            crate::stream::stream_shot,
            crate::autobet::auto_arm,
            crate::autobet::auto_cancel,
            crate::autobet::auto_view,
            crate::sitecheck::site_health,
            crate::sitecheck::site_check
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let open = MenuItem::with_id(app, "open", "Open Augur", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Augur", true, None::<&str>)?;
            let arm = MenuItem::with_id(app, "autobet", "Arm auto bet", shared.settings.lock().unwrap().auto_bet.enabled, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &arm, &quit])?;
            *shared.arm_item.lock().unwrap() = Some(arm);
            let icon = if cfg!(target_os = "macos") {
                Image::from_bytes(include_bytes!("../icons/tray-template.png"))?
            } else {
                ring_icon(None, true, false)
            };
            let tray = TrayIconBuilder::with_id("augur")
                .icon(icon)
                .icon_as_template(cfg!(target_os = "macos"))
                .tooltip("Augur")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => open_main(app, None),
                    "autobet" => {
                        let shared = app.state::<Arc<Shared>>();
                        let on = !shared.armed.load(Ordering::Relaxed);
                        if let Err(e) = crate::autobet::auto_arm(app.clone(), shared.clone(), on) {
                            notify(app, "Auto bet not armed", &e);
                            open_main(app, Some("settings"));
                        }
                    }
                    "quit" => {
                        app.state::<Arc<Shared>>().stop.store(true, Ordering::Relaxed);
                        remember_window(app);
                        app.exit(0)
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
                    if let TrayIconEvent::Click { rect, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        let app = tray.app_handle();
                        let scale = app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor());
                        let (p, sz) = (rect.position.to_physical::<f64>(scale), rect.size.to_physical::<f64>(scale));
                        *app.state::<Arc<Shared>>().tray_rect.lock().unwrap() = Some([p.x, p.y, sz.width, sz.height]);
                        toggle_popover(app);
                    }
                })
                .build(app)?;
            *shared.tray.lock().unwrap() = Some(tray);
            if let Some(w) = app.get_webview_window("tray") {
                let w2 = w.clone();
                w.on_window_event(move |e| {
                    if let WindowEvent::Focused(false) = e {
                        let _ = w2.hide();
                    }
                });
            }
            if let Some(w) = main_window(app.handle()) {
                let w2 = w.clone();
                w.on_window_event(move |e| match e {
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        remember_window(w2.app_handle());
                        let _ = w2.hide();
                        crate::autobet::hide_chat(w2.app_handle());
                        in_dock(w2.app_handle(), false);
                    }
                    // shown again (from the tray) counts too: a zoom set while it was hidden may not have taken
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Focused(true) => {
                        fit_zoom(w2.app_handle())
                    }
                    _ => {}
                });
                fit_zoom(app.handle());
            }
            // first launch: settings saved, and Live shown
            let first = !shared.dir.join("settings.json").exists();
            if first {
                let _ = shared.settings.lock().unwrap().save(&shared.dir);
            }
            let (h1, s1) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || sync_loop(h1, s1, 0));
            let (hw, sw) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || watchdog(hw, sw));
            let (h2, s2) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || backfill_loop(h2, s2));
            let (h3, s3) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || bets_loop(h3, s3));
            let (h4, s4) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || crate::sync::sync_loop(h4, s4));
            let (h6, s6) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || learn_loop(h6, s6));
            let (h7, s7) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || crate::autobet::auto_loop(h7, s7));
            let (h8, s8) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || crate::stream::stream_loop(h8, s8));
            let (h9, s9) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || crate::sitecheck::health_loop(h9, s9));
            let started = crate::updates::UpdateView::at_start(&shared);
            if let Some(from) = &started.updated_from {
                notify(
                    app.handle(),
                    &format!("Augur updated to {}", started.current),
                    &format!("from {from} · Settings › Updates says what's new"),
                );
            }
            *shared.update.lock().unwrap() = started;
            // the window opens at launch unless Start in the tray is on; restarted by an update, it comes back only
            // if it was open
            let after_update = shared.db().ok().and_then(|conn| {
                let open = db::meta_get(&conn, "reopen_main").ok().flatten();
                let _ = db::meta_set(&conn, "reopen_main", "");
                match open.as_deref() {
                    Some("1") => Some(true),
                    Some("0") => Some(false),
                    _ => None,
                }
            });
            let start_in_tray = shared.settings.lock().unwrap().start_in_tray;
            if first || after_update.unwrap_or(!start_in_tray) {
                open_main(app.handle(), first.then_some("live"));
            }
            let (h5, s5) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || crate::updates::check_loop(h5, s5));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Augur failed to start")
        .run(|app, event| {
            // macOS: clicking Augur in the Dock brings the window back
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                open_main(app, None);
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_zoom_that_didnt_take_is_set_again() {
        // the window opened at 1.56 but the page still at its own 1280 layout (WebView2, first open): set it again
        assert!(super::zoom_off(1.0, 1.56));
        // in step, or near enough (a scrollbar's width), it's left alone
        assert!(!super::zoom_off(1.56, 1.56));
        assert!(!super::zoom_off(1.55, 1.56));
    }

    /// The popover opens above a bottom taskbar, below a top one, and never past the screen's edges.
    #[test]
    fn popover_sits_by_the_tray_and_off_the_taskbar() {
        // 1920x1080 at 100%, taskbar 48px at the bottom: work area 1920x1032, tray icon near the right
        let area = [0.0, 0.0, 1920.0, 1032.0];
        let (x, y) = super::popover_spot([1700.0, 1040.0, 32.0, 32.0], area, [340.0, 600.0], 1.0);
        assert_eq!((x, y), (1546.0, 1032.0 - 600.0 - 4.0), "above the taskbar, clamped to the work area");
        assert!(y + 600.0 <= 1032.0);
        // a tray icon at the far right edge: kept 8px inside
        let (x, _) = super::popover_spot([1900.0, 1040.0, 20.0, 32.0], area, [340.0, 400.0], 1.0);
        assert_eq!(x, 1920.0 - 340.0 - 8.0);
        let (_, y) = super::popover_spot([1700.0, 1040.0, 32.0, 32.0], area, [340.0, 400.0], 1.0);
        assert_eq!(y, 1032.0 - 400.0 - 4.0, "just above the taskbar (the icon sits on it, below the work area)");
        // taskbar at the top at 150%: below it
        let (_, y) = super::popover_spot([1700.0, 0.0, 48.0, 48.0], [0.0, 72.0, 1920.0, 1008.0], [510.0, 900.0], 1.5);
        assert_eq!(y, 72.0 + 6.0, "just below the taskbar (4px, scaled to 150%)");
    }
    /// macOS draws the menu bar icon from its transparency alone, so an icon with no transparent pixels shows as a
    /// white square.
    #[test]
    fn the_menu_bar_icon_is_a_shape_on_transparent() {
        let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png")).unwrap();
        let alpha: Vec<u8> = icon.rgba().chunks(4).map(|p| p[3]).collect();
        let clear = alpha.iter().filter(|&&a| a == 0).count();
        let solid = alpha.iter().filter(|&&a| a > 128).count();
        assert!(clear > alpha.len() / 2 && solid > alpha.len() / 10, "{clear} clear and {solid} solid of {} pixels", alpha.len());
    }
}
