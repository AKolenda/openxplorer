// SPDX-License-Identifier: AGPL-3.0-only
//! When the prompt to make the app the default file explorer may show:
//! once per start of the app, in its first window, while General ▸ Start
//! up leaves "Ask to make `OpenXplorer` the default file explorer" on and
//! "Remind me later" is not holding it off. Whether the app already is the
//! default is read by the window ([`crate::window::BrowserWindow`]).

use gtk::subclass::prelude::*;
use ox_core::settings::{Preferences, PreferencesUpdate};

use super::AppContext;

/// How long "Remind me later" holds the prompt off: 14 days, in seconds.
pub(crate) const SNOOZE_SECONDS: u64 = 14 * 24 * 60 * 60;

/// Whether `preferences` let the prompt ask at `now`, in seconds since
/// the Unix epoch: asking is on, and no snooze holds it off. A snooze
/// further away than [`SNOOZE_SECONDS`], left by a clock that was set
/// back since, does not hold it off. Pure Windows mode turned on by a
/// build without the setting remembers nothing of it, and asking then
/// stays off, as its Windows value.
pub(crate) fn may_ask(preferences: &Preferences, now: u64) -> bool {
    let until = preferences.default_prompt_snooze_until;
    let snoozed = now < until && until - now <= SNOOZE_SECONDS;
    let windows_mode_without_it = preferences
        .windows_mode_before
        .as_ref()
        .is_some_and(|before| !before.contains_key(ASK_KEY));
    preferences.ask_to_make_default && !snoozed && !windows_mode_without_it
}

/// The setting's key in `settings.json` and Pure Windows mode's memory.
const ASK_KEY: &str = "askToMakeDefault";

/// The time now, in seconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl AppContext {
    /// Lets the first window of this start offer the prompt: an
    /// interactive start of the app calls this, never a snapshot or a
    /// test.
    pub(crate) fn arm_default_prompt(&self) {
        self.imp().default_prompt_due.set(true);
    }

    /// Whether the prompt waits for a window this session.
    pub(crate) fn default_prompt_due(&self) -> bool {
        self.imp().default_prompt_due.get()
    }

    /// Keeps the prompt from showing this session: a start for Settings or
    /// for another app's Open or Save dialog never asks.
    pub(crate) fn skip_default_prompt(&self) {
        self.imp().default_prompt_due.set(false);
    }

    /// Takes the prompt for one window: true at most once a session, when
    /// it is due and the preferences let it ask at `now`.
    pub(crate) fn take_default_prompt(&self, now: u64) -> bool {
        let due = self.imp().default_prompt_due.replace(false);
        due && may_ask(&self.settings_data().preferences, now)
    }

    /// "Remind me later", Escape or closing the prompt: it waits
    /// [`SNOOZE_SECONDS`] from `now`.
    pub(crate) fn snooze_default_prompt(&self, now: u64) {
        self.remember_preferences(PreferencesUpdate {
            default_prompt_snooze_until: Some(now.saturating_add(SNOOZE_SECONDS)),
            ..PreferencesUpdate::default()
        });
    }

    /// "Don't ask again": turns the Start up setting off.
    pub(crate) fn stop_asking_to_make_default(&self) {
        self.remember_preferences(PreferencesUpdate {
            ask_to_make_default: Some(false),
            ..PreferencesUpdate::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn preferences(ask: bool, snooze_until: u64) -> Preferences {
        Preferences {
            ask_to_make_default: ask,
            default_prompt_snooze_until: snooze_until,
            ..Preferences::default()
        }
    }

    /// The prompt asks by default, never once "Don't ask again" or Pure
    /// Windows mode turned asking off, and not for 14 days after "Remind
    /// me later"; a snooze left further away by a clock set back does not
    /// hold it off.
    #[test]
    fn the_prompt_asks_unless_turned_off_or_snoozed() {
        assert!(may_ask(&Preferences::default(), NOW), "on by default");
        assert!(!may_ask(&preferences(false, 0), NOW), "Don't ask again");
        let snoozed = NOW + SNOOZE_SECONDS;
        assert!(!may_ask(&preferences(true, snoozed), NOW), "Remind me later");
        assert!(
            !may_ask(&preferences(true, snoozed), snoozed - 1),
            "until the 14 days are over"
        );
        assert!(
            may_ask(&preferences(true, snoozed), snoozed),
            "then it asks again"
        );
        assert!(
            may_ask(&preferences(true, NOW + SNOOZE_SECONDS + 1), NOW),
            "a snooze from a clock set back"
        );
    }

    /// Pure Windows mode turned on before the setting existed keeps the
    /// prompt away; turned on since, the setting says.
    #[test]
    fn pure_windows_mode_from_before_the_setting_does_not_ask() {
        let earlier = Preferences {
            windows_mode_before: Some(serde_json::Map::from_iter([(
                "homeQuickAccess".to_owned(),
                serde_json::Value::Bool(false),
            )])),
            ..Preferences::default()
        };
        assert!(!may_ask(&earlier, NOW));
        let mut since = earlier.clone();
        since
            .windows_mode_before
            .as_mut()
            .expect("remembered")
            .insert(ASK_KEY.to_owned(), serde_json::Value::Bool(true));
        assert!(may_ask(&since, NOW), "the row turned back on");
    }
}
