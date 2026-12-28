//! Keeping an eye on palduels.com's pages: while any of Augur's readers doesn't recognise its page
//! (`augur_engine::health`), a journal line when it starts and stops, and a warning over every tab, in the tray and in
//! Settings › Account. Once a day, at a quiet moment, the site check reads one page of each kind, so a change shows
//! the day the site makes it rather than when a call needs the page.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Emitter};

use crate::app::{now_ms, signed_in, Shared};
use crate::journal;
use augur_engine::db;
use augur_engine::health::{self, Checked, Status};

/// How often the site check runs: a dozen pages, one at a time.
const CHECK_EVERY_MS: u64 = 24 * 3_600_000;
/// The first check waits for the app to settle (the live loop, the picks read) after it starts.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(180);
/// How often the readers' record is looked at for a change to tell the windows about.
const WATCH_EVERY: Duration = Duration::from_secs(20);

/// Watches the readers' record and runs the daily site check.
pub fn health_loop(app: AppHandle, shared: Arc<Shared>) {
    let started = std::time::Instant::now();
    let mut was: Vec<String> = vec![];
    while !shared.stop.load(Ordering::Relaxed) {
        let broken: Vec<String> = health::broken().into_iter().map(|s| s.page).collect();
        if broken != was {
            for page in broken.iter().filter(|p| !was.contains(p)) {
                let used = health::broken().into_iter().find(|s| &s.page == page).map(|s| s.used_for).unwrap_or_default();
                journal::line(&shared.dir, &format!("palduels.com changed {page}: Augur doesn't recognise it (affects {used})"));
            }
            for page in was.iter().filter(|p| !broken.contains(p)) {
                journal::line(&shared.dir, &format!("reading {page} again"));
            }
            let _ = app.emit("site_health", health::statuses());
            was = broken;
        }
        let last: u64 =
            shared.db().ok().and_then(|c| db::meta_get(&c, "site_check_at").ok().flatten()).and_then(|v| v.parse().ok()).unwrap_or(0);
        let due = started.elapsed() >= FIRST_CHECK_AFTER && now_ms().saturating_sub(last) > CHECK_EVERY_MS;
        // between fights: a duel up has the site's attention (and Augur's lookups)
        if due && !shared.busy.load(Ordering::Relaxed) {
            run_check(&app, &shared);
        }
        std::thread::sleep(WATCH_EVERY);
    }
}

/// Every reader seen this run and whether it recognises its page.
#[tauri::command]
pub fn site_health() -> Vec<Status> {
    health::statuses()
}

/// Runs the site check now (Settings › Account › Check now). Reads about a dozen pages, a second or so apart.
#[tauri::command]
pub async fn site_check(app: AppHandle, shared: tauri::State<'_, Arc<Shared>>) -> Result<Vec<Checked>, String> {
    let shared = shared.inner().clone();
    tauri::async_runtime::spawn_blocking(move || run_check(&app, &shared)).await.map_err(|e| e.to_string())
}

fn run_check(app: &AppHandle, shared: &Shared) -> Vec<Checked> {
    let account = signed_in(shared).map(|(name, cookie)| (name.to_lowercase(), cookie));
    let checked = health::check(account.as_ref().map(|(n, c)| (n.as_str(), c.as_str())));
    if let Ok(conn) = shared.db() {
        let _ = db::meta_set(&conn, "site_check_at", &now_ms().to_string());
    }
    let _ = app.emit("site_health", health::statuses());
    checked
}
