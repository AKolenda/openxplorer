// SPDX-License-Identifier: AGPL-3.0-only
//! The contents of `settings.json` and the limits each list obeys.
//!
//! Ports the `Settings.data` layout of `v2.0.0:desktop/core.py`. Field order
//! matches the Python dictionaries, so both applications write the same
//! file layout. The preferences themselves are in the `preferences` module.

use serde::Serialize;

use super::preferences::Preferences;
use super::shared_list::SharedList;

/// Format version written to `settings.json`.
const SETTINGS_VERSION: u32 = 2;

/// Most Quick access pins, and most mapped shares, kept.
pub(super) const MAX_BOOKMARKS: usize = 200;

/// Most recent files kept.
pub(super) const MAX_RECENT: usize = 30;

/// Most hidden Quick access locations kept.
pub(super) const MAX_HIDDEN: usize = 200;

/// Longest Quick access order kept.
pub(super) const MAX_ORDER: usize = 400;

/// Longest recent-file name kept, in characters.
pub(super) const MAX_NAME_CHARS: usize = 512;

/// Longest recent-file type kept, in characters.
const MAX_TYPE_CHARS: usize = 200;

/// A saved location: a Quick access pin or a mapped network share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bookmark {
    /// Canonical location URI.
    pub uri: String,
    /// Sidebar label; at most 120 characters, no control characters.
    pub label: String,
}

/// A recently opened file, shown on the Home page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentEntry {
    /// Canonical file URI.
    pub uri: String,
    /// Display name, at most 512 characters when read back.
    pub name: String,
    /// Human-readable type, for example "PDF Document".
    #[serde(rename = "type")]
    pub type_label: String,
    /// Always `false` when read back: only files are remembered.
    pub is_dir: bool,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, seconds since the Unix epoch.
    pub modified: u64,
    /// When the file was opened, seconds since the Unix epoch, so the
    /// desktop's "retain history" limit can forget it (SAFE-022). Entries
    /// the Python app wrote have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened: Option<u64>,
}

impl RecentEntry {
    /// Whether forgetting the files opened before `opened_before` keeps
    /// this one: only a file opened since then is kept, and `None` keeps
    /// none (SAFE-022).
    pub fn is_kept_by(&self, opened_before: Option<u64>) -> bool {
        opened_before.is_some_and(|cutoff| self.opened.is_some_and(|opened| opened >= cutoff))
    }

    /// This entry as `settings.json` keeps it.
    ///
    /// Safety rule "recent entries are bounded" (SAFE-018; the slicing in
    /// `Settings.__init__`, core.py): the name and type are cut to 512 and
    /// 200 characters, and the entry is never a folder, because only opened
    /// files are remembered.
    pub(super) fn into_stored(self) -> Self {
        Self {
            name: first_chars(&self.name, MAX_NAME_CHARS),
            type_label: first_chars(&self.type_label, MAX_TYPE_CHARS),
            is_dir: false,
            ..self
        }
    }
}

/// The validated contents of `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsData {
    /// Quick access pins, in the order they were added.
    pub pins: SharedList<Bookmark>,
    /// Mapped network shares.
    pub shares: SharedList<Bookmark>,
    /// Quick access locations the user unpinned, including known folders.
    pub hidden_quick: SharedList<String>,
    /// The Quick access order the user dragged into place.
    pub quick_order: SharedList<String>,
    /// Recently opened files, newest first.
    pub recent: SharedList<RecentEntry>,
    /// Preferences.
    pub preferences: Preferences,
}

impl SettingsData {
    /// The file contents as a JSON value, in the layout both apps write.
    ///
    /// # Panics
    ///
    /// Never: the data holds only strings, numbers, flags and lists.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self.file_layout()).expect("settings data holds only strings, numbers and lists")
    }

    /// The file contents as pretty-printed JSON with a final newline,
    /// matching Python's `json.dump(..., indent=2)` key order.
    ///
    /// # Panics
    ///
    /// Never: the data holds only strings, numbers, flags and lists.
    pub(super) fn to_file_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(&self.file_layout())
            .expect("settings data holds only strings, numbers and lists");
        text.push('\n');
        text
    }

    /// The data with the format version, in the order the file lists it.
    fn file_layout(&self) -> FileLayout<'_> {
        FileLayout {
            version: SETTINGS_VERSION,
            pins: &self.pins,
            shares: &self.shares,
            hidden_quick: &self.hidden_quick,
            quick_order: &self.quick_order,
            recent: &self.recent,
            preferences: &self.preferences,
        }
    }
}

/// `settings.json` field order as the Python app writes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileLayout<'a> {
    version: u32,
    pins: &'a [Bookmark],
    shares: &'a [Bookmark],
    hidden_quick: &'a [String],
    quick_order: &'a [String],
    recent: &'a [RecentEntry],
    preferences: &'a Preferences,
}

/// The first `limit` characters of `text`, like Python's `text[:limit]`.
fn first_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::super::ViewScope;
    use super::*;

    /// parity: SET-012
    #[test]
    fn file_text_uses_the_python_layout() {
        let text = SettingsData::default().to_file_text();

        let top_level_keys: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("  \""))
            .map(|line| line.trim().split('"').nth(1).unwrap())
            .collect();

        assert_eq!(
            top_level_keys,
            [
                "version",
                "pins",
                "shares",
                "hiddenQuick",
                "quickOrder",
                "recent",
                "preferences"
            ]
        );
        assert!(text.ends_with("}\n"));
    }

    /// The app copies the settings for every question about one of them, so
    /// a copy takes none of the lists that grow with use, and changing it
    /// changes no other copy.
    #[test]
    fn a_copy_shares_the_long_lists_until_one_side_changes() {
        let mut data = SettingsData::default();
        data.pins.push(Bookmark {
            uri: "file:///home/demo/Projects".into(),
            label: "Projects".into(),
        });
        data.shares.clone_from(&data.pins);
        data.hidden_quick.push("file:///home/demo/Music".into());
        data.quick_order.push("file:///home/demo/Projects".into());
        data.preferences
            .favorites
            .push("file:///home/demo/plan.pdf".into());
        let style = data.preferences.view_for("file:///home/demo/Projects");
        data.preferences
            .remember_view("file:///home/demo/Projects", style, ViewScope::Folder);

        let mut copy = data.clone();

        assert_eq!(copy.pins.as_ptr(), data.pins.as_ptr());
        assert_eq!(copy.shares.as_ptr(), data.shares.as_ptr());
        assert_eq!(copy.hidden_quick.as_ptr(), data.hidden_quick.as_ptr());
        assert_eq!(copy.quick_order.as_ptr(), data.quick_order.as_ptr());
        let (copied, kept) = (&copy.preferences, &data.preferences);
        assert_eq!(copied.favorites.as_ptr(), kept.favorites.as_ptr());
        assert_eq!(kept.folder_views.len(), 1);
        assert_eq!(copied.folder_views.as_ptr(), kept.folder_views.as_ptr());

        copy.pins[0].label = "Renamed".into();
        copy.preferences.folder_views.clear();
        assert_eq!(data.pins[0].label, "Projects");
        assert_eq!(data.preferences.folder_views.len(), 1);
    }

    /// parity: SAFE-018, HOME-011
    #[test]
    fn a_stored_recent_entry_is_a_bounded_file() {
        let opened = RecentEntry {
            uri: "file:///tmp/long".into(),
            name: "n".repeat(600),
            type_label: "t".repeat(300),
            is_dir: true,
            size: 7,
            modified: 9,
            opened: None,
        };

        let stored = opened.clone().into_stored();

        assert_eq!(stored.name.chars().count(), MAX_NAME_CHARS);
        assert_eq!(stored.type_label.chars().count(), MAX_TYPE_CHARS);
        assert!(!stored.is_dir);
        assert_eq!((stored.uri, stored.size, stored.modified), (opened.uri, 7, 9));
    }
}
