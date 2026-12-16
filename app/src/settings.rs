//! The app's settings, kept as JSON next to the database, and where everything lives.

use augur_engine::autobet::{self, AutoBetSettings};
use augur_engine::model::Settings as ModelSettings;
use augur_engine::stake::StakeSettings;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// ~/Library/Application Support/Augur on macOS, %APPDATA%\Augur on Windows. The app and the command line share it.
pub fn data_dir() -> PathBuf {
    std::env::var_os("AUGUR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("Augur"))
}

pub fn db_path(dir: &Path) -> PathBuf {
    dir.join("augur.db")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// seconds between checks while a duel is up (the site's own page checks every 2s)
    pub poll_secs: u64,
    /// when set, each check waits a random time from `poll_secs` up to this many seconds instead
    pub poll_max_secs: Option<u64>,
    /// show the pick next to the menu bar icon (macOS) / as the tray ring (Windows)
    pub tray_pick: bool,
    pub notify_new_pick: bool,
    pub notify_result: bool,
    pub launch_at_login: bool,
    /// at launch, only the tray icon appears (off: the window opens too)
    pub start_in_tray: bool,
    /// voices shown, in order: Yoda, Gollum, Dr. Rockso, Scooby-Doo, Wayne
    pub voices: Vec<String>,
    pub default_voice: String,
    /// show the chat lines and their copy button (in the tray and on Live)
    pub chat_lines: bool,
    pub include_chance: bool,
    /// your Kick name, for your pal box and rivals (public, no sign-in needed)
    pub kick_name: String,
    /// the stream's IV reroll command and its cost, once known
    pub reroll_command: String,
    pub reroll_cost: Option<u64>,
    /// fetch past duels and tapes in the background (never while a duel is up)
    pub backfill: bool,
    /// look for a newer Augur shortly after starting and every 6 hours
    pub check_updates: bool,
    /// download a newer Augur as soon as it's found, so Restart to update is instant (installing waits for the click)
    pub auto_update: bool,
    /// read your picks list (signed in) to track your bets against Augur's calls
    pub import_bets: bool,
    pub staking: StakeSettings,
    /// the model tunes itself from the duels and calls (Model tab); off: it uses `model` as you set it
    pub model_auto: bool,
    /// your own model settings, used only while `model_auto` is off
    pub model: ModelSettings,
    /// Settings › Auto bet (kept on each computer: only one should bet)
    pub auto_bet: AutoBetSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            poll_secs: 5,
            poll_max_secs: None,
            tray_pick: true,
            notify_new_pick: false,
            notify_result: true,
            launch_at_login: false,
            start_in_tray: false,
            voices: augur_engine::voices::VOICES.iter().map(|v| v.to_string()).collect(),
            default_voice: "Yoda".into(),
            chat_lines: true,
            include_chance: true,
            kick_name: String::new(),
            reroll_command: String::new(),
            reroll_cost: None,
            backfill: true,
            check_updates: true,
            auto_update: true,
            import_bets: true,
            staking: StakeSettings::default(),
            model_auto: true,
            model: ModelSettings::default(),
            auto_bet: AutoBetSettings::default(),
        }
    }
}

impl AppSettings {
    /// The model settings to predict with: what the model learned (built-in values until its first run), or your
    /// own while self-tuning is off.
    pub fn model_for(&self, learned: Option<&ModelSettings>) -> ModelSettings {
        if self.model_auto {
            learned.cloned().unwrap_or_default()
        } else {
            self.model.clone()
        }
    }

    /// How long to wait before the next check while a duel is up: `poll_secs`, or a random time in the range.
    /// `roll` is a random number in 0..1.
    pub fn poll_wait(&self, roll: f64) -> std::time::Duration {
        let min = self.poll_secs.max(2) as f64;
        let max = self.poll_max_secs.map_or(min, |m| (m as f64).max(min));
        std::time::Duration::from_millis(((min + (max - min) * roll.clamp(0.0, 1.0)) * 1000.0) as u64)
    }

    pub fn load(dir: &Path) -> Self {
        let mut s: Self =
            std::fs::read_to_string(dir.join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        // a copy at the old default never chose it: it gets the new one (the change syncs to the other computers)
        if s.auto_bet.max_credits_per_day == autobet::OLD_MAX_CREDITS_PER_DAY {
            s.auto_bet.max_credits_per_day = autobet::MAX_CREDITS_PER_DAY;
        }
        s.rename_old_voice();
        s
    }

    /// Wayne took Daffy Duck's place: a copy that showed or defaulted to Daffy gets Wayne.
    pub fn rename_old_voice(&mut self) {
        let (old, new) = augur_engine::voices::OLD_VOICE;
        for v in self.voices.iter_mut().chain(std::iter::once(&mut self.default_voice)) {
            if v == old {
                *v = new.into();
            }
        }
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("settings.json"), serde_json::to_string_pretty(self).unwrap()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daffy_duck_becomes_wayne() {
        let mut s =
            AppSettings { voices: vec!["Yoda".into(), "Daffy Duck".into()], default_voice: "Daffy Duck".into(), ..Default::default() };
        s.rename_old_voice();
        assert_eq!((s.voices, s.default_voice.as_str()), (vec!["Yoda".to_string(), "Wayne".to_string()], "Wayne"));
    }

    #[test]
    fn polling_waits_in_the_range() {
        let fixed = AppSettings { poll_secs: 5, ..Default::default() };
        assert_eq!(fixed.poll_wait(0.9).as_secs(), 5);
        let range = AppSettings { poll_secs: 4, poll_max_secs: Some(10), ..Default::default() };
        assert_eq!(range.poll_wait(0.0).as_secs(), 4);
        assert_eq!(range.poll_wait(0.5).as_secs(), 7);
        assert_eq!(range.poll_wait(1.0).as_secs(), 10);
        let upside_down = AppSettings { poll_secs: 8, poll_max_secs: Some(3), ..Default::default() };
        assert_eq!(upside_down.poll_wait(0.7).as_secs(), 8, "a max under the min is the min");
        assert_eq!(AppSettings { poll_secs: 0, ..Default::default() }.poll_wait(0.0).as_secs(), 2, "never faster than 2s");
    }

    #[test]
    fn the_old_daily_credits_default_moves_to_the_new_one() {
        let dir = std::env::temp_dir().join(format!("augur-settings-{}", std::process::id()));
        let at = |credits: u64| {
            let mut s = AppSettings::default();
            s.auto_bet.max_credits_per_day = credits;
            s.save(&dir).unwrap();
            AppSettings::load(&dir).auto_bet.max_credits_per_day
        };
        assert_eq!(at(autobet::OLD_MAX_CREDITS_PER_DAY), autobet::MAX_CREDITS_PER_DAY);
        assert_eq!(at(60_000), 60_000, "a limit someone chose stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
