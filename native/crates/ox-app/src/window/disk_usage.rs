// SPDX-License-Identifier: AGPL-3.0-only
//! What the browser window does for Analyze disk usage…: where it offers
//! it, its two actions, and the right-click menu of the analyzer's list
//! and treemap.
//!
//! The analyzer is the app's own; Windows 11 File Explorer has none, so it
//! is offered only while Settings' "Show Analyze disk usage in menus" and
//! the app's own commands are on, which Pure Windows mode turns off. The
//! window itself is [`crate::disk_usage::DiskUsageWindow`].

use gtk::gdk;
use gtk::prelude::*;
use ox_core::location::{is_smb_server, split_location, LocationKind};

use super::actions::{plain_action, text_action};
use super::menu_popover::{MenuEntry, MenuItem, MenuPopover};
use super::{BrowserWindow, WindowAction};
use crate::disk_usage::DiskUsageWindow;
use crate::icons::Icon;

impl BrowserWindow {
    /// Adds Analyze disk usage… for the current folder and for a folder or
    /// drive given as the string target.
    pub(super) fn install_disk_usage_actions(&self) {
        self.add_action_entries([
            plain_action(WindowAction::AnalyzeDiskUsage, |window| {
                if let Some(uri) = window.current_uri() {
                    window.analyze_disk_usage(&uri);
                }
            }),
            text_action(
                WindowAction::AnalyzeDiskUsageOf,
                BrowserWindow::analyze_disk_usage,
            ),
        ]);
    }

    /// Whether the menus offer Analyze disk usage… for the folder or drive
    /// at `uri`: Settings' switch and the app's own commands are on, and
    /// the location is one a size scan can read.
    pub(crate) fn offers_disk_usage(&self, uri: &str) -> bool {
        let preferences = &self.context().settings_data().preferences;
        preferences.disk_usage_analyzer && preferences.own_menu_commands && can_analyze(uri)
    }

    /// Opens the analyzer at the folder or drive `uri`, or brings its
    /// window forward when one already shows it.
    pub(crate) fn analyze_disk_usage(&self, uri: &str) {
        if !self.context().settings_data().preferences.disk_usage_analyzer || !can_analyze(uri) {
            return;
        }
        DiskUsageWindow::open(self, uri);
    }
}

/// Whether a disk-usage scan can read the folder at `uri`: a folder on this
/// computer, a share (not a whole server), a device or another network
/// location; not a page such as This PC, the inside of an archive, a
/// search or the Recycle Bin.
fn can_analyze(uri: &str) -> bool {
    let Ok(parts) = split_location(uri) else {
        return false;
    };
    match parts.kind() {
        LocationKind::Local | LocationKind::Device | LocationKind::Remote => true,
        LocationKind::Smb => !is_smb_server(uri),
        LocationKind::Cloud | LocationKind::Other => false,
    }
}

/// The right-click menu of an item in the analyzer, in the analyzer window
/// that owns `anchor`, pointing at `x`, `y` in `anchor`: Open in new tab
/// for a folder, Show in folder, Move to Recycle Bin and Properties. The
/// analyzer window runs them, by these actions' names.
pub(crate) fn popup_item_menu(anchor: &impl IsA<gtk::Widget>, uri: &str, is_folder: bool, x: f64, y: f64) {
    let menu = MenuPopover::kept_by(anchor, "disk-usage-menu");
    menu.set_entries(item_menu_entries(uri, is_folder));
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    menu.popup();
}

/// The lines of [`popup_item_menu`].
fn item_menu_entries(uri: &str, is_folder: bool) -> Vec<MenuEntry> {
    let item = |label: &str, glyph: Icon, action: WindowAction| -> MenuEntry {
        MenuItem::with_text_target(label, glyph, action, uri).into()
    };
    let mut entries = Vec::new();
    if is_folder {
        entries.push(item(
            &ox_core::i18n::gettext("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
        ));
    }
    entries.extend([
        item(
            &ox_core::i18n::gettext("Show in folder"),
            Icon::Folder,
            WindowAction::OpenFileLocationOf,
        ),
        item(
            &ox_core::i18n::gettext("Move to Recycle Bin"),
            Icon::Delete,
            WindowAction::TrashFolder,
        ),
        MenuEntry::Divider,
        item(
            &ox_core::i18n::gettext("Properties"),
            Icon::Wrench,
            WindowAction::PropertiesOf,
        ),
    ]);
    entries
}

/// The names of the actions [`popup_item_menu`]'s lines run, which the
/// analyzer window adds with a string target: Open in new tab, Show in
/// folder, Move to Recycle Bin and Properties.
pub(crate) const ITEM_MENU_ACTIONS: [WindowAction; 4] = [
    WindowAction::OpenTab,
    WindowAction::OpenFileLocationOf,
    WindowAction::TrashFolder,
    WindowAction::PropertiesOf,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    #[test]
    fn a_folder_opens_in_a_tab_and_a_file_does_not() {
        let folder = item_menu_entries("file:///srv/media/Videos", true);
        let file = item_menu_entries("file:///srv/media/clip.mkv", false);

        assert_eq!(
            labels(&folder),
            [
                "Open in new tab",
                "Show in folder",
                "Move to Recycle Bin",
                "-",
                "Properties"
            ]
        );
        assert_eq!(
            labels(&file),
            ["Show in folder", "Move to Recycle Bin", "-", "Properties"]
        );
    }

    #[test]
    fn only_locations_a_scan_can_read_are_analyzed() {
        assert!(can_analyze("file:///srv/media"));
        assert!(can_analyze("smb://nas.example/share"));
        assert!(can_analyze("sftp://files.example/home"));
        assert!(!can_analyze("smb://nas.example"));
        assert!(!can_analyze("trash:///"));
        assert!(!can_analyze("recent:///"));
    }
}
