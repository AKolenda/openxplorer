// SPDX-License-Identifier: AGPL-3.0-only
//! Whether the hint that the settings search moved is still due.
//!
//! The settings search used to be a field on the Settings page; it is the
//! window's search box now. A profile that had the earlier Settings is
//! told so once, the first time Settings opens (`settings_column.rs`). A
//! profile created by this start of the app never had the old field, so
//! it is marked as having seen the hint before its settings file is first
//! written.

use gtk::subclass::prelude::*;
use ox_core::settings::{PreferencesUpdate, Settings};

use super::AppContext;

impl AppContext {
    /// At the start of the app, before anything saves the settings: a
    /// profile without a settings file is new and never sees the hint.
    pub(crate) fn skip_search_hint_in_a_new_profile(&self) {
        let file = self.settings_directory().join(Settings::FILE_NAME);
        if !file.exists() {
            self.dismiss_search_hint();
        }
    }

    /// Whether the hint has yet to be shown and put away.
    pub(crate) fn search_hint_due(&self) -> bool {
        let seen = self.settings_data().preferences.settings_search_hint_seen;
        !seen && !self.imp().search_hint_seen.get()
    }

    /// Never shows the hint again.
    pub(crate) fn dismiss_search_hint(&self) {
        self.imp().search_hint_seen.set(true);
        self.remember_preferences(PreferencesUpdate {
            settings_search_hint_seen: Some(true),
            ..PreferencesUpdate::default()
        });
    }
}
