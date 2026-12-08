// SPDX-License-Identifier: AGPL-3.0-only
//! The opt-in desktop frame, which every open window takes at once
//! (LOOK-035), as the title bar's window menu also offers it.

use ox_core::settings::PreferencesUpdate;

use super::bindings::PreferenceBinding;
use super::row::{ControlName, SettingRow};
use super::search::RowText;
use super::SettingsPage;

const SYSTEM_WINDOW_DECORATIONS: RowText = RowText {
    title: "Use system window decorations",
    description: "Use your desktop's title bar and window buttons, with the tabs below them. Open \
                  windows change at once. Where the desktop draws no title bars, GTK draws a standard \
                  one.",
    keywords: "appearance layout frame border borders titlebar title bar desktop native system \
               decorations KDE KWin GNOME Wayland X11 CSD SSD minimize maximize close",
};

/// The searchable, keyboard-accessible Appearance > Window and layout switch.
pub(super) fn row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(SYSTEM_WINDOW_DECORATIONS);
    let switch = page.preference_switch(PreferenceBinding {
        read: |preferences| preferences.system_window_decorations,
        write: |on| PreferencesUpdate {
            system_window_decorations: Some(on),
            ..PreferencesUpdate::default()
        },
    });
    row.add_control(&switch, ControlName::RowTitle);
    row
}
