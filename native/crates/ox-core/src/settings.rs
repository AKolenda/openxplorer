// SPDX-License-Identifier: AGPL-3.0-only
//! Shared settings in `$XDG_CONFIG_HOME/winspace/settings.json`.
//!
//! Ports `Settings` in `v2.0.0:desktop/core.py`, on the private storage of
//! `crate::private_storage` (`v2.0.0:desktop/private_storage.py`). The Python
//! application and this one use the same file, so the protocol matches
//! exactly:
//!
//! * Reading validates against a whitelist and never fails: unreadable
//!   input yields safe defaults plus a [`warning`](Settings::warning).
//! * Every change takes an exclusive `flock` on `settings.lock`, re-reads
//!   the file, applies the change and atomically replaces the file with a
//!   private (0600) copy in a private (0700) directory. Symlinked or
//!   hard-linked settings files are refused, never followed.
//! * Everything the Python app keeps (including `contextMenu`,
//!   `networkInterval`, `autoIndex` and `columnWidths`) is read and written
//!   back, so a change made here never erases a Python setting.
//!
//! One rule goes beyond the Python app: a change never erases a settings
//! file that could not be read completely. It is first renamed to
//! `settings.json.unreadable-…` beside the new file, and the
//! [`warning`](Settings::warning) says where it went. A file private storage
//! refuses is never renamed: the change fails instead.
//!
//! The submodules split the work: `read` reads the file, `mutate` holds
//! the changes, and `save` locks and writes. [`backup`] writes the
//! settings to a file of their own and reads them back. Reading and saving rely on
//! the private-storage rules of `crate::private_storage`.
//!
//! The `winspace` directory name is a compatibility contract; do not rename
//! it.

pub mod backup;
mod choices;
mod error;
mod file_icons;
mod labels;
mod model;
mod mutate;
mod pane_options;
mod preferences;
mod python_conversions;
mod read;
mod save;
mod shared_list;
mod shortcuts;
mod stored_location;
#[cfg(test)]
mod test_support;
mod tree_options;
mod view_options;
mod view_properties;
mod windows_mode;

use std::path::{Path, PathBuf};

pub use crate::private_storage::{StorageError, StorageRefusal};
pub use crate::transfer::{CopyVerify, COPY_SPEED_LIMITS};
pub use choices::{
    Appearance, ColumnHeaderStyle, ContextMenu, EmptySpaceDoubleClick, IconSpacing, StripPosition, Theme,
    View, ZipOpening,
};
pub use error::SettingsError;
pub use file_icons::{
    file_name_ending, is_file_icon, is_file_icon_kind, FileIcons, FILE_ICON_ARTS, FILE_ICON_KINDS,
    MAX_FILE_ICONS,
};
pub use model::{Bookmark, RecentEntry, SettingsData};
pub use mutate::{BookmarkAction, BookmarkKind, BookmarkRequest};
pub use pane_options::DetailsPaneOptions;
pub use preferences::{
    favorite_key, gallery_folder_key, own_style_place, Column, ColumnWidth, ColumnWidths, Preferences,
    PreferencesUpdate, WindowSize, DEFAULT_TEXT_SIZE, DETAILS_PANE_WIDTHS, DETAILS_PREVIEW_HEIGHTS,
    NETWORK_INTERVALS, SIDEBAR_ICON_SIZES, SIDEBAR_WIDTHS, TEXT_SIZES, WINDOW_HEIGHTS, WINDOW_WIDTHS,
};
pub use shared_list::SharedList;
pub use shortcuts::{
    is_shortcut_command, is_shortcut_key, CustomShortcuts, MAX_CUSTOM_SHORTCUTS, MAX_KEYS_PER_COMMAND,
};
pub use view_options::{ViewOptions, DEFAULT_DETAILS_COLUMNS, PREVIEW_SIZE_LIMIT};
pub use windows_mode::{
    differing, turn_off, turn_on, windows_mode, WindowsMode, WindowsModeChange, WindowsSetting,
    WINDOWS_SETTINGS,
};

pub use tree_options::FolderTreeOptions;
pub use view_properties::{
    may_remember, saved_style_for, template_for, FolderTemplate, FolderView, SubfolderStyle, ViewProperties,
    ViewScope, MAX_FOLDER_VIEWS,
};

use crate::location::same_location;
pub(crate) use save::replace_keeping_old;
use save::{replace_private_file, OldFile, SettingsLock};

/// Settings shared by every window of both applications.
///
/// [`data`](Self::data) is the state after the last read or change;
/// [`snapshot`](Self::snapshot) re-reads the file first. Each change method
/// locks, re-reads, validates, applies and saves; on any error the data
/// stays as last read.
#[derive(Debug, Clone)]
pub struct Settings {
    directory: PathBuf,
    data: SettingsData,
    file_state: FileState,
}

/// What the last read or change found out about `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileState {
    /// Read completely, or not created yet.
    Sound,
    /// Read completely, and Pure Windows mode gained settings that a release
    /// since it was turned on registered; the file does not hold them yet.
    LateWindowsSettings,
    /// Not read completely: private storage refused the file or its
    /// directory (a symlink, hard link, FIFO, other owner, or an open that
    /// failed), reading it failed, or its contents are too large, not UTF-8,
    /// not JSON or of the wrong shape. The message says why. What the next
    /// change does with the file is decided by [`FileState::old_file`].
    Unreadable(String),
    /// A change replaced an unreadable file after keeping it as a backup;
    /// the message names the backup.
    BackedUp(String),
}

impl FileState {
    /// What the next change does with the file this state describes.
    ///
    /// Safety rule "never erase unreadable settings" (a gain over
    /// `Settings.save` in core.py): a file that was not read completely is
    /// kept as a backup, whatever stopped the read. Keeping it never moves a
    /// file private storage refuses, because [`replace_private_file`] runs
    /// the same checks and fails before it writes or renames anything. If a
    /// refusal has gone away since the read (an open that failed only once),
    /// the file is still kept rather than replaced by settings that never
    /// came from it. The match names every state, so a new one cannot fall
    /// into [`OldFile::Discard`] unnoticed.
    fn old_file(&self) -> OldFile {
        match self {
            // Safety rule "never erase unreadable settings".
            FileState::Unreadable(_) => OldFile::KeepAsBackup,
            // Read completely, or written by the last change: nothing is lost.
            FileState::Sound | FileState::LateWindowsSettings | FileState::BackedUp(_) => OldFile::Discard,
        }
    }
}

impl Settings {
    /// Name of the settings file inside the settings directory.
    pub const FILE_NAME: &'static str = "settings.json";

    /// Prefix of the temporary files used for atomic saves.
    const TEMPORARY_PREFIX: &'static str = ".settings-";

    /// The default directory: `$XDG_CONFIG_HOME/winspace` or
    /// `~/.config/winspace`.
    pub fn default_directory() -> PathBuf {
        glib::user_config_dir().join("winspace")
    }

    /// Loads settings from `directory`; never fails. A missing file gives
    /// the defaults; anything unreadable gives the defaults plus a warning.
    /// Does not create the directory, but an existing directory and
    /// `settings.json` are made private (0700 / 0600) while they are read,
    /// as `Settings.__init__` in core.py does.
    pub fn open(directory: &Path) -> Self {
        let mut data = SettingsData::default();
        let file_state = read::read_file(directory, &mut data);
        Self {
            directory: directory.to_path_buf(),
            data,
            file_state,
        }
    }

    /// Loads settings from [`default_directory`](Self::default_directory).
    pub fn open_default() -> Self {
        Self::open(&Self::default_directory())
    }

    /// Re-reads the file if it exists; the data and warning are replaced
    /// together. A deleted file keeps the data last read.
    pub fn reload(&mut self) {
        if self.path().exists() {
            *self = Self::open(&self.directory);
        }
    }

    /// The data as last read or changed.
    pub fn data(&self) -> &SettingsData {
        &self.data
    }

    /// Re-reads the file and returns a copy of the current data.
    pub fn snapshot(&mut self) -> SettingsData {
        self.reload();
        self.data.clone()
    }

    /// What the user should be told about the settings file: why the last
    /// read fell back to defaults, or, right after a change replaced an
    /// unreadable file, where that file was kept.
    pub fn warning(&self) -> Option<&str> {
        match &self.file_state {
            FileState::Sound | FileState::LateWindowsSettings => None,
            FileState::Unreadable(message) | FileState::BackedUp(message) => Some(message),
        }
    }

    /// Whether the file is there and could not be read, so these settings
    /// are the defaults and not the user's.
    pub fn is_unreadable(&self) -> bool {
        matches!(self.file_state, FileState::Unreadable(_))
    }

    /// The settings directory.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The path of `settings.json`.
    pub fn path(&self) -> PathBuf {
        self.directory.join(Self::FILE_NAME)
    }

    /// Applies every valid value in `update`, ignores the rest, saves, and
    /// returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Storage`] if private storage refuses the settings
    /// directory, lock or file, or if one of them
    /// cannot be opened or written.
    pub fn update_preferences(&mut self, update: &PreferencesUpdate) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            data.preferences.apply(update);
            Ok(data.preferences.clone())
        })
    }

    /// Turns Pure Windows mode on or off from the preferences as the file
    /// now holds them, so the earlier values it remembers and the objects
    /// it changes in part are read under the lock, after every change
    /// queued before. Returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_windows_mode(&mut self, on: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let update = if on {
                turn_on(&data.preferences)
            } else {
                turn_off(&data.preferences)
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Records the answer to the question of the first start, in one
    /// save: `pure_windows` turns Pure Windows mode on exactly as
    /// [`set_windows_mode`](Self::set_windows_mode) does, the other answer
    /// changes no setting, and either way the question is no longer due.
    /// Returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn answer_first_start_choice(&mut self, pure_windows: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            if pure_windows {
                let update = turn_on(&data.preferences);
                data.preferences.apply(&update);
            }
            data.preferences.first_start_choice_due = false;
            Ok(data.preferences.clone())
        })
    }

    /// Saves the settings the last read added to Pure Windows mode, which a
    /// release since it was turned on registered. Does nothing when there
    /// are none, so they are saved once.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn save_late_windows_settings(&mut self) -> Result<(), SettingsError> {
        if self.file_state == FileState::LateWindowsSettings {
            self.mutate(|_| Ok(()))?;
        }
        Ok(())
    }

    /// Hides or shows the sidebar section saved as `key`, changing only
    /// that key of `hiddenSidebarSections` as the file now holds it, so a
    /// section another window or process hid or showed meanwhile stays
    /// as it set it. Returns the resulting preferences; an invalid key
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_section_hidden(&mut self, key: &str, hidden: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let mut keys = data.preferences.hidden_sidebar_sections.clone();
            keys.retain(|shown| shown != key);
            if hidden {
                keys.push(key.to_owned());
            }
            let update = PreferencesUpdate {
                hidden_sidebar_sections: Some(keys),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Hides or shows the sidebar place at `uri` (Dolphin's "Hide"),
    /// changing only that place of `hiddenSidebarPlaces` as the file now
    /// holds it. Returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_place_hidden(&mut self, uri: &str, hidden: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let mut places = data.preferences.hidden_sidebar_places.clone();
            places.retain(|place| !same_location(place, uri));
            if hidden {
                places.push(uri.to_owned());
            }
            let update = PreferencesUpdate {
                hidden_sidebar_places: Some(places),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Adds the file at `uri` to Favorites, at the end, or removes it
    /// (HOME-014), changing only that entry of `favorites` as the file now
    /// holds it. Favorites change whatever Home shows, as Windows 11's Add
    /// to Favorites always pins to Home's Favorites; Home lists them while
    /// "Open Quick access on Home" is on. Returns the resulting
    /// preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_favorite(&mut self, uri: &str, favorite: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            // Compared and kept in the canonical form, so the address
            // GIO gives the file finds the favorite it added (HOME-014).
            let Some(key) = favorite_key(uri) else {
                return Ok(data.preferences.clone());
            };
            let mut favorites = data.preferences.favorites.to_vec();
            favorites.retain(|kept| favorite_key(kept).as_ref() != Some(&key));
            if favorite {
                favorites.push(key);
            }
            let update = PreferencesUpdate {
                favorites: Some(favorites),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Follows a rename or move of the item at `from` to `to` in Favorites
    /// (HOME-036): a favorite that is that item, or is inside it when it is
    /// a folder, keeps its place in the list under its new address, as
    /// Windows' Favorites go on naming a renamed file. Nothing else changes,
    /// and nothing is saved when no favorite is affected. Returns the
    /// resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn move_favorites(&mut self, from: &str, to: &str) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let (Some(from), Some(to)) = (favorite_key(from), favorite_key(to)) else {
                return Ok(data.preferences.clone());
            };
            let Some(favorites) = moved_favorites(&data.preferences.favorites, &from, &to) else {
                return Ok(data.preferences.clone());
            };
            let update = PreferencesUpdate {
                favorites: Some(favorites),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Adds the folder at `uri` to Gallery's collection, at the end, or
    /// removes it (HOME-025), changing only that entry of
    /// `galleryFolders` as the file now holds it. Only local folders are
    /// kept. Returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_gallery_folder(&mut self, uri: &str, added: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let Some(key) = gallery_folder_key(uri) else {
                return Ok(data.preferences.clone());
            };
            let mut folders = data.preferences.gallery_folders.clone();
            folders.retain(|kept| gallery_folder_key(kept).as_ref() != Some(&key));
            if added {
                folders.push(key);
            }
            let update = PreferencesUpdate {
                gallery_folders: Some(folders),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Gives the items of `kind` the icon `icon`, or their usual one with
    /// `None` (LOOK-029), changing only that entry of `fileIcons` as the
    /// file now holds it. A kind or icon the app does not know changes
    /// nothing. Returns the resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_file_icon(&mut self, kind: &str, icon: Option<&str>) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let mut icons = data.preferences.file_icons.clone();
            // At the most kept, a new kind would push out another one.
            if icon.is_some() && !icons.contains_key(kind) && icons.len() >= MAX_FILE_ICONS {
                return Err(SettingsError::invalid(crate::i18n::gettext(
                    "No more icons can be chosen. Reset one first.",
                )));
            }
            match icon {
                Some(icon) => icons.insert(kind.to_owned(), icon.to_owned()),
                None => icons.remove(kind),
            };
            let update = PreferencesUpdate {
                file_icons: Some(icons),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Folds or unfolds the section of Home with the key `key`
    /// (HOME-016), changing only that key of `homeFolded`. Returns the
    /// resulting preferences.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn set_home_folded(&mut self, key: &str, folded: bool) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let mut keys = data.preferences.home_folded.clone();
            keys.retain(|kept| kept != key);
            if folded {
                keys.push(key.to_owned());
            }
            let update = PreferencesUpdate {
                home_folded: Some(keys),
                ..PreferencesUpdate::default()
            };
            data.preferences.apply(&update);
            Ok(data.preferences.clone())
        })
    }

    /// Adds or removes a Quick access pin or a mapped share. Removing a pin
    /// hides it from Quick access, which also works for known folders;
    /// adding it shows it again. Removing ignores the requested label.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Location`] for a location or label the Python app
    /// would reject (for example one with credentials), and every error of
    /// [`update_preferences`](Self::update_preferences).
    pub fn bookmark(
        &mut self,
        action: BookmarkAction,
        kind: BookmarkKind,
        request: &BookmarkRequest,
    ) -> Result<(), SettingsError> {
        self.mutate(|data| mutate::apply_bookmark(data, action, kind, request))
    }

    /// Shows the hidden standard folder `uri` in Quick access again,
    /// without making it a pin.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Location`] for an invalid location, and every
    /// error of [`update_preferences`](Self::update_preferences).
    pub fn show_in_quick_access(&mut self, uri: &str) -> Result<(), SettingsError> {
        self.mutate(|data| mutate::show_in_quick_access(data, uri))
    }

    /// Adds or reorders up to 200 Quick access pins in one change and
    /// returns the cleaned pins. The batch is validated as a whole, so an
    /// invalid entry changes nothing. See [`BookmarkRequest`].
    ///
    /// `before` is the entry the folders were dropped on; `quick_order` is
    /// the order the sidebar showed (at most 400 entries).
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] for an empty or oversized batch, an order
    /// longer than 400 entries, or more than 200 pins in total;
    /// [`SettingsError::Location`] for an invalid location or label in the
    /// batch, `before` or the order; and every error of
    /// [`update_preferences`](Self::update_preferences).
    pub fn pin_many(
        &mut self,
        items: &[BookmarkRequest],
        before: Option<&str>,
        quick_order: Option<&[String]>,
    ) -> Result<Vec<Bookmark>, SettingsError> {
        self.mutate(|data| mutate::pin_many(data, items, before, quick_order))
    }

    /// Records an opened file at the top of the recent files.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Location`] for an invalid file location, and every
    /// error of [`update_preferences`](Self::update_preferences).
    pub fn remember_open(&mut self, entry: RecentEntry) -> Result<(), SettingsError> {
        self.mutate(move |data| mutate::remember_open(data, entry))
    }

    /// Forgets the recent files opened before `opened_before` (seconds
    /// since the Unix epoch), and those with no time of opening; `None`
    /// forgets them all. The file is written only when something is
    /// forgotten.
    ///
    /// # Errors
    ///
    /// Every error of [`update_preferences`](Self::update_preferences).
    pub fn forget_recent(&mut self, opened_before: Option<u64>) -> Result<(), SettingsError> {
        let lock = SettingsLock::acquire(&self.directory)?;
        let mut updated = self.clone();
        updated.reload();
        // Another process may have remembered a file since our last read.
        // Decide whether a write is needed only after taking the lock.
        if mutate::forget_recent(&mut updated.data, opened_before) {
            updated.save_while_locked(&lock)?;
        }
        *self = updated;
        Ok(())
    }

    /// Saves a folder or shared display style. A style for every folder
    /// (Windows' Apply to Folders) also becomes Downloads' Group by, which
    /// is otherwise kept apart from the shared style (VIEW-022).
    ///
    /// # Errors
    ///
    /// The settings cannot be written.
    pub fn remember_view(
        &mut self,
        uri: &str,
        properties: ViewProperties,
        scope: ViewScope,
    ) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            data.preferences.remember_view(uri, properties, scope);
            Ok(data.preferences.clone())
        })
    }

    /// Optimizes the folder at `uri` for `template`, as the Customize tab
    /// of its Properties does on OK or Apply (PROP-036): the folder, and
    /// its sub-folders when `subfolders` is set, show the template's view
    /// of the style the folder had, where `downloads` is the Downloads
    /// folder, so Downloads keeps the Group by it shows (VIEW-022). Only
    /// the settings are written.
    ///
    /// # Errors
    ///
    /// The settings cannot be written, or `uri` is not a folder whose
    /// style may be kept.
    pub fn customize_folder(
        &mut self,
        uri: &str,
        downloads: Option<&str>,
        template: FolderTemplate,
        subfolders: bool,
    ) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let preferences = &mut data.preferences;
            let style = template.style(&preferences.view_in(uri, downloads));
            if !view_properties::customize(&mut preferences.folder_views, uri, template, style, subfolders) {
                return Err(SettingsError::invalid(crate::i18n::gettext(
                    "This folder's settings cannot be kept.",
                )));
            }
            Ok(preferences.clone())
        })
    }

    /// Forgets every folder's display style, the shared one, the view the
    /// Python app reads and the Group by chosen in Downloads, so every
    /// folder shows the default style, Details (Windows' Reset Folders),
    /// and Downloads is grouped by date again. Whether hidden files show
    /// stays, as Reset Folders leaves it in Windows.
    ///
    /// # Errors
    ///
    /// The settings cannot be written.
    pub fn reset_folder_views(&mut self) -> Result<Preferences, SettingsError> {
        self.mutate(|data| {
            let preferences = &mut data.preferences;
            view_properties::reset(&mut preferences.folder_views, &mut preferences.view_defaults);
            preferences.view = View::default();
            preferences.downloads_group_by = None;
            Ok(preferences.clone())
        })
    }

    /// Locks, re-reads, changes a copy of the data, saves it, and only then
    /// keeps it. The Python app's `settings_mutation` protocol.
    ///
    /// Safety rule "a failed change changes nothing" (the `self.data = old`
    /// rollback of `pin_many` in core.py, applied here to every change):
    /// the change is made on a copy, so an invalid request or a failed save
    /// leaves [`data`](Self::data) as it was.
    fn mutate<T>(
        &mut self,
        change: impl FnOnce(&mut SettingsData) -> Result<T, SettingsError>,
    ) -> Result<T, SettingsError> {
        let lock = SettingsLock::acquire(&self.directory)?;
        let mut updated = self.clone();
        updated.reload();
        let result = change(&mut updated.data)?;
        updated.save_while_locked(&lock)?;
        *self = updated;
        Ok(result)
    }

    /// Writes the data, keeping an unreadable file as a backup (see
    /// [`FileState::old_file`]).
    ///
    /// Safety rule "changes never interleave" (the `flock` of
    /// `settings_mutation` in core.py): the borrowed [`SettingsLock`] proves
    /// that the caller has held the lock since it re-read the file, so no
    /// other window or Python process can change the file in between.
    fn save_while_locked(&mut self, _lock: &SettingsLock) -> Result<(), SettingsError> {
        let contents = self.data.to_file_text();
        let backup = replace_private_file(
            &self.path(),
            Self::TEMPORARY_PREFIX,
            contents.as_bytes(),
            self.file_state.old_file(),
        )?;
        if let Some(backup) = backup {
            let message = crate::i18n::format_message(
                "Your previous settings could not be read and were kept as “{path}”.",
                &[("path", &backup.display().to_string())],
            );
            self.file_state = FileState::BackedUp(message);
        } else if self.file_state == FileState::LateWindowsSettings {
            self.file_state = FileState::Sound;
        }
        Ok(())
    }
}

/// `favorites` with the item at `from` moved to `to`, both in their
/// canonical form ([`favorite_key`]): the favorite that is it, and every
/// one inside it, renamed in place. `None` when no favorite is affected.
fn moved_favorites(favorites: &[String], from: &str, to: &str) -> Option<Vec<String>> {
    if from == to {
        return None;
    }
    let inside = format!("{}/", from.trim_end_matches('/'));
    let mut moved = false;
    let favorites = favorites
        .iter()
        .map(|kept| {
            if kept == from {
                moved = true;
                to.to_owned()
            } else if let Some(rest) = kept.strip_prefix(&inside) {
                moved = true;
                format!("{}/{rest}", to.trim_end_matches('/'))
            } else {
                kept.clone()
            }
        })
        .collect();
    moved.then_some(favorites)
}

#[cfg(test)]
mod tests;
