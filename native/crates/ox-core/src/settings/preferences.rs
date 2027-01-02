// SPDX-License-Identifier: AGPL-3.0-only
//! User preferences: their defaults, the values each one accepts, and how an
//! untrusted update is read and applied.
//!
//! Ports `update_preferences` in `v2.0.0:desktop/core.py`, including the JSON type
//! checks Python makes (`type(size) is int`, `isinstance(value, bool)`), so
//! both applications accept and ignore exactly the same values.

use std::ops::RangeInclusive;

use serde::Serialize;
use serde_json::{Map, Value};

use super::choices::{
    ColumnHeaderStyle, ContextMenu, EmptySpaceDoubleClick, IconSpacing, StripPosition, Theme, View,
    ZipOpening,
};
use super::file_icons::{canonical_file_icons, read_file_icons, FileIcons};
use super::pane_options::DetailsPaneOptions;
use super::shared_list::SharedList;
use super::shortcuts::{canonical_custom_shortcuts, read_custom_shortcuts, CustomShortcuts};
use super::tree_options::FolderTreeOptions;
use super::view_options::ViewOptions;
use super::view_properties::{read_folder_views, FolderView, ViewProperties, ViewScope};
use super::windows_mode;
use super::windows_mode::{read_before as read_windows_mode, STORED_KEY as WINDOWS_MODE_KEY};
use super::SettingsError;
use crate::grouping::GroupBy;
use crate::location;
use crate::transfer::{CopyVerify, COPY_SPEED_LIMITS};

/// Text sizes offered in Settings, in percent.
pub const TEXT_SIZES: [u32; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

/// The text size of a new installation and of "Reset text size", in percent.
pub const DEFAULT_TEXT_SIZE: u32 = 100;

/// Accepted network refresh intervals, in seconds.
pub const NETWORK_INTERVALS: [u32; 3] = [30, 60, 300];

/// The network refresh interval of a new installation, in seconds.
const DEFAULT_NETWORK_INTERVAL: u32 = 60;

/// Accepted sidebar widths, in pixels.
pub const SIDEBAR_WIDTHS: RangeInclusive<u32> = 140..=560;

/// The search box widths kept, in pixels: its least width to as wide as a
/// large window's row leaves it (LOOK-012).
pub const SEARCH_BOX_WIDTHS: RangeInclusive<u32> = 173..=1200;

/// The details pane's preview heights kept, in pixels, once the divider
/// under it was dragged; a short window shows less of a tall one, so the
/// name and Details under it keep their room.
pub const DETAILS_PREVIEW_HEIGHTS: RangeInclusive<u32> = 96..=640;

/// The details and Preview panes' widths kept, in pixels, once the user
/// dragged the pane's left edge; a narrow window shows less of a wide one,
/// so the files keep their room.
pub const DETAILS_PANE_WIDTHS: RangeInclusive<u32> = 180..=1600;

/// Accepted window widths, in pixels: from the window's minimum up.
pub const WINDOW_WIDTHS: RangeInclusive<u32> = 670..=16_384;

/// Accepted window heights, in pixels: from the window's minimum up.
pub const WINDOW_HEIGHTS: RangeInclusive<u32> = 470..=16_384;

/// The size new windows open at, and whether they open maximized: the
/// last window's (TAB-054). The Python app ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSize {
    /// The width when not maximized, in pixels.
    pub width: u32,
    /// The height when not maximized, in pixels.
    pub height: u32,
    /// Whether the window was maximized.
    pub maximized: bool,
}

impl WindowSize {
    /// Reads `{"width", "height", "maximized"}`; `None` unless both sizes
    /// are within [`WINDOW_WIDTHS`] and [`WINDOW_HEIGHTS`].
    fn from_json(value: &Value) -> Option<Self> {
        let size = |key: &str, range: RangeInclusive<u32>| {
            let pixels = value.get(key)?.as_u64()?;
            u32::try_from(pixels).ok().filter(|pixels| range.contains(pixels))
        };
        Some(Self {
            width: size("width", WINDOW_WIDTHS)?,
            height: size("height", WINDOW_HEIGHTS)?,
            maximized: value.get("maximized").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Whether both sizes are ones a window may open at.
    fn is_valid(self) -> bool {
        WINDOW_WIDTHS.contains(&self.width) && WINDOW_HEIGHTS.contains(&self.height)
    }
}

/// A resizable column of the Details view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    /// The file name.
    Name,
    /// Date modified.
    Modified,
    /// The containing folder, shown in search results.
    ParentUri,
    /// The type description.
    Type,
    /// The size.
    Size,
    /// Date created; this and the next three are the native app's own.
    Created,
    /// The file extension.
    Extension,
    /// The owner's name.
    Owner,
    /// The permission bits.
    Permissions,
    /// What Git says of the item, shown in Git repositories.
    GitStatus,
    /// The colour tags (`ox_core::tags`), while colour tags are on.
    Tags,
}

impl Column {
    /// Every column: the Python app's, in the order it stores them, then
    /// the native app's own.
    pub const ALL: [Column; 11] = [
        Column::Name,
        Column::Modified,
        Column::ParentUri,
        Column::Type,
        Column::Size,
        Column::Created,
        Column::Extension,
        Column::Owner,
        Column::Permissions,
        Column::GitStatus,
        Column::Tags,
    ];

    /// The key used in `columnWidths` and by the UI (`parentUri`, ...).
    pub const fn as_str(self) -> &'static str {
        match self {
            Column::Name => "name",
            Column::Modified => "modified",
            Column::ParentUri => "parentUri",
            Column::Type => "type",
            Column::Size => "size",
            Column::Created => "created",
            Column::Extension => "extension",
            Column::Owner => "owner",
            Column::Permissions => "permissions",
            Column::GitStatus => "gitStatus",
            Column::Tags => "tags",
        }
    }

    /// The widths, in pixels, this column may be saved with.
    pub fn width_range(self) -> RangeInclusive<u32> {
        match self {
            Column::Name | Column::ParentUri => 140..=1600,
            Column::Modified | Column::Created => 100..=1000,
            Column::Type | Column::Owner | Column::Permissions | Column::Tags => 80..=1000,
            Column::Size | Column::Extension | Column::GitStatus => 70..=600,
        }
    }
}

/// The width the Details view measured for one column, before it is
/// checked against [`Column::width_range`] and rounded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnWidth {
    /// The column.
    pub column: Column,
    /// Its width in pixels.
    pub pixels: f64,
}

/// Saved Details-view column widths; unset columns use their default width.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnWidths {
    /// Width of [`Column::Name`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<u32>,
    /// Width of [`Column::Modified`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<u32>,
    /// Width of [`Column::ParentUri`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_uri: Option<u32>,
    /// Width of [`Column::Type`].
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub file_type: Option<u32>,
    /// Width of [`Column::Size`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    /// Width of [`Column::Created`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<u32>,
    /// Width of [`Column::Extension`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<u32>,
    /// Width of [`Column::Owner`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<u32>,
    /// Width of [`Column::Permissions`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<u32>,
    /// Width of [`Column::GitStatus`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_status: Option<u32>,
    /// Width of [`Column::Tags`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<u32>,
}

impl ColumnWidths {
    /// The saved width of `column`.
    pub fn get(&self, column: Column) -> Option<u32> {
        match column {
            Column::Name => self.name,
            Column::Modified => self.modified,
            Column::ParentUri => self.parent_uri,
            Column::Type => self.file_type,
            Column::Size => self.size,
            Column::Created => self.created,
            Column::Extension => self.extension,
            Column::Owner => self.owner,
            Column::Permissions => self.permissions,
            Column::GitStatus => self.git_status,
            Column::Tags => self.tags,
        }
    }

    /// Keeps only in-range widths, rounded like Python's `round()`.
    pub fn from_values(values: &[ColumnWidth]) -> Self {
        let mut widths = Self::default();
        for requested in values {
            let column = requested.column;
            if let Some(width) = bounded_width(requested.pixels, column.width_range()) {
                *widths.width_mut(column) = Some(width);
            }
        }
        widths
    }

    /// True if no column has a saved width.
    pub fn is_empty(&self) -> bool {
        Column::ALL.iter().all(|&column| self.get(column).is_none())
    }

    fn width_mut(&mut self, column: Column) -> &mut Option<u32> {
        match column {
            Column::Name => &mut self.name,
            Column::Modified => &mut self.modified,
            Column::ParentUri => &mut self.parent_uri,
            Column::Type => &mut self.file_type,
            Column::Size => &mut self.size,
            Column::Created => &mut self.created,
            Column::Extension => &mut self.extension,
            Column::Owner => &mut self.owner,
            Column::Permissions => &mut self.permissions,
            Column::GitStatus => &mut self.git_status,
            Column::Tags => &mut self.tags,
        }
    }
}

/// User preferences shared by every window and by the Python app.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate saved on/off preference"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    /// The colour theme.
    pub theme: Theme,
    /// Details list or icon grid.
    pub view: View,
    /// Details pane visible. Off by default, as Windows 11 Explorer opens
    /// with its Details and Preview panes closed. Stored as `details`, the
    /// Python app's key, whatever its value, so a file that has it keeps
    /// the pane as it was.
    #[serde(rename = "details")]
    pub show_details_pane: bool,
    /// Hidden files shown.
    pub show_hidden: bool,
    /// Background search indexing enabled.
    pub auto_index: bool,
    /// Classic (Windows 10) or compact (Windows 11) context menus.
    pub context_menu: ContextMenu,
    /// Where the compact menu's strip sits; stored only when it is not
    /// the pointer's side.
    #[serde(
        rename = "menuStripPosition",
        skip_serializing_if = "StripPosition::is_pointer"
    )]
    pub strip_position: StripPosition,
    /// How the Details view draws the sorted column's title; stored only
    /// when it is not the app's own style.
    #[serde(
        rename = "columnHeaderStyle",
        skip_serializing_if = "ColumnHeaderStyle::is_openxplorer"
    )]
    pub column_header_style: ColumnHeaderStyle,
    /// Cell spacing in icon views; stored only when not Windows' default.
    #[serde(rename = "iconSpacing", skip_serializing_if = "IconSpacing::is_windows")]
    pub icon_spacing: IconSpacing,
    /// A line under the Details view's column titles. On by default, the
    /// owner's choice; Windows 11 draws none. Stored as `columnTitleLine`,
    /// only when off.
    #[serde(rename = "columnTitleLine", skip_serializing_if = "is_true")]
    pub column_title_line: bool,
    /// Menus and submenus slide and fade in as they open. Off by default,
    /// as Windows 11 File Explorer's menus just appear. The desktop's
    /// animations setting turns it off whatever this says. Stored as
    /// `animateMenus`, only when on.
    #[serde(rename = "animateMenus", skip_serializing_if = "std::ops::Not::not")]
    pub animate_menus: bool,
    /// The Details view's Name column starts 256 pixels wide, as Windows
    /// 11's does, rather than filling the room the other columns leave.
    /// Off by default (the owner's choice). Stored as
    /// `nameColumnWindowsWidth`, only when on.
    #[serde(rename = "nameColumnWindowsWidth", skip_serializing_if = "std::ops::Not::not")]
    pub name_column_windows_width: bool,
    /// Shift+F10 opens the classic (Windows 10) menu instead of the
    /// right-click menu's style, which Windows 11 opens on Shift+F10.
    /// Stored only when on.
    #[serde(rename = "shiftF10Classic", skip_serializing_if = "std::ops::Not::not")]
    pub shift_f10_classic: bool,
    /// F6 visits only the regions Windows 11's F6 does (the tabs, the
    /// navigation pane, the file list, the Details pane and the status
    /// bar), leaving the address bar, search box and command bar to Tab.
    /// Off, F6 visits those too. Stored only when on.
    #[serde(rename = "f6LikeWindows", skip_serializing_if = "std::ops::Not::not")]
    pub f6_like_windows: bool,
    /// Folder item counts were turned on in this app. Files of older
    /// releases store `viewOptions.countFolderItems: true`, then the
    /// default, whenever any view option changed, so without this mark
    /// that value gives way to Explorer's empty folder Size once
    /// (`read.rs`). Stored only when set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub item_counts_chosen: bool,
    /// Thumbnails in network folders were turned off in this app.
    /// Releases 2.0.19 to 2.0.26 stored
    /// `viewOptions.remotePreviews: false`, then the default, whenever any
    /// view option changed, so without this mark that value gives way to
    /// thumbnails in network folders, the default again, once (`read.rs`).
    /// Stored only when set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub remote_previews_off_chosen: bool,
    /// The classic menu was chosen in this app. Files the Python app or an
    /// older release wrote store `"win10"`, its default, whether chosen or
    /// not, so without this mark that value gives way to the compact menu
    /// once, as Windows 11 Explorer opens it (`read.rs`). Stored only when
    /// set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub classic_menu_chosen: bool,
    /// Seconds between network location refreshes: 30, 60 or 300.
    pub network_interval: u32,
    /// Mapped network folders show the drive letter Map network drive
    /// gave them, as in "Projects (Z:)". On by default, as before; off,
    /// they show as "Projects" wherever they are named, and Map network
    /// drive asks for no letter. The letter stays in the saved label, so
    /// typing `Z:` in the address bar keeps working. Not one of the
    /// settings "Pure Windows mode" sets: on Linux the letter
    /// is only a label. Stored as `showDriveLetters`, only when off.
    #[serde(rename = "showDriveLetters", skip_serializing_if = "is_true")]
    pub show_drive_letters: bool,
    /// Percent: 80, 90, 100, 110, 125, 150, 175 or 200.
    pub text_size: u32,
    /// Sidebar width in pixels, once the user resized it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u32>,
    /// The search box's width in pixels, once the user dragged the divider
    /// between it and the address bar, as Windows remembers it; until
    /// then Windows 11's default. Stored as `searchBoxWidth`.
    #[serde(rename = "searchBoxWidth", skip_serializing_if = "Option::is_none")]
    pub search_box_width: Option<u32>,
    /// The height of the details pane's preview in pixels, once the user
    /// dragged the divider under it; until then, and again after a
    /// double-click on the divider or a layout reset, the height the
    /// preview's content needs. Stored as `detailsPreviewHeight`.
    #[serde(rename = "detailsPreviewHeight", skip_serializing_if = "Option::is_none")]
    pub details_preview_height: Option<u32>,
    /// The width of the details and Preview panes in pixels, once the user
    /// dragged the pane's left edge, as Windows remembers it; until then,
    /// and again after a double-click on the edge or a layout reset, the
    /// width the window's size gives it. Stored as `detailsPaneWidth`.
    #[serde(rename = "detailsPaneWidth", skip_serializing_if = "Option::is_none")]
    pub details_pane_width: Option<u32>,
    /// Details-view column widths, once the user resized or reset them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_widths: Option<ColumnWidths>,
    /// The last window's size, once a window was resized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_size: Option<WindowSize>,
    /// The size other applications' Open and Save dialogs open at, once
    /// one was resized (INT-032), kept apart from the windows' size as
    /// Windows keeps its common file dialog's. Never maximized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialog_size: Option<WindowSize>,
    /// The address bar's crumbs start at `/` instead of the closest place
    /// (Dolphin's `ShowFullPath`). Stored only when on, as are the next
    /// two, so the Python app's file keeps its layout.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub show_full_path: bool,
    /// New windows show the address as editable text instead of crumbs
    /// (Dolphin's `EditableUrl`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub editable_location: bool,
    /// Folders opened from other apps open in a new window instead of a
    /// new tab (Dolphin's `OpenExternallyCalledFolderInNewTab`, inverted).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub external_folders_in_new_window: bool,
    /// Archives the app can read open as folders in its archive browser
    /// (Dolphin's "Open archives as folder", ARC-022); off, they open in
    /// their default application. Saved only when off, like the options
    /// below.
    #[serde(skip_serializing_if = "is_true")]
    pub browse_archives: bool,
    /// How a ZIP opens when [`Self::browse_archives`] is on: in the tab
    /// like a folder, as Windows Explorer opens it, or in its own window
    /// (ARC-026). Stored only when the window is chosen.
    #[serde(skip_serializing_if = "ZipOpening::is_folder")]
    pub zip_opening: ZipOpening,
    /// Compress to › ZIP file and 7z file ask for an optional password,
    /// and the Create archive dialog offers one for ZIP and 7z: the ZIP
    /// is encrypted with `WinZip` AES-256, the 7z with 7-Zip's AES-256.
    /// Windows 11 File Explorer has no such option. Off by default; saved only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ask_archive_password: bool,
    /// Compress to opens the Create archive dialog at once, which offers
    /// ZIP, 7z and TAR, instead of Windows 11's submenu of ZIP File, 7z
    /// File, TAR File and Additional options. Off by default; saved only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compress_to_opens_dialog: bool,
    /// The details pane's own options; saved only once changed, so the
    /// settings of a new installation stay as the Python app writes them.
    #[serde(skip_serializing_if = "DetailsPaneOptions::is_default")]
    pub details_pane_options: DetailsPaneOptions,
    /// The folder views' options: previews, item counts and the details
    /// columns; saved only once changed.
    #[serde(skip_serializing_if = "ViewOptions::is_default")]
    pub view_options: ViewOptions,
    /// The window's title is the folder's full path instead of its name
    /// (Dolphin's `ShowFullPathInTitlebar`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full_path_in_title: bool,
    /// Ask before moving items to the Recycle Bin (Windows' "Display
    /// delete confirmation dialog"). Off by default, as in Windows 11, so
    /// stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub confirm_trash: bool,
    /// Ask before deleting items permanently; this and the next one are
    /// stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub confirm_delete: bool,
    /// Ask before emptying the Recycle Bin.
    #[serde(skip_serializing_if = "is_true")]
    pub confirm_empty_trash: bool,
    /// Delete on a removable drive (a USB stick, an SD card) deletes the
    /// items permanently, after Windows' "Are you sure you want to
    /// permanently delete this file?", as Windows 11 does, instead of
    /// moving them to the drive's own Trash (OPS-018), where they keep
    /// using its space until the Recycle Bin is emptied. Off by default,
    /// the owner's choice, so stored as `deleteRemovablePermanently` only
    /// when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub delete_removable_permanently: bool,
    /// Ask before closing a window with several tabs (Dolphin's
    /// `ConfirmClosingMultipleTabs`); off, as Explorer never asks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub confirm_close_tabs: bool,
    /// Opening a program or script asks whether to run it or open it in
    /// its application (Dolphin's "Always ask"); off, it only ever opens.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ask_to_run_programs: bool,
    /// Opening an installed application's launcher (one in an
    /// applications folder, or a link to one) starts the application, as
    /// Windows runs a shortcut to a program; a launcher that is neither
    /// installed nor marked trusted asks first. Off, as OPEN-007 keeps it:
    /// a launcher opens in its editor.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub run_installed_launchers: bool,
    /// The progress window shows "More details": the speed graph, the
    /// name, the time and the items remaining. Windows keeps it as it
    /// was last left, across sessions; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub progress_details: bool,
    /// Replace (a copy, move, paste, drag or Recycle Bin restore onto a
    /// taken name) moves the file it replaces to the Recycle Bin first,
    /// so Undo and a cancelled copy can bring it back. On by default, the
    /// owner's choice; off, the incoming file overwrites the old one, as
    /// in Windows 11, and the old file is gone. Stored as
    /// `recycleReplacedFiles`, only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub recycle_replaced_files: bool,
    /// How each copied file is checked before it is published: not at
    /// all, as in Windows (the default), by its size and date, or by
    /// reading it back. Stored as `copyVerify`, only when on.
    #[serde(skip_serializing_if = "CopyVerify::is_off")]
    pub copy_verify: CopyVerify,
    /// The most copies write per second, in MiB, one of
    /// [`COPY_SPEED_LIMITS`]; 0, the default, is no limit, as in Windows.
    /// Stored as `copySpeedLimitMib`, only when set.
    #[serde(rename = "copySpeedLimitMib", skip_serializing_if = "is_zero")]
    pub copy_speed_limit_mib: u32,
    /// Previous Versions' Restore copies the version back over the item,
    /// asking "Replace or Skip Files" as a paste does, as Windows 11's
    /// Restore does. Off by default, the owner's choice: Restore then
    /// asks for another folder and never touches the live item. Stored as
    /// `restoreOverOriginal`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restore_over_original: bool,
    /// A search word also matches from the start of a name's extension,
    /// as Windows 11's search does: `doc` finds `report.docx`. Off by
    /// default, the owner's rule: a word reaches into an extension only
    /// as the whole extension. Stored as `extensionWordStarts`, only when
    /// on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extension_word_starts: bool,
    /// A search shows every match, as Windows 11's search does, instead of
    /// the first 500: a walked folder's and the search cache's alike.
    /// Off by default, the owner's limit. Stored as
    /// `showAllSearchMatches`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub show_all_search_matches: bool,
    /// Hover and selection in the file list and the navigation pane keep
    /// Windows' own colors whatever the desktop's accent color. Off by
    /// default, the owner's choice: a custom accent tints them. Stored as
    /// `neutralSelectionColors`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub neutral_selection_colors: bool,
    /// The navigation pane shows Recent files while it shows more items
    /// than Windows 11's. On by default, the owner's choice; Windows 11
    /// shows recent files on Home only. Stored as
    /// `recentFilesInNavigationPane`, only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub recent_files_in_navigation_pane: bool,
    /// A share another application opens in this app over D-Bus is
    /// connected to at once, as Windows Explorer connects to a UNC path
    /// another program opens. Off by default, the owner's choice: such a
    /// tab waits for Try again. Stored as `connectExternalShares`, only
    /// when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub connect_external_shares: bool,
    /// Another application's Open or Save dialog stays modal on GNOME,
    /// whose window manager then attaches it to that application's
    /// window, as Windows' dialog is modal. Off by default, the owner's
    /// choice: there the dialog moves on its own and the application
    /// stays usable. Stored as `modalDialogsOnGnome`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub modal_dialogs_on_gnome: bool,
    /// Renaming accepts the characters Linux allows in a name and Windows
    /// does not (`\ : * ? " < > |`), in place and in the Rename dialog
    /// alike. Off by default, as in Windows. Stored as
    /// `allowLinuxNameCharacters`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_linux_name_characters: bool,
    /// Shortcuts made by dragging, Create shortcut or Send to get a
    /// " - Shortcut" suffix ("report - Shortcut" or "report.txt - Shortcut"),
    /// as in Windows 11. On by default; off, they keep the item's own name
    /// and add "(2)" only when that name is taken. Stored as
    /// `shortcutSuffix`, only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub shortcut_suffix: bool,
    /// Several selected items offer "Bulk rename…" in the right-click menu
    /// and "…", and Ctrl+Shift+F2 opens it (OPS-053), a power tool Windows
    /// lacks. On by default; stored as `advancedBulkRename` only when off,
    /// which leaves Windows' F2 alone, as Pure Windows mode does.
    #[serde(skip_serializing_if = "is_true")]
    pub advanced_bulk_rename: bool,
    /// Explicitly enabled installed service actions, keyed by definition digest.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enabled_service_actions: Vec<String>,
    /// Text uses the desktop's interface font and its size instead of the
    /// Windows font stack. Stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub desktop_font: bool,
    /// Text is hinted to whole pixels with the desktop's font settings, as
    /// GTK 3 programs draw it, instead of GTK 4's automatic rendering.
    /// Stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sharp_text: bool,
    /// Use the desktop's standard window decorations, with tabs below the
    /// title bar, in newly opened browsing windows. Stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub system_window_decorations: bool,
    /// The navigation pane is hidden (Dolphin's Places panel closed,
    /// Explorer's View > Show > Navigation pane off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_sidebar: bool,
    /// The navigation pane's expand arrows (beside This PC and Network,
    /// and in the folder tree) show only while the pointer is over the
    /// pane or keyboard focus is in it, as in Windows Explorer. Off by
    /// default, so they always show; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_expand_arrows: bool,
    /// The navigation pane adds the app's own rows to Windows 11's: a
    /// capacity bar under each drive (SIDE-018), Recent files, Recent
    /// locations and the Recycle Bin (SIDE-025, SIDE-026). On by default,
    /// as the pane was before; stored only when off, which gives Windows
    /// 11's pane (SIDE-034).
    #[serde(skip_serializing_if = "is_true")]
    pub more_navigation_pane_items: bool,
    /// A tab's menu is the app's own, with Move tab to new window, Move
    /// tab to window… and Open windows… (TAB-012). On by default; stored
    /// only when off, which gives Windows 11's tab menu (TAB-060).
    #[serde(skip_serializing_if = "is_true")]
    pub more_tab_menu_items: bool,
    /// The right-click menus and "…" add the app's own commands to
    /// Windows 11's, such as Duplicate, Extract here, Calculate folder
    /// size, "Cache this folder for search", Safely remove and Select
    /// items matching… (CMD-009). On by default; stored only when
    /// off, which lists only the commands Windows 11 has. Their keys still
    /// work.
    #[serde(skip_serializing_if = "is_true")]
    pub own_menu_commands: bool,
    /// The navigation pane's menus add the app's own items to Windows
    /// 11's: Add entry…, Show all entries and the icon sizes on its empty
    /// space (SIDE-031, SIDE-010, SIDE-012), and Hide or Hide section on
    /// its rows (SIDE-010). On by default; stored only when off, which
    /// leaves Windows' items, and Hide section only on This PC and
    /// Network, which Windows' "Show This PC" and "Show Network" bring
    /// back.
    #[serde(skip_serializing_if = "is_true")]
    pub more_navigation_pane_menu_items: bool,
    /// A toast confirms an action that finished, such as "Address
    /// copied." or "Opened 2 item(s) with Text Editor." On by default;
    /// stored only when off, which says nothing on success, as Windows
    /// does. Refusals and failures always show.
    #[serde(skip_serializing_if = "is_true")]
    pub confirm_finished_actions: bool,
    /// A right-click on the details pane opens its options menu
    /// (PROP-010). On by default; stored only when off, which has no menu
    /// and the options at their defaults, as Windows' pane has none.
    #[serde(skip_serializing_if = "is_true")]
    pub details_pane_options_menu: bool,
    /// Choosing a date, kind or size in Search options writes
    /// `datemodified:`, `kind:` or `size:` into the search box, as Windows
    /// 11 does, and the Any… choices are left out (SRCH-044). Off by
    /// default; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub search_options_in_box: bool,
    /// The Open with dialog has a "Find an application" field that
    /// filters the applications by name (OPEN-011). On by default; stored
    /// only when off, as Windows' dialog has none.
    #[serde(skip_serializing_if = "is_true")]
    pub open_with_search_field: bool,
    /// A double-click on a tab opens a copy of it, as Dolphin's does
    /// (TAB-014). On by default; stored only when off, which leaves a
    /// double-click on a tab doing nothing, as in Windows 11.
    #[serde(skip_serializing_if = "is_true")]
    pub double_click_duplicates_tab: bool,
    /// A middle-click on the new tab button duplicates the active tab.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub middle_click_duplicates_tab: bool,
    /// A tab's menu offers Tab sessions: the window's tabs saved under a
    /// name, to open again later (TAB-061). On by default; stored only
    /// when off, which leaves the tab menu without it, as in Windows 11.
    /// It shows only in the app's own tab menu ([`Self::more_tab_menu_items`]).
    #[serde(skip_serializing_if = "is_true")]
    pub named_tab_sessions: bool,
    /// A tab that shows a previous version carries the amber edge and the
    /// "Previous version" badge, and the banner under the command bar
    /// describes it (PROP-022). On by default; stored only when off, which
    /// shows the snapshot as a plain folder, as Windows 11 does. It stays
    /// read-only either way.
    #[serde(skip_serializing_if = "is_true")]
    pub mark_previous_versions: bool,
    /// While the navigation pane is hidden, a Places button after Up and
    /// Refresh lists the places (SIDE-024). On by default; stored only
    /// when off, which leaves no button, as in Windows 11.
    #[serde(skip_serializing_if = "is_true")]
    pub show_places_button: bool,
    /// The command bar's Settings gear. On by default; stored only when
    /// off, which leaves the bar as Windows 11's, and "…" then lists
    /// Settings after Options.
    #[serde(skip_serializing_if = "is_true")]
    pub show_settings_button: bool,
    /// The status bar shows what is typed to select an item (SEL-020) and
    /// says when a folder is not updated live (VIEW-056). On by default;
    /// stored only when off, which leaves Windows 11's status bar.
    #[serde(skip_serializing_if = "is_true")]
    pub status_bar_notes: bool,
    /// Items the user cannot change carry a lock (LOOK-017). On by
    /// default; stored only when off, which leaves them unmarked, as in
    /// Windows 11.
    #[serde(skip_serializing_if = "is_true")]
    pub lock_emblems: bool,
    /// Symbolic links to folders sort with folders instead of among files
    /// when Folders first is on. Off by default, matching Windows 11
    /// (VIEW-074). Stored as `sortFolderShortcutsWithFolders`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sort_folder_shortcuts_with_folders: bool,
    /// What a double-click on the empty space of the file view does: go
    /// up a folder or select every item, as KDE Dolphin offers. Nothing by
    /// default, as in Windows 11. Stored as `emptySpaceDoubleClick`, only
    /// when not nothing.
    #[serde(
        rename = "emptySpaceDoubleClick",
        skip_serializing_if = "EmptySpaceDoubleClick::is_nothing"
    )]
    pub empty_space_double_click: EmptySpaceDoubleClick,
    /// Folders in a Git repository show each item's Git status in the
    /// Details view and the branch in the status bar, which Windows 11
    /// has not. On by default; stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub show_git_status: bool,
    /// Items can be marked with colour tags kept in their `user.xdg.tags`
    /// attribute ([`crate::tags`]): a dot by the name, the Tags column,
    /// the item menu's Tags, the navigation pane's Tags and `tag:` in
    /// searches. Off by default, which leaves no tag anywhere and reads no
    /// attribute, as Windows 11 has no colour tags; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub colour_tags: bool,
    /// The View menu lists Folder tree and Terminal (SIDE-028, OPEN-022),
    /// which Windows 11's has not. On by default; stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub folder_tree_and_terminal_in_view_menu: bool,
    /// The View menu ends with Larger text, Smaller text and Reset text
    /// size, which Windows 11's has not. On by default; stored only when
    /// off.
    #[serde(skip_serializing_if = "is_true")]
    pub text_size_in_view_menu: bool,
    /// The Sort menu has the app's Folders first toggle (VIEW-017) and
    /// sorts by Permissions and User group (VIEW-019), and the column
    /// titles' menu lists File extension, Owner and Permissions (VIEW-033).
    /// On by default; stored only when off, which gives Windows 11's
    /// menus, with folders always first.
    #[serde(skip_serializing_if = "is_true")]
    pub more_sort_and_column_items: bool,
    /// Commands other Linux file managers have and Windows 11 File
    /// Explorer lacks: New folder with selection (OPS-052), Add action…
    /// in the Service actions dialog (CMD-024) and Open with on a folder's
    /// Windows 11 right-click menu, as GNOME Files has it (OPEN-013, #595).
    /// Off by default, as in Windows; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub linux_file_manager_commands: bool,
    /// The command bar's "…" menu has the app's own Select items
    /// matching… (SEL-009). On by default; stored only when off, which
    /// gives Windows 11's "…" menu. Stored as `selectMatchingInMoreMenu`.
    #[serde(rename = "selectMatchingInMoreMenu", skip_serializing_if = "is_true")]
    pub select_matching_in_more_menu: bool,
    /// Menus offer the app's own Analyze disk usage…, a biggest-first list
    /// and treemap of a folder's or drive's contents, which Windows 11
    /// File Explorer lacks. On by default; stored only when off, which
    /// gives Windows 11's menus. Stored as `diskUsageAnalyzer`.
    #[serde(skip_serializing_if = "is_true")]
    pub disk_usage_analyzer: bool,
    /// The address bar shows its history button at its right end, which
    /// lists the typed addresses (NAV-043), as the owner's 2.0.0 release
    /// has it. On by default; stored only when off, which gives Windows
    /// 11's address bar, with nothing there. Stored as
    /// `addressHistoryButton`.
    #[serde(rename = "addressHistoryButton", skip_serializing_if = "is_true")]
    pub address_history_button: bool,
    /// The file organizer (`ops::organizer`): "…" offers Organize folder…
    /// in local folders, and rules that ask may suggest a run when their
    /// folder opens. Windows 11 has no organizer. On by default; stored
    /// only when off, which Pure Windows mode sets. Stored as
    /// `fileOrganizer`.
    #[serde(rename = "fileOrganizer", skip_serializing_if = "is_true")]
    pub file_organizer: bool,
    /// The sidebar's icon size in pixels (16, 22, 32 or 48), or 0 for the
    /// automatic size (Dolphin's Places panel Icon Size). Stored only when
    /// chosen.
    #[serde(skip_serializing_if = "is_automatic_icon_size")]
    pub sidebar_icon_size: u32,
    /// The sidebar sections the user hid (Dolphin's "Hide Section"), by
    /// the keys the app gives them. Stored only when one is hidden.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_sidebar_sections: Vec<String>,
    /// The sidebar places the user hid one by one (Dolphin's "Hide"), by
    /// location: drives, network locations, Recent files, the Recycle
    /// Bin. Hidden standard folders are `hiddenQuick`. Stored only when
    /// one is hidden.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_sidebar_places: Vec<String>,
    /// Tabs opened from a folder go at the end of the strip instead of
    /// after the current tab (Dolphin's `OpenNewTabAfterLastTab`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open_tabs_at_end: bool,
    /// Disconnecting or ejecting a mount returns affected tabs to the folder
    /// shown before entering it (or to the startup folder if opened directly),
    /// instead of opening Network or This PC.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub return_before_mount_on_unmount: bool,
    /// Home shows Quick access and the Recent and Favorites lists, as
    /// Windows 11 File Explorer's Home does, instead of the home folder's
    /// contents (HOME-012). Off by default; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub home_quick_access: bool,
    /// The files added to Favorites, by location, in the order they were
    /// added (HOME-014). Stored only when there is one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub favorites: SharedList<String>,
    /// The sections of Home the user folded, by the keys the app gives
    /// them, so Home opens as it was left (HOME-016). Stored only when one
    /// is folded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub home_folded: Vec<String>,
    /// The folders added to Gallery's collection beside the Pictures
    /// folder, by location, in the order they were added (HOME-025).
    /// Stored only when there is one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gallery_folders: Vec<String>,
    /// Draw the app's icons from the desktop's icon theme instead of its
    /// bundled Fluent icons. Off by default; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub use_system_icons: bool,
    /// Keep the sidebar's own icons as the bundled Fluent icons while
    /// [`Self::use_system_icons`] is on. Off by default, so the system
    /// theme draws the sidebar too; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_sidebar_icons: bool,
    /// Draw folder, drive and place icons from the Windows icon files in
    /// [`Self::icon_files`] (LOOK-030). Off by default; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub use_icon_files: bool,
    /// Keep a folder's custom icon in the folder itself, in its
    /// `.directory` file as KDE's Dolphin does, and show the icon such a
    /// file names (PROP-016), so the icon travels with the folder and
    /// Dolphin shows it too. Windows keeps a folder's icon in its
    /// `desktop.ini`, which Linux file managers do not read, so Windows'
    /// value is off. Off by default; stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub directory_file_icons: bool,
    /// The Windows icon files the user chose (`.dll`, `.mun` or `.exe`),
    /// as absolute paths, in the order chosen; only the paths are stored,
    /// never the icons. Stored only when there is one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub icon_files: Vec<String>,
    /// The Windows symbol font the user chose (`SegoeIcons.ttf` or
    /// `segmdl2.ttf`), as an absolute path, whose glyphs the app draws
    /// while [`Self::use_icon_files`] is on (LOOK-031); only the path is
    /// stored, never the font. Stored only when chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_font: Option<String>,
    /// The folder of Windows 11 File Explorer's own command icons the user
    /// chose (`FileExplorerExtensions\Assets\images` or a copy of it), as
    /// an absolute path, whose pictures draw the command bar, menus and
    /// address bar while [`Self::use_icon_files`] is on (LOOK-034); only
    /// the path is stored, never the pictures. Stored only when chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explorer_icons: Option<String>,
    /// The icon each kind of item shows, where the user chose one
    /// (LOOK-029); see [`super::file_icons`]. Stored only when there is
    /// one.
    #[serde(skip_serializing_if = "FileIcons::is_empty")]
    pub file_icons: FileIcons,
    /// A start without locations reopens the tabs of the last window
    /// closed (Dolphin's `RememberOpenedTabs`, Explorer's "Restore
    /// previous folder windows at logon"); off, as in Explorer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restore_session: bool,
    /// The app stays loaded for a while after its last window closes, so
    /// the next one opens at once, as Windows Explorer always runs. Off, it
    /// ends with its last window. Stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub stay_ready: bool,
    /// The first window of a start asks to make the app the default file
    /// explorer while it is not, as the owner chose. Off, it never asks,
    /// as Windows 11 File Explorer never does. "Don't ask again" turns it
    /// off. Stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub ask_to_make_default: bool,
    /// Where new windows open, as a canonical location or a landing page
    /// such as This PC; Home when unset (Dolphin's `HomeUrl`, Explorer's
    /// "Open File Explorer to").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_folder: Option<String>,
    /// New windows open split in two panes (Dolphin's `SplitView`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub begin_in_split_view: bool,
    /// Tabs can be split in two panes (VIEW-059), which Windows 11 cannot.
    /// On by default; stored only when off, which hides View > Split view,
    /// and opens every window and tab with one pane; a tab split before
    /// keeps both panes.
    #[serde(skip_serializing_if = "is_true")]
    pub offer_split_view: bool,
    /// Tab in a folder view moves to the other pane of a split tab
    /// (Dolphin's `SwitchBetweenSplitViewsWithTabKey`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tab_switches_split_panes: bool,
    /// The folder tree's options (SIDE-028); saved only once changed.
    #[serde(skip_serializing_if = "FolderTreeOptions::is_default")]
    pub folder_tree: FolderTreeOptions,
    /// Date columns show absolute dates, as Windows Explorer does, instead
    /// of "Today at 3:00 PM" (Dolphin's `UseShortRelativeDates`, inverted).
    /// On by default; stored only when off, so a file that stored the
    /// choice of absolute dates keeps it.
    #[serde(skip_serializing_if = "is_true")]
    pub absolute_dates: bool,
    /// Each folder remembers its own display style: Windows' "Remember
    /// each folder's view settings" (Dolphin's `GlobalViewProps`,
    /// inverted). On by default, as in Windows 11; stored only when off.
    /// Before, it was off by default and stored only when on, so a file
    /// without it gets the new default.
    #[serde(skip_serializing_if = "is_true")]
    pub per_folder_views: bool,
    /// Each item has a check box that adds it to the selection or takes
    /// it out (Windows' item check boxes). Off by default, so a selected
    /// item is only highlighted; stored only when on. Before, it was on by
    /// default and stored only when off, so a file without it gets the new
    /// default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub selection_marker: bool,
    /// The item check boxes show only while Ctrl is held, as a selection
    /// aid for Ctrl+click, rather than on every hovered item. On by
    /// default. Stored as `itemChecksOnCtrl`, only when off.
    #[serde(rename = "itemChecksOnCtrl", skip_serializing_if = "is_true")]
    pub item_checks_on_ctrl: bool,
    /// Folders in the details view expand in place (Dolphin's
    /// `ExpandableFolders`). Off by default, as Windows Explorer's details
    /// view has no such arrows; stored only when on, so a file that stored
    /// the choice to turn them off keeps it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub expandable_folders: bool,
    /// Windows 11's Compact view: the file list's and the navigation
    /// pane's rows stand closer, so more items fit. Off by default, as in
    /// Windows. Stored as `compactView`, only when on.
    #[serde(rename = "compactView", skip_serializing_if = "std::ops::Not::not")]
    pub compact_density: bool,
    /// Names show the extension of a known file type (View > Show > File
    /// name extensions). Off by default, as in Windows, where "Hide
    /// extensions for known file types" is on. Stored as `showExtensions`,
    /// only when on.
    #[serde(rename = "showExtensions", skip_serializing_if = "std::ops::Not::not")]
    pub show_extensions: bool,
    /// The pane at the right shows the selection's preview alone (View >
    /// Preview pane) rather than its details. Off by default. Stored as
    /// `previewPane`, only when on; the pane is open while this or
    /// `show_details_pane` is.
    #[serde(rename = "previewPane", skip_serializing_if = "std::ops::Not::not")]
    pub preview_pane: bool,
    /// A folder opened from the file list opens in a window of its own
    /// (Folder Options' "Open each folder in its own window"). Off by
    /// default, as in Windows. Stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open_folders_in_own_window: bool,
    /// A plain click opens an item and pointing at it selects it (Folder
    /// Options' "Single-click to open an item (point to select)"). Off by
    /// default, as in Windows: a double-click opens. Stored only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub single_click_open: bool,
    /// With single-click on, the names of items are always underlined
    /// (Folder Options' "Underline icon titles consistent with my
    /// browser"); off, only the name pointed at is (Windows' default,
    /// "Underline icon titles only when I point at them"). Stored only
    /// when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underline_titles_always: bool,
    /// Items show no infotip on hover (Folder Options' "Show pop-up
    /// description for folder and desktop items" off). Stored only when
    /// on, as are the next five.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_infotips: bool,
    /// The status bar is hidden (Folder Options' "Show status bar" off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_status_bar: bool,
    /// Documents' thumbnails carry no badge of their type's app (Folder
    /// Options' "Display file icon on thumbnails" off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_type_overlay: bool,
    /// The Preview pane shows the item's icon rather than its contents
    /// (Folder Options' "Show preview handlers in preview pane" off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_preview_handlers: bool,
    /// Space in the file list opens a quick preview of the item with
    /// keyboard focus, over the window, unless a typed prefix is active
    /// (Settings > Files & folders > "Press Space to quick-preview
    /// files"). On by default; stored only when off, which leaves Space
    /// selecting the item, as in Windows 11 File Explorer. An everyday
    /// convenience the owner keeps in Pure Windows mode, so it is no line
    /// of `WINDOWS_SETTINGS` (`native/docs/ui-spec.md` §1.2, rule 2).
    #[serde(skip_serializing_if = "is_true")]
    pub space_quick_preview: bool,
    /// Text typed in the file list goes to the search box rather than
    /// selecting the item it names (Folder Options' "When typing into
    /// list view").
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub type_into_search_box: bool,
    /// Searches start with "Names and contents" rather than "File names"
    /// (Folder Options' "Always search file names and contents").
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub search_contents: bool,
    /// A search that walks folders enters the system's own folders, such
    /// as `/usr` and `/etc` (Folder Options' "Include system
    /// directories"). On by default, as in Windows; stored as
    /// `searchSystemDirectories`, only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub search_system_directories: bool,
    /// A search that walks folders also finds the files and folders inside
    /// ZIP, 7Z and TAR archives by name (Folder Options' "Include
    /// compressed files"). Off by default, as in Windows; stored as
    /// `searchCompressedFiles`, only when on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub search_compressed_files: bool,
    /// A search shows the search filter bar above the results, as before,
    /// in place of Windows 11's Search options and Close search in the
    /// command bar (Settings > Search > "Show the search filter bar").
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub show_search_filter_bar: bool,
    /// Paste in a folder writes a picture on the clipboard, such as a
    /// screenshot, as a new image file (CLIP-015). On by default; stored
    /// only when off, which leaves Paste unavailable for a picture, as in
    /// Windows 11 File Explorer.
    #[serde(skip_serializing_if = "is_true")]
    pub paste_pictures_as_files: bool,
    /// Copy and Cut also put the items' paths on the clipboard as plain
    /// text (CLIP-004). On by default; stored only when off, which copies
    /// only the files, as Windows 11 File Explorer does, leaving paths to
    /// Copy as path.
    #[serde(skip_serializing_if = "is_true")]
    pub copy_paths_as_text: bool,
    /// Every item's Properties window keeps Windows' one size (380 x 520)
    /// and cannot be resized, as in Windows 11 File Explorer. Off by
    /// default, the owner's choice: the window opens at that size and can
    /// be made larger. Stored as `fixedPropertiesSize`, only when on.
    #[serde(rename = "fixedPropertiesSize", skip_serializing_if = "std::ops::Not::not")]
    pub fixed_properties_size: bool,
    /// The GitHub star prompt may pop up (UPD-023), as the owner chose.
    /// Off, it never does, as Windows 11 File Explorer asks for nothing
    /// of the kind; Dismiss still keeps it away for good either way. A
    /// preference of the user, so it is exported, unlike the prompt's
    /// count and dismissal. Stored as `askForStar`, only when off.
    #[serde(rename = "askForStar", skip_serializing_if = "is_true")]
    pub ask_for_star: bool,
    /// Ctrl+plus and Ctrl+minus on the main keyboard change the text size
    /// (VIEW-043). On by default, the owner's choice; off, they do
    /// nothing, as in Windows 11 File Explorer, where only Ctrl+plus on
    /// the number pad does something (it sizes the Details columns to
    /// fit, VIEW-072). Stored as `ctrlPlusMinusTextSize`, only when off.
    #[serde(rename = "ctrlPlusMinusTextSize", skip_serializing_if = "is_true")]
    pub ctrl_plus_minus_text_size: bool,
    /// The app's own keyboard and mouse shortcuts, which Windows 11
    /// File Explorer lacks, work: Ctrl+Q, F7, F9, the terminal keys, the
    /// search tool's, Alt with a digit and the others of
    /// `ox-app`'s `window::extra_keys`. On by default, the owner's
    /// choice; off, they do nothing, as in Windows. Ctrl+comma, the way
    /// back to Settings, works either way. Stored as
    /// `extraKeyboardShortcuts`, only when off.
    #[serde(rename = "extraKeyboardShortcuts", skip_serializing_if = "is_true")]
    pub extra_keyboard_shortcuts: bool,
    /// The command palette, which Windows 11 File Explorer lacks: Ctrl+Shift+P
    /// and "…" > "Command palette…" open a search over the window's
    /// commands, recent folders, Quick access and typed paths (`ox-app`'s
    /// `window::command_palette`). On by default, the owner's choice;
    /// stored only when off, which leaves neither the key nor the menu
    /// item, as in Windows.
    #[serde(skip_serializing_if = "is_true")]
    pub command_palette: bool,
    /// The keys the user gave commands in Settings > Menus & shortcuts >
    /// "Customize keyboard shortcuts", which replace each command's own
    /// keys (`ox-app`'s `window::shortcut_registry`); see
    /// [`super::shortcuts`]. Stored as `customShortcuts`, only when there
    /// is one.
    #[serde(rename = "customShortcuts", skip_serializing_if = "CustomShortcuts::is_empty")]
    pub custom_shortcuts: CustomShortcuts,
    /// The custom keys of [`Self::custom_shortcuts`] work. On by default,
    /// the owner's choice; off, as in Pure Windows mode, every command has
    /// its own keys again and the custom keys stay stored. Stored as
    /// `useCustomShortcuts`, only when off.
    #[serde(rename = "useCustomShortcuts", skip_serializing_if = "is_true")]
    pub use_custom_shortcuts: bool,
    /// Settings > General > "Pure Windows mode" is on
    /// ([`windows_mode`]): what each of its settings was before it was
    /// turned on, by key, which turning it off puts back. Off by default,
    /// so stored as `behaveLikeWindows` only when on.
    #[serde(rename = "behaveLikeWindows", skip_serializing_if = "Option::is_none")]
    pub windows_mode_before: Option<Map<String, Value>>,
    /// The display style of every folder without its own, once the user
    /// changed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_defaults: Option<ViewProperties>,
    /// The folders that keep their own display style, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folder_views: SharedList<FolderView>,
    /// The Group by the user chose in Downloads while folders share one
    /// style. Downloads is grouped by date modified until then, as in
    /// Windows Explorer. Stored only once chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloads_group_by: Option<GroupBy>,
    /// Look for a newer release once a day when the app starts (UPD-001).
    /// On by default; stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub update_checks: bool,
    /// Show the update notices while a release waits: the command bar's
    /// Update button, the status bar's Update available and the notice
    /// the daily check pops up (UPD-001). Stored as `showUpdateButton`,
    /// its name from when it hid only the button. On by default, as the
    /// owner chose; stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub show_update_button: bool,
    /// When the app last looked for a release by itself, in seconds since
    /// the Unix epoch. Stored once it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_checked_at: Option<u64>,
    /// The release whose notice was dismissed with Later; its notice does
    /// not pop up again. Stored once one was dismissed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_notice_dismissed: Option<String>,
    /// How many times the app has started, counted for the GitHub star
    /// prompt until it is dismissed. Stored once the app has started.
    #[serde(skip_serializing_if = "is_zero")]
    pub star_prompt_launches: u32,
    /// The GitHub star prompt was dismissed or its Star on GitHub pressed,
    /// so it never pops up again. Stored only once it was.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub star_prompt_dismissed: bool,
    /// The one-time hint that the settings search moved to the window's
    /// search box was shown and put away, or this profile never had the
    /// earlier Settings, so it never shows (again). Stored only once it
    /// is so.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub settings_search_hint_seen: bool,
    /// The question of the very first start, whether to use Pure Windows
    /// mode, has yet to be answered: set when the app starts without a
    /// settings file, and cleared by the answer. Stored only while it is
    /// so, so the settings of every earlier version read as answered.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub first_start_choice_due: bool,
    /// Until when "Remind me later" keeps the prompt to make the app the
    /// default file explorer away, in seconds since the Unix epoch.
    /// Stored once it was pressed.
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub default_prompt_snooze_until: u64,
}

/// The longest release version a dismissed update notice may name.
const MAX_RELEASE_VERSION: usize = 32;

/// Whether `version` looks like a release version, digits and dots.
fn is_release_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= MAX_RELEASE_VERSION
        && version.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The most sidebar sections that may be hidden, and the longest key.
const MAX_HIDDEN_SECTIONS: usize = 16;
const MAX_SECTION_KEY: usize = 32;

/// The most sidebar places that may be hidden one by one, and the longest
/// location.
const MAX_HIDDEN_PLACES: usize = 64;
/// The most files Favorites keeps.
const MAX_FAVORITES: usize = 500;
const MAX_PLACE_LOCATION: usize = 4096;

/// The sidebar icon sizes the user may choose, in pixels; 0 is automatic.
pub const SIDEBAR_ICON_SIZES: [u32; 5] = [0, 16, 22, 32, 48];

/// True for the automatic sidebar icon size, which is not stored.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
fn is_automatic_icon_size(size: &u32) -> bool {
    *size == 0
}

impl Default for Preferences {
    #[expect(clippy::too_many_lines, reason = "one line per preference")]
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            view: View::default(),
            show_details_pane: false,
            show_hidden: false,
            auto_index: true,
            context_menu: ContextMenu::default(),
            strip_position: StripPosition::Pointer,
            column_header_style: ColumnHeaderStyle::OpenXplorer,
            icon_spacing: IconSpacing::Windows,
            column_title_line: true,
            animate_menus: false,
            name_column_windows_width: false,
            shift_f10_classic: false,
            f6_like_windows: false,
            classic_menu_chosen: false,
            item_counts_chosen: false,
            remote_previews_off_chosen: false,
            network_interval: DEFAULT_NETWORK_INTERVAL,
            show_drive_letters: true,
            text_size: DEFAULT_TEXT_SIZE,
            sidebar_width: None,
            search_box_width: None,
            details_preview_height: None,
            details_pane_width: None,
            column_widths: None,
            window_size: None,
            dialog_size: None,
            show_full_path: false,
            editable_location: false,
            external_folders_in_new_window: false,
            browse_archives: true,
            zip_opening: ZipOpening::Folder,
            ask_archive_password: false,
            compress_to_opens_dialog: false,
            details_pane_options: DetailsPaneOptions::default(),
            view_options: ViewOptions::default(),
            full_path_in_title: false,
            confirm_trash: false,
            confirm_delete: true,
            confirm_empty_trash: true,
            delete_removable_permanently: false,
            confirm_close_tabs: false,
            ask_to_run_programs: false,
            run_installed_launchers: false,
            progress_details: false,
            recycle_replaced_files: true,
            copy_verify: CopyVerify::Off,
            copy_speed_limit_mib: 0,
            restore_over_original: false,
            extension_word_starts: false,
            show_all_search_matches: false,
            neutral_selection_colors: false,
            recent_files_in_navigation_pane: true,
            connect_external_shares: false,
            modal_dialogs_on_gnome: false,
            allow_linux_name_characters: false,
            shortcut_suffix: true,
            advanced_bulk_rename: true,
            enabled_service_actions: Vec::new(),
            desktop_font: false,
            sharp_text: false,
            system_window_decorations: false,
            hide_sidebar: false,
            hide_expand_arrows: false,
            more_navigation_pane_items: true,
            more_tab_menu_items: true,
            own_menu_commands: true,
            more_navigation_pane_menu_items: true,
            confirm_finished_actions: true,
            details_pane_options_menu: true,
            search_options_in_box: false,
            open_with_search_field: true,
            double_click_duplicates_tab: true,
            middle_click_duplicates_tab: false,
            named_tab_sessions: true,
            mark_previous_versions: true,
            show_places_button: true,
            show_settings_button: true,
            status_bar_notes: true,
            lock_emblems: true,
            sort_folder_shortcuts_with_folders: false,
            empty_space_double_click: EmptySpaceDoubleClick::Nothing,
            show_git_status: true,
            colour_tags: false,
            folder_tree_and_terminal_in_view_menu: true,
            text_size_in_view_menu: true,
            more_sort_and_column_items: true,
            linux_file_manager_commands: false,
            select_matching_in_more_menu: true,
            disk_usage_analyzer: true,
            address_history_button: true,
            file_organizer: true,
            sidebar_icon_size: 0,
            hidden_sidebar_sections: Vec::new(),
            hidden_sidebar_places: Vec::new(),
            open_tabs_at_end: false,
            return_before_mount_on_unmount: false,
            home_quick_access: false,
            favorites: SharedList::default(),
            home_folded: Vec::new(),
            gallery_folders: Vec::new(),
            use_system_icons: false,
            keep_sidebar_icons: false,
            use_icon_files: false,
            directory_file_icons: false,
            icon_files: Vec::new(),
            symbol_font: None,
            explorer_icons: None,
            file_icons: FileIcons::new(),
            restore_session: false,
            stay_ready: true,
            ask_to_make_default: true,
            startup_folder: None,
            begin_in_split_view: false,
            offer_split_view: true,
            tab_switches_split_panes: false,
            folder_tree: FolderTreeOptions::default(),
            absolute_dates: true,
            per_folder_views: true,
            selection_marker: false,
            item_checks_on_ctrl: true,
            expandable_folders: false,
            compact_density: false,
            show_extensions: false,
            preview_pane: false,
            open_folders_in_own_window: false,
            single_click_open: false,
            underline_titles_always: false,
            hide_infotips: false,
            hide_status_bar: false,
            hide_type_overlay: false,
            hide_preview_handlers: false,
            space_quick_preview: true,
            type_into_search_box: false,
            show_search_filter_bar: false,
            search_contents: false,
            search_system_directories: true,
            search_compressed_files: false,
            paste_pictures_as_files: true,
            copy_paths_as_text: true,
            fixed_properties_size: false,
            ask_for_star: true,
            ctrl_plus_minus_text_size: true,
            extra_keyboard_shortcuts: true,
            command_palette: true,
            custom_shortcuts: CustomShortcuts::new(),
            use_custom_shortcuts: true,
            windows_mode_before: None,
            view_defaults: None,
            folder_views: SharedList::default(),
            downloads_group_by: None,
            update_checks: true,
            show_update_button: true,
            update_checked_at: None,
            update_notice_dismissed: None,
            star_prompt_launches: 0,
            star_prompt_dismissed: false,
            settings_search_hint_seen: false,
            first_start_choice_due: false,
            default_prompt_snooze_until: 0,
        }
    }
}

impl Preferences {
    fn apply_service_actions(&mut self, keys: Option<&Vec<String>>) {
        if let Some(keys) = keys.filter(|keys| {
            keys.len() <= 256
                && keys
                    .iter()
                    .all(|key| key.len() <= 4096 && !key.chars().any(char::is_control))
        }) {
            self.enabled_service_actions.clone_from(keys);
        }
    }

    /// The questions asked before trashing, deleting, emptying the Trash,
    /// closing several tabs and running programs (SET-010).
    /// Compact view (VIEW-067), file name extensions (VIEW-069) and the
    /// Preview pane (VIEW-070).
    fn apply_names_and_panes(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.compact_density, update.compact_density);
        replace_if_some(&mut self.show_extensions, update.show_extensions);
        replace_if_some(&mut self.preview_pane, update.preview_pane);
    }

    /// Folder Options' choices that only it sets: how folders open, how
    /// a click opens an item, the infotips, the status bar, the Preview pane's contents, typing in the
    /// file list and what searches look at.
    fn apply_folder_options(&mut self, update: &PreferencesUpdate) {
        replace_if_some(
            &mut self.open_folders_in_own_window,
            update.open_folders_in_own_window,
        );
        replace_if_some(&mut self.single_click_open, update.single_click_open);
        replace_if_some(&mut self.underline_titles_always, update.underline_titles_always);
        replace_if_some(&mut self.hide_infotips, update.hide_infotips);
        replace_if_some(&mut self.hide_status_bar, update.hide_status_bar);
        replace_if_some(&mut self.hide_type_overlay, update.hide_type_overlay);
        replace_if_some(&mut self.hide_preview_handlers, update.hide_preview_handlers);
        replace_if_some(&mut self.space_quick_preview, update.space_quick_preview);
        replace_if_some(&mut self.type_into_search_box, update.type_into_search_box);
        replace_if_some(&mut self.search_contents, update.search_contents);
        replace_if_some(
            &mut self.search_system_directories,
            update.search_system_directories,
        );
        replace_if_some(&mut self.search_compressed_files, update.search_compressed_files);
        replace_if_some(&mut self.show_search_filter_bar, update.show_search_filter_bar);
    }

    /// The clipboard's extras beyond Windows, which can be turned off: a
    /// picture pasted as a file (CLIP-015) and the paths copied as text
    /// (CLIP-004).
    /// Also whether Ctrl+plus and Ctrl+minus change the text size, whether
    /// the extra keyboard shortcuts work, and "Pure Windows mode"'s
    /// earlier values, which set these among others.
    fn apply_clipboard_options(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.paste_pictures_as_files, update.paste_pictures_as_files);
        replace_if_some(&mut self.copy_paths_as_text, update.copy_paths_as_text);
        replace_if_some(
            &mut self.ctrl_plus_minus_text_size,
            update.ctrl_plus_minus_text_size,
        );
        replace_if_some(
            &mut self.extra_keyboard_shortcuts,
            update.extra_keyboard_shortcuts,
        );
        replace_if_some(&mut self.command_palette, update.command_palette);
        if let Some(shortcuts) = &update.custom_shortcuts {
            self.custom_shortcuts = canonical_custom_shortcuts(shortcuts);
        }
        replace_if_some(&mut self.use_custom_shortcuts, update.use_custom_shortcuts);
        match &update.windows_mode {
            Some(windows_mode::WindowsModeChange::On(before)) => {
                self.windows_mode_before = Some(before.clone());
            }
            Some(windows_mode::WindowsModeChange::Off) => self.windows_mode_before = None,
            None => {}
        }
    }

    fn apply_confirmations(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.confirm_trash, update.confirm_trash);
        replace_if_some(&mut self.confirm_delete, update.confirm_delete);
        replace_if_some(&mut self.confirm_empty_trash, update.confirm_empty_trash);
        replace_if_some(
            &mut self.delete_removable_permanently,
            update.delete_removable_permanently,
        );
        replace_if_some(&mut self.recycle_replaced_files, update.recycle_replaced_files);
        replace_if_some(&mut self.copy_verify, update.copy_verify);
        let speed_limit = update
            .copy_speed_limit_mib
            .filter(|limit| COPY_SPEED_LIMITS.contains(limit));
        replace_if_some(&mut self.copy_speed_limit_mib, speed_limit);
        replace_if_some(&mut self.restore_over_original, update.restore_over_original);
        replace_if_some(&mut self.extension_word_starts, update.extension_word_starts);
        replace_if_some(&mut self.show_all_search_matches, update.show_all_search_matches);
        replace_if_some(
            &mut self.neutral_selection_colors,
            update.neutral_selection_colors,
        );
        replace_if_some(
            &mut self.recent_files_in_navigation_pane,
            update.recent_files_in_navigation_pane,
        );
        replace_if_some(&mut self.connect_external_shares, update.connect_external_shares);
        replace_if_some(&mut self.modal_dialogs_on_gnome, update.modal_dialogs_on_gnome);
        replace_if_some(
            &mut self.allow_linux_name_characters,
            update.allow_linux_name_characters,
        );
        replace_if_some(&mut self.shortcut_suffix, update.shortcut_suffix);
        replace_if_some(&mut self.advanced_bulk_rename, update.advanced_bulk_rename);
        replace_if_some(&mut self.confirm_close_tabs, update.confirm_close_tabs);
        replace_if_some(&mut self.ask_to_run_programs, update.ask_to_run_programs);
        replace_if_some(&mut self.run_installed_launchers, update.run_installed_launchers);
    }

    /// The sidebar sections and places hidden: up to 16 short ASCII keys
    /// and up to 64 locations, else ignored.
    fn apply_hidden_sidebar_items(&mut self, update: &PreferencesUpdate) {
        let sections = update.hidden_sidebar_sections.as_ref().filter(|sections| {
            sections.len() <= MAX_HIDDEN_SECTIONS
                && sections.iter().all(|key| {
                    !key.is_empty()
                        && key.len() <= MAX_SECTION_KEY
                        && key.chars().all(|c| c.is_ascii_alphanumeric())
                })
        });
        if let Some(sections) = sections {
            self.hidden_sidebar_sections.clone_from(sections);
        }
        let places = update.hidden_sidebar_places.as_ref().filter(|places| {
            places.len() <= MAX_HIDDEN_PLACES
                && places.iter().all(|uri| {
                    !uri.is_empty() && uri.len() <= MAX_PLACE_LOCATION && !uri.contains(char::is_control)
                })
        });
        if let Some(places) = places {
            self.hidden_sidebar_places.clone_from(places);
        }
        if let Some(favorites) = &update.favorites {
            self.favorites = canonical_favorites(favorites).into();
        }
        let folded = update.home_folded.as_ref().filter(|keys| {
            keys.len() <= MAX_HIDDEN_SECTIONS
                && keys.iter().all(|key| {
                    !key.is_empty()
                        && key.len() <= MAX_SECTION_KEY
                        && key.chars().all(|c| c.is_ascii_alphanumeric())
                })
        });
        if let Some(folded) = folded {
            self.home_folded.clone_from(folded);
        }
        if let Some(folders) = &update.gallery_folders {
            self.gallery_folders = canonical_gallery_folders(folders);
        }
        replace_if_some(&mut self.use_system_icons, update.use_system_icons);
        replace_if_some(&mut self.keep_sidebar_icons, update.keep_sidebar_icons);
        replace_if_some(&mut self.use_icon_files, update.use_icon_files);
        replace_if_some(&mut self.directory_file_icons, update.directory_file_icons);
        if let Some(files) = &update.icon_files {
            self.icon_files = canonical_icon_files(files);
        }
        if let Some(font) = &update.symbol_font {
            if font.is_empty() {
                self.symbol_font = None;
            } else if is_symbol_font_path(font) {
                self.symbol_font = Some(font.clone());
            }
        }
        if let Some(folder) = &update.explorer_icons {
            if folder.is_empty() {
                self.explorer_icons = None;
            } else if is_folder_path(folder) {
                self.explorer_icons = Some(folder.clone());
            }
        }
        if let Some(icons) = &update.file_icons {
            self.file_icons = canonical_file_icons(icons);
        }
    }

    /// Whether `uri` is among the Favorites, compared by its canonical
    /// form ([`favorite_key`]), as it may come from GIO (HOME-014).
    pub fn is_favorite(&self, uri: &str) -> bool {
        favorite_key(uri).is_some_and(|key| self.favorites.contains(&key))
    }

    /// The daily update check: whether it runs, when it last did, whether
    /// the command bar shows Update, and the
    /// release whose notice was dismissed (UPD-001).
    fn apply_update_checks(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.update_checks, update.update_checks);
        replace_if_some(&mut self.show_update_button, update.show_update_button);
        if let Some(checked_at) = update.update_checked_at {
            self.update_checked_at = Some(checked_at);
        }
        if let Some(version) = update
            .update_notice_dismissed
            .as_deref()
            .filter(|version| is_release_version(version))
        {
            self.update_notice_dismissed = Some(version.to_owned());
        }
    }

    /// The GitHub star prompt: whether it may pop up, its launch count,
    /// and its dismissal, which nothing takes back. Also whether the
    /// Properties windows keep one size, to keep [`Self::apply`] short.
    fn apply_star_prompt(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.ask_for_star, update.ask_for_star);
        replace_if_some(&mut self.fixed_properties_size, update.fixed_properties_size);
        replace_if_some(&mut self.star_prompt_launches, update.star_prompt_launches);
        if update.star_prompt_dismissed == Some(true) {
            self.star_prompt_dismissed = true;
        }
        if update.settings_search_hint_seen == Some(true) {
            self.settings_search_hint_seen = true;
        }
        if let Some(due) = update.first_start_choice_due {
            self.first_start_choice_due = due;
        }
        replace_if_some(&mut self.stay_ready, update.stay_ready);
        replace_if_some(&mut self.ask_to_make_default, update.ask_to_make_default);
        replace_if_some(
            &mut self.default_prompt_snooze_until,
            update.default_prompt_snooze_until,
        );
    }

    /// Applies every valid value in `update` and silently ignores the rest,
    /// exactly like `update_preferences` in the Python app. A present
    /// `column_widths` replaces all saved column widths.
    #[expect(clippy::too_many_lines, reason = "one line per preference")]
    pub fn apply(&mut self, update: &PreferencesUpdate) {
        let text_size = update.text_size.filter(|size| TEXT_SIZES.contains(size));
        let network_interval = update
            .network_interval
            .filter(|interval| NETWORK_INTERVALS.contains(interval));
        let sidebar_width = update
            .sidebar_width
            .and_then(|width| bounded_width(width, SIDEBAR_WIDTHS));
        let search_box_width = update
            .search_box_width
            .and_then(|width| bounded_width(width, SEARCH_BOX_WIDTHS));
        let details_preview_height = update
            .details_preview_height
            .map(|height| height.map(|height| bounded_width(height, DETAILS_PREVIEW_HEIGHTS)));
        let details_pane_width = update
            .details_pane_width
            .map(|width| width.map(|width| bounded_width(width, DETAILS_PANE_WIDTHS)));
        let column_widths = update.column_widths.as_deref().map(ColumnWidths::from_values);

        replace_if_some(&mut self.theme, update.theme);
        replace_if_some(&mut self.view, update.view);
        replace_if_some(&mut self.show_details_pane, update.show_details_pane);
        replace_if_some(&mut self.show_hidden, update.show_hidden);
        replace_if_some(&mut self.auto_index, update.auto_index);
        replace_if_some(&mut self.context_menu, update.context_menu);
        if let Some(menu) = update.context_menu {
            self.classic_menu_chosen = menu == ContextMenu::Win10;
        }
        replace_if_some(&mut self.network_interval, network_interval);
        replace_if_some(&mut self.show_drive_letters, update.show_drive_letters);
        replace_if_some(&mut self.text_size, text_size);
        replace_if_some(&mut self.show_full_path, update.show_full_path);
        replace_if_some(&mut self.editable_location, update.editable_location);
        replace_if_some(
            &mut self.external_folders_in_new_window,
            update.external_folders_in_new_window,
        );
        replace_if_some(&mut self.full_path_in_title, update.full_path_in_title);
        self.apply_confirmations(update);
        self.apply_service_actions(update.enabled_service_actions.as_ref());
        self.apply_appearance(update);
        replace_if_some(&mut self.f6_like_windows, update.f6_like_windows);
        replace_if_some(&mut self.progress_details, update.progress_details);
        replace_if_some(&mut self.hide_sidebar, update.hide_sidebar);
        replace_if_some(&mut self.hide_expand_arrows, update.hide_expand_arrows);
        replace_if_some(
            &mut self.more_navigation_pane_items,
            update.more_navigation_pane_items,
        );
        replace_if_some(&mut self.more_tab_menu_items, update.more_tab_menu_items);
        replace_if_some(&mut self.own_menu_commands, update.own_menu_commands);
        replace_if_some(
            &mut self.more_navigation_pane_menu_items,
            update.more_navigation_pane_menu_items,
        );
        replace_if_some(
            &mut self.confirm_finished_actions,
            update.confirm_finished_actions,
        );
        replace_if_some(
            &mut self.details_pane_options_menu,
            update.details_pane_options_menu,
        );
        replace_if_some(&mut self.search_options_in_box, update.search_options_in_box);
        replace_if_some(&mut self.open_with_search_field, update.open_with_search_field);
        replace_if_some(
            &mut self.folder_tree_and_terminal_in_view_menu,
            update.folder_tree_and_terminal_in_view_menu,
        );
        replace_if_some(&mut self.text_size_in_view_menu, update.text_size_in_view_menu);
        replace_if_some(
            &mut self.more_sort_and_column_items,
            update.more_sort_and_column_items,
        );
        replace_if_some(
            &mut self.linux_file_manager_commands,
            update.linux_file_manager_commands,
        );
        replace_if_some(
            &mut self.select_matching_in_more_menu,
            update.select_matching_in_more_menu,
        );
        replace_if_some(&mut self.disk_usage_analyzer, update.disk_usage_analyzer);
        replace_if_some(&mut self.address_history_button, update.address_history_button);
        replace_if_some(&mut self.file_organizer, update.file_organizer);
        let icon_size = update
            .sidebar_icon_size
            .filter(|size| SIDEBAR_ICON_SIZES.contains(size));
        replace_if_some(&mut self.sidebar_icon_size, icon_size);
        self.apply_hidden_sidebar_items(update);
        if let Some(width) = search_box_width {
            self.search_box_width = Some(width);
        }
        match details_preview_height {
            Some(None) => self.details_preview_height = None,
            Some(Some(Some(height))) => self.details_preview_height = Some(height),
            Some(Some(None)) | None => {}
        }
        match details_pane_width {
            Some(None) => self.details_pane_width = None,
            Some(Some(Some(width))) => self.details_pane_width = Some(width),
            Some(Some(None)) | None => {}
        }
        if let Some(width) = sidebar_width {
            self.sidebar_width = Some(width);
        }
        if let Some(widths) = column_widths {
            self.column_widths = Some(widths);
        }
        if let Some(size) = update.window_size.filter(|size| size.is_valid()) {
            self.window_size = Some(size);
        }
        if let Some(size) = update.dialog_size.filter(|size| size.is_valid()) {
            self.dialog_size = Some(WindowSize {
                maximized: false,
                ..size
            });
        }
        replace_if_some(&mut self.browse_archives, update.browse_archives);
        replace_if_some(&mut self.zip_opening, update.zip_opening);
        replace_if_some(&mut self.ask_archive_password, update.ask_archive_password);
        replace_if_some(
            &mut self.compress_to_opens_dialog,
            update.compress_to_opens_dialog,
        );
        replace_if_some(&mut self.strip_position, update.strip_position);
        replace_if_some(&mut self.column_header_style, update.column_header_style);
        replace_if_some(&mut self.icon_spacing, update.icon_spacing);
        replace_if_some(&mut self.column_title_line, update.column_title_line);
        replace_if_some(&mut self.animate_menus, update.animate_menus);
        replace_if_some(
            &mut self.name_column_windows_width,
            update.name_column_windows_width,
        );
        if let Some(options) = &update.details_pane_options {
            self.details_pane_options = options.clone();
        }
        let columns_changed = self.apply_view_options(update);
        replace_if_some(&mut self.open_tabs_at_end, update.open_tabs_at_end);
        replace_if_some(
            &mut self.return_before_mount_on_unmount,
            update.return_before_mount_on_unmount,
        );
        replace_if_some(&mut self.home_quick_access, update.home_quick_access);
        replace_if_some(&mut self.restore_session, update.restore_session);
        replace_if_some(&mut self.begin_in_split_view, update.begin_in_split_view);
        replace_if_some(&mut self.offer_split_view, update.offer_split_view);
        replace_if_some(
            &mut self.tab_switches_split_panes,
            update.tab_switches_split_panes,
        );
        if let Some(folder) = &update.startup_folder {
            if folder.is_empty() {
                self.startup_folder = None;
            } else if let Ok(uri) = location::normalise_navigation(folder, None, &glib::home_dir()) {
                self.startup_folder = Some(location::without_user(&uri));
            }
        }
        replace_if_some(&mut self.folder_tree, update.folder_tree);
        replace_if_some(&mut self.absolute_dates, update.absolute_dates);
        replace_if_some(&mut self.per_folder_views, update.per_folder_views);
        replace_if_some(&mut self.selection_marker, update.selection_marker);
        replace_if_some(&mut self.item_checks_on_ctrl, update.item_checks_on_ctrl);
        replace_if_some(&mut self.expandable_folders, update.expandable_folders);
        self.apply_names_and_panes(update);
        self.apply_folder_options(update);
        self.apply_clipboard_options(update);
        if let Some(defaults) = &update.view_defaults {
            self.view_defaults = Some(defaults.clone());
        }
        if let Some(folder_views) = &update.folder_views {
            self.folder_views = folder_views.clone().into();
        }
        self.downloads_group_by = update.downloads_group_by.or(self.downloads_group_by);
        self.apply_update_checks(update);
        self.apply_star_prompt(update);
        self.sync_style_defaults(update, columns_changed);
    }

    /// Applies the opt-in desktop look and context-menu keyboard behaviour.
    fn apply_appearance(&mut self, update: &PreferencesUpdate) {
        replace_if_some(&mut self.desktop_font, update.desktop_font);
        replace_if_some(&mut self.sharp_text, update.sharp_text);
        replace_if_some(
            &mut self.system_window_decorations,
            update.system_window_decorations,
        );
        replace_if_some(&mut self.shift_f10_classic, update.shift_f10_classic);
        replace_if_some(
            &mut self.double_click_duplicates_tab,
            update.double_click_duplicates_tab,
        );
        replace_if_some(
            &mut self.middle_click_duplicates_tab,
            update.middle_click_duplicates_tab,
        );
        replace_if_some(&mut self.named_tab_sessions, update.named_tab_sessions);
        replace_if_some(&mut self.mark_previous_versions, update.mark_previous_versions);
        replace_if_some(&mut self.show_places_button, update.show_places_button);
        replace_if_some(&mut self.show_settings_button, update.show_settings_button);
        replace_if_some(&mut self.status_bar_notes, update.status_bar_notes);
        replace_if_some(&mut self.lock_emblems, update.lock_emblems);
        replace_if_some(
            &mut self.sort_folder_shortcuts_with_folders,
            update.sort_folder_shortcuts_with_folders,
        );
        replace_if_some(
            &mut self.empty_space_double_click,
            update.empty_space_double_click,
        );
        replace_if_some(&mut self.show_git_status, update.show_git_status);
        replace_if_some(&mut self.colour_tags, update.colour_tags);
    }

    /// Takes the view options of `update`; true when their details columns
    /// changed. Only such a change reaches the shared style: a thumbnail
    /// toggle sends the whole view options too.
    fn apply_view_options(&mut self, update: &PreferencesUpdate) -> bool {
        let Some(options) = &update.view_options else {
            return false;
        };
        let columns_changed = options.details_columns != self.view_options.details_columns;
        self.view_options = options.clone();
        self.item_counts_chosen = options.count_folder_items;
        self.remote_previews_off_chosen = !options.remote_previews;
        columns_changed
    }

    /// Global Settings changes also update the shared display style: the
    /// column widths, and the details columns when `columns_changed`.
    fn sync_style_defaults(&mut self, update: &PreferencesUpdate, columns_changed: bool) {
        let Some(defaults) = self.view_defaults.as_mut() else {
            return;
        };
        if update.column_widths.is_some() {
            defaults.column_widths.clone_from(&self.column_widths);
        }
        if columns_changed {
            defaults.details_columns = Some(self.view_options.details_columns.clone());
        }
    }

    /// Keeps `properties` as the display style of `uri` with `scope`, as
    /// [`Settings::remember_view`](super::Settings::remember_view) saves it.
    pub fn remember_view(&mut self, uri: &str, properties: ViewProperties, scope: ViewScope) {
        if scope == ViewScope::AllFolders {
            self.downloads_group_by = Some(properties.grouping());
        }
        super::view_properties::remember(
            &mut self.folder_views,
            &mut self.view_defaults,
            uri,
            properties,
            scope,
        );
    }

    /// The display style `uri` is shown in, where `downloads` is the
    /// Downloads folder: as [`Self::view_for`], except that Downloads is
    /// grouped by date modified, as in Windows Explorer, until the user
    /// chooses another Group by there (VIEW-022). That choice is kept in
    /// Downloads' own style when each folder keeps one, else apart from
    /// the shared style.
    ///
    /// Network keeps a style of its own whether or not each folder does:
    /// Tiles grouped by type ("Computer"), as Windows 11 shows devices,
    /// until the user chooses another view there ([`Self::network_style`]).
    pub fn view_in(&self, uri: &str, downloads: Option<&str>) -> ViewProperties {
        if let Some(place) = own_style_place(uri) {
            return self.own_place_style(place);
        }
        let mut style = self.view_for(uri);
        let in_downloads = downloads.is_some_and(|downloads| location::same_location(downloads, uri));
        let own_style = self.per_folder_views
            && super::view_properties::saved_style_for(&self.folder_views, uri).is_some();
        if in_downloads && !own_style {
            style.set_grouping(self.downloads_group_by.unwrap_or(GroupBy::Modified));
        }
        style
    }

    /// The style of Network: the one saved for it, else Tiles grouped by
    /// type, with the shared columns and widths.
    pub fn network_style(&self) -> ViewProperties {
        self.own_place_style(location::NETWORK_URI)
    }

    /// The style of `place`, Network or This PC, which keep one of their
    /// own whether or not each folder does: the one saved for it, else
    /// Windows 11's Tiles grouped by type (This PC sorted by type too),
    /// with the shared columns and widths.
    fn own_place_style(&self, place: &str) -> ViewProperties {
        let mut style = self.view_for(place);
        let Some((saved, _)) = super::view_properties::saved_style_for(&self.folder_views, place) else {
            // 最近文件和最近位置保留用户常规视图模式，默认按使用时间倒序排列（最新使用的在前）。
            if matches!(place, location::RECENT_URI | location::RECENT_LOCATIONS_URI) {
                style.set_grouping(GroupBy::None);
                "accessed".clone_into(&mut style.sort);
                style.descending = true;
                style.folders_first = false;
                return style;
            }
            NETWORK_MODE.clone_into(&mut style.mode);
            style.set_grouping(GroupBy::Type);
            // Windows 11 sorts This PC by type, drives before locations.
            if location::same_location(place, location::PC_URI) {
                "type".clone_into(&mut style.sort);
                style.descending = false;
            }
            return style;
        };
        let mut own = saved.clone();
        if own.details_columns.is_none() {
            own.details_columns = style.details_columns.take();
        }
        if own.column_widths.is_none() {
            own.column_widths = style.column_widths.take();
        }
        own
    }

    /// The display style `uri` is shown in: its own when each folder
    /// keeps one, else the shared style (VIEW-020).
    pub fn view_for(&self, uri: &str) -> ViewProperties {
        // Before a style was saved, the Python app's view.
        let defaults = self.view_defaults.clone().unwrap_or_else(|| ViewProperties {
            mode: match self.view {
                View::Details => "details",
                View::Grid => "icons",
            }
            .to_owned(),
            ..ViewProperties::default()
        });
        let mut style = if self.per_folder_views {
            super::view_properties::style_for(&self.folder_views, &defaults, uri)
        } else {
            defaults
        };
        style
            .details_columns
            .get_or_insert_with(|| self.view_options.details_columns.clone());
        if style.column_widths.is_none() {
            style.column_widths.clone_from(&self.column_widths);
        }
        style
    }
}

/// The view Network and This PC start in: Windows 11's Tiles.
const NETWORK_MODE: &str = "tiles";

/// The place among Network, This PC, Recent files and Recent locations that `uri` is, if it is one: the
/// places that keep a style of their own whether or not each folder does,
/// as Windows 11 keeps theirs.
pub fn own_style_place(uri: &str) -> Option<&'static str> {
    [
        location::NETWORK_URI,
        location::PC_URI,
        location::RECENT_URI,
        location::RECENT_LOCATIONS_URI,
    ]
    .into_iter()
    .find(|place| location::same_location(uri, place))
}

/// A partial preferences change; `None` leaves a preference unchanged and
/// out-of-range numbers are ignored when applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreferencesUpdate {
    /// New theme.
    pub theme: Option<Theme>,
    /// New view.
    pub view: Option<View>,
    /// Show or hide the details pane.
    pub show_details_pane: Option<bool>,
    /// Show or hide hidden files.
    pub show_hidden: Option<bool>,
    /// Enable or disable background indexing.
    pub auto_index: Option<bool>,
    /// New text size in percent.
    pub text_size: Option<u32>,
    /// New sidebar width in pixels; rounded when saved.
    pub sidebar_width: Option<f64>,
    /// New search box width in pixels; rounded when saved.
    pub search_box_width: Option<f64>,
    /// New height of the details pane's preview in pixels, rounded when
    /// saved; `Some(None)`, stored as `null`, returns it to the height its
    /// content needs.
    pub details_preview_height: Option<Option<f64>>,
    /// New width of the details and Preview panes in pixels, rounded when
    /// saved; `Some(None)`, stored as `null`, returns it to the width the
    /// window's size gives it.
    pub details_pane_width: Option<Option<f64>>,
    /// Replaces all column widths; an empty list resets them.
    pub column_widths: Option<Vec<ColumnWidth>>,
    /// New context menu style.
    pub context_menu: Option<ContextMenu>,
    /// Where the compact menu's strip sits.
    pub strip_position: Option<StripPosition>,
    /// How the Details view draws the sorted column's title.
    pub column_header_style: Option<ColumnHeaderStyle>,
    /// Cell spacing in icon views.
    pub icon_spacing: Option<IconSpacing>,
    /// Whether a line runs under the Details view's column titles.
    pub column_title_line: Option<bool>,
    /// See [`Preferences::animate_menus`].
    pub animate_menus: Option<bool>,
    /// Whether the Name column starts at Windows' 256 pixels.
    pub name_column_windows_width: Option<bool>,
    /// Whether Shift+F10 opens the classic menu.
    pub shift_f10_classic: Option<bool>,
    /// Whether F6 visits only the regions Windows 11's F6 does.
    pub f6_like_windows: Option<bool>,
    /// New network refresh interval in seconds.
    pub network_interval: Option<u32>,
    /// See [`Preferences::show_drive_letters`].
    pub show_drive_letters: Option<bool>,
    /// The size new windows open at.
    pub window_size: Option<WindowSize>,
    /// The size Open and Save dialogs open at.
    pub dialog_size: Option<WindowSize>,
    /// Show the full path in the address bar, or start at the closest place.
    pub show_full_path: Option<bool>,
    /// Open new windows with an editable address.
    pub editable_location: Option<bool>,
    /// Open folders from other apps in a new window, or in a new tab.
    pub external_folders_in_new_window: Option<bool>,
    /// Open archives as folders, or in their default application.
    pub browse_archives: Option<bool>,
    /// Open ZIPs in the tab or in their own window.
    pub zip_opening: Option<ZipOpening>,
    /// Ask for a password when compressing to ZIP or 7z.
    pub ask_archive_password: Option<bool>,
    /// Open the Create archive dialog from Compress to, or its submenu.
    pub compress_to_opens_dialog: Option<bool>,
    /// Replaces the details pane's options.
    pub details_pane_options: Option<DetailsPaneOptions>,
    /// Replaces the folder views' options.
    pub view_options: Option<ViewOptions>,
    /// Show the folder's full path in the window title.
    pub full_path_in_title: Option<bool>,
    /// Ask before moving items to the Trash.
    pub confirm_trash: Option<bool>,
    /// Ask before deleting items permanently.
    pub confirm_delete: Option<bool>,
    /// Ask before emptying the Recycle Bin.
    pub confirm_empty_trash: Option<bool>,
    /// See [`Preferences::delete_removable_permanently`].
    pub delete_removable_permanently: Option<bool>,
    /// See [`Preferences::recycle_replaced_files`].
    pub recycle_replaced_files: Option<bool>,
    /// See [`Preferences::copy_verify`].
    pub copy_verify: Option<CopyVerify>,
    /// New copy speed limit; one of [`COPY_SPEED_LIMITS`] or ignored.
    pub copy_speed_limit_mib: Option<u32>,
    /// See [`Preferences::restore_over_original`].
    pub restore_over_original: Option<bool>,
    /// See [`Preferences::extension_word_starts`].
    pub extension_word_starts: Option<bool>,
    /// See [`Preferences::show_all_search_matches`].
    pub show_all_search_matches: Option<bool>,
    /// See [`Preferences::neutral_selection_colors`].
    pub neutral_selection_colors: Option<bool>,
    /// See [`Preferences::recent_files_in_navigation_pane`].
    pub recent_files_in_navigation_pane: Option<bool>,
    /// See [`Preferences::connect_external_shares`].
    pub connect_external_shares: Option<bool>,
    /// See [`Preferences::modal_dialogs_on_gnome`].
    pub modal_dialogs_on_gnome: Option<bool>,
    /// See [`Preferences::allow_linux_name_characters`].
    pub allow_linux_name_characters: Option<bool>,
    /// See [`Preferences::shortcut_suffix`].
    pub shortcut_suffix: Option<bool>,
    /// See [`Preferences::advanced_bulk_rename`].
    pub advanced_bulk_rename: Option<bool>,
    /// Ask before closing a window with several tabs.
    pub confirm_close_tabs: Option<bool>,
    /// Ask whether to run a program or script that is opened.
    pub ask_to_run_programs: Option<bool>,
    /// See [`Preferences::run_installed_launchers`].
    pub run_installed_launchers: Option<bool>,
    /// Show the progress window's details.
    pub progress_details: Option<bool>,
    /// Replaces the allowlist of installed service actions.
    pub enabled_service_actions: Option<Vec<String>>,
    /// Use the desktop's font, or the Windows font stack.
    pub desktop_font: Option<bool>,
    /// Hint text to whole pixels, or leave font rendering to GTK.
    pub sharp_text: Option<bool>,
    /// Use the desktop's standard window decorations in new windows.
    pub system_window_decorations: Option<bool>,
    /// Hide or show the navigation pane.
    pub hide_sidebar: Option<bool>,
    /// Hide the navigation pane's expand arrows until it is pointed at, or
    /// always show them.
    pub hide_expand_arrows: Option<bool>,
    /// Keep the app's own rows in the navigation pane, or show Windows'.
    pub more_navigation_pane_items: Option<bool>,
    /// Keep the app's own tab menu, or show Windows'.
    pub more_tab_menu_items: Option<bool>,
    /// Keep the app's own commands in the menus, or list Windows' only.
    pub own_menu_commands: Option<bool>,
    /// Keep the app's own items in the navigation pane's menus, or show
    /// Windows'.
    pub more_navigation_pane_menu_items: Option<bool>,
    /// Confirm finished actions in a toast, or say nothing, as Windows.
    pub confirm_finished_actions: Option<bool>,
    /// Offer the details pane's options menu, or not, as Windows.
    pub details_pane_options_menu: Option<bool>,
    /// Write Search options' choices into the search box, as Windows.
    pub search_options_in_box: Option<bool>,
    /// Show "Find an application" in Open with, or not, as Windows.
    pub open_with_search_field: Option<bool>,
    /// Let a double-click on a tab copy it, or do nothing.
    pub double_click_duplicates_tab: Option<bool>,
    /// Duplicate the active tab on a middle-click on the new tab button.
    pub middle_click_duplicates_tab: Option<bool>,
    /// Offer Tab sessions in the tab menu, or not, as Windows.
    pub named_tab_sessions: Option<bool>,
    /// Mark tabs that show a previous version, or show them plainly.
    pub mark_previous_versions: Option<bool>,
    /// Show the Places button while the navigation pane is hidden, or not.
    pub show_places_button: Option<bool>,
    /// Show the command bar's Settings gear, or list Settings in "…".
    pub show_settings_button: Option<bool>,
    /// Show typed text and "Not updated live" in the status bar, or not.
    pub status_bar_notes: Option<bool>,
    /// Mark items the user cannot change with a lock, or not.
    pub lock_emblems: Option<bool>,
    /// See [`Preferences::sort_folder_shortcuts_with_folders`].
    pub sort_folder_shortcuts_with_folders: Option<bool>,
    /// See [`Preferences::empty_space_double_click`].
    pub empty_space_double_click: Option<EmptySpaceDoubleClick>,
    /// Show Git status and the branch in repositories, or not.
    pub show_git_status: Option<bool>,
    /// Offer colour tags, or not.
    pub colour_tags: Option<bool>,
    /// List Folder tree and Terminal in the View menu, or not.
    pub folder_tree_and_terminal_in_view_menu: Option<bool>,
    /// List the text size in the View menu, or not.
    pub text_size_in_view_menu: Option<bool>,
    /// Keep the app's own Sort and column titles' items, or show Windows'.
    pub more_sort_and_column_items: Option<bool>,
    /// Offer the commands other Linux file managers have, or only
    /// Windows' commands.
    pub linux_file_manager_commands: Option<bool>,
    /// Show Select items matching… in the "…" menu.
    pub select_matching_in_more_menu: Option<bool>,
    /// Offer Analyze disk usage… in menus.
    pub disk_usage_analyzer: Option<bool>,
    /// Show the address bar's history button, or Windows' address bar.
    pub address_history_button: Option<bool>,
    /// Offer the file organizer, or leave it out as Windows does.
    pub file_organizer: Option<bool>,
    /// New sidebar icon size; one of [`SIDEBAR_ICON_SIZES`] or ignored.
    pub sidebar_icon_size: Option<u32>,
    /// Replaces the hidden sidebar sections; up to 16 short ASCII keys,
    /// else ignored.
    pub hidden_sidebar_sections: Option<Vec<String>>,
    /// Replaces the sidebar places hidden one by one; up to 64 locations,
    /// else ignored.
    pub hidden_sidebar_places: Option<Vec<String>>,
    /// Open tabs from a folder at the end, or after the current tab.
    pub open_tabs_at_end: Option<bool>,
    /// See [`Preferences::return_before_mount_on_unmount`].
    pub return_before_mount_on_unmount: Option<bool>,
    /// Open Quick access on Home.
    pub home_quick_access: Option<bool>,
    /// Replaces the Favorites; up to 500 locations, else ignored.
    pub favorites: Option<Vec<String>>,
    /// Replaces Home's folded sections; up to 16 short ASCII keys, else
    /// ignored.
    pub home_folded: Option<Vec<String>>,
    /// Replaces the folders added to Gallery; local folders only, up to
    /// 64, each once.
    pub gallery_folders: Option<Vec<String>>,
    /// Use the desktop's icon theme instead of the bundled icons.
    pub use_system_icons: Option<bool>,
    /// Keep the sidebar's bundled Fluent icons while system icons are on.
    pub keep_sidebar_icons: Option<bool>,
    /// Turn icons from Windows icon files on or off.
    pub use_icon_files: Option<bool>,
    /// See [`Preferences::directory_file_icons`].
    pub directory_file_icons: Option<bool>,
    /// Replaces the chosen Windows icon files; see
    /// [`Preferences::icon_files`].
    pub icon_files: Option<Vec<String>>,
    /// The Windows symbol font to read glyphs from; empty forgets it. A
    /// path that is not an absolute `.ttf` or `.otf` path is ignored.
    pub symbol_font: Option<String>,
    /// The folder of Windows Explorer's command icons; empty forgets it. A
    /// path that is not absolute is ignored.
    pub explorer_icons: Option<String>,
    /// Replaces the chosen file icons; kinds and icons the app does not
    /// know are dropped.
    pub file_icons: Option<FileIcons>,
    /// Reopen the last window's tabs on a start without locations.
    pub restore_session: Option<bool>,
    /// Where new windows open; empty for Home. A location the location
    /// rules refuse is ignored.
    pub startup_folder: Option<String>,
    /// Open new windows split.
    pub begin_in_split_view: Option<bool>,
    /// Let tabs be split, or not.
    pub offer_split_view: Option<bool>,
    /// Let Tab move between the panes of a split tab.
    pub tab_switches_split_panes: Option<bool>,
    /// Replaces the folder tree's options.
    pub folder_tree: Option<FolderTreeOptions>,
    /// Show absolute dates instead of relative ones.
    pub absolute_dates: Option<bool>,
    /// Remember a display style for each folder.
    pub per_folder_views: Option<bool>,
    /// Show the hover selection marker.
    pub selection_marker: Option<bool>,
    /// Show the item check boxes only while Ctrl is held.
    pub item_checks_on_ctrl: Option<bool>,
    /// Let folders expand in place in the details view.
    pub expandable_folders: Option<bool>,
    /// Turn Compact view on or off.
    pub compact_density: Option<bool>,
    /// See [`Preferences::show_extensions`].
    pub show_extensions: Option<bool>,
    /// See [`Preferences::preview_pane`].
    pub preview_pane: Option<bool>,
    /// See [`Preferences::open_folders_in_own_window`].
    pub open_folders_in_own_window: Option<bool>,
    /// See [`Preferences::single_click_open`].
    pub single_click_open: Option<bool>,
    /// See [`Preferences::underline_titles_always`].
    pub underline_titles_always: Option<bool>,
    /// See [`Preferences::hide_infotips`].
    pub hide_infotips: Option<bool>,
    /// See [`Preferences::hide_status_bar`].
    pub hide_status_bar: Option<bool>,
    /// See [`Preferences::hide_type_overlay`].
    pub hide_type_overlay: Option<bool>,
    /// See [`Preferences::hide_preview_handlers`].
    pub hide_preview_handlers: Option<bool>,
    /// See [`Preferences::space_quick_preview`].
    pub space_quick_preview: Option<bool>,
    /// See [`Preferences::type_into_search_box`].
    pub type_into_search_box: Option<bool>,
    /// See [`Preferences::search_contents`].
    pub search_contents: Option<bool>,
    /// See [`Preferences::search_system_directories`].
    pub search_system_directories: Option<bool>,
    /// See [`Preferences::search_compressed_files`].
    pub search_compressed_files: Option<bool>,
    /// See [`Preferences::show_search_filter_bar`].
    pub show_search_filter_bar: Option<bool>,
    /// See [`Preferences::paste_pictures_as_files`].
    pub paste_pictures_as_files: Option<bool>,
    /// See [`Preferences::copy_paths_as_text`].
    pub copy_paths_as_text: Option<bool>,
    /// See [`Preferences::fixed_properties_size`].
    pub fixed_properties_size: Option<bool>,
    /// See [`Preferences::ask_for_star`].
    pub ask_for_star: Option<bool>,
    /// See [`Preferences::ctrl_plus_minus_text_size`].
    pub ctrl_plus_minus_text_size: Option<bool>,
    /// See [`Preferences::extra_keyboard_shortcuts`].
    pub extra_keyboard_shortcuts: Option<bool>,
    /// See [`Preferences::command_palette`].
    pub command_palette: Option<bool>,
    /// Replaces the custom keyboard shortcuts; commands and keys that do
    /// not read as such are dropped. See [`Preferences::custom_shortcuts`].
    pub custom_shortcuts: Option<CustomShortcuts>,
    /// See [`Preferences::use_custom_shortcuts`].
    pub use_custom_shortcuts: Option<bool>,
    /// Turns "Pure Windows mode" on with the earlier values, or
    /// off; see [`Preferences::windows_mode_before`].
    pub windows_mode: Option<windows_mode::WindowsModeChange>,
    /// Replaces the shared display style.
    pub view_defaults: Option<ViewProperties>,
    /// Replaces the folders' own styles; read from the file only, as
    /// windows change one folder at a time with
    /// [`Settings::remember_view`](super::Settings::remember_view).
    pub folder_views: Option<Vec<FolderView>>,
    /// The Group by chosen in Downloads while folders share one style.
    pub downloads_group_by: Option<GroupBy>,
    /// Look for a newer release once a day when the app starts.
    pub update_checks: Option<bool>,
    /// Show the update notices while a release waits.
    pub show_update_button: Option<bool>,
    /// When the app last looked for a release by itself.
    pub update_checked_at: Option<u64>,
    /// The release whose update notice was dismissed; a value that is not
    /// a release version is ignored.
    pub update_notice_dismissed: Option<String>,
    /// How many times the app has started, for the GitHub star prompt.
    pub star_prompt_launches: Option<u32>,
    /// The GitHub star prompt was dismissed; `false` is ignored.
    pub star_prompt_dismissed: Option<bool>,
    /// The hint that the settings search moved was seen; `false` is
    /// ignored.
    pub settings_search_hint_seen: Option<bool>,
    /// See [`Preferences::first_start_choice_due`].
    pub first_start_choice_due: Option<bool>,
    /// See [`Preferences::stay_ready`].
    pub stay_ready: Option<bool>,
    /// See [`Preferences::ask_to_make_default`].
    pub ask_to_make_default: Option<bool>,
    /// See [`Preferences::default_prompt_snooze_until`].
    pub default_prompt_snooze_until: Option<u64>,
}

impl PreferencesUpdate {
    /// Settings' "Sidebar and column widths" reset (`resetLayout` in
    /// `v2.0.0:desktop/ui/app.js`): the sidebar `sidebar_width` pixels
    /// wide, every column at its default width, the details pane's
    /// preview back at the height its content needs and the pane at the
    /// width the window gives it.
    pub fn reset_layout(&mut self, sidebar_width: f64) {
        self.sidebar_width = Some(sidebar_width);
        // An empty list clears every saved column width.
        self.column_widths = Some(Vec::new());
        self.details_preview_height = Some(None);
        self.details_pane_width = Some(None);
    }

    /// Reads a preferences object from untrusted JSON (the file, or a
    /// request from another window). Values of the wrong JSON type and
    /// unknown choices are dropped here; numeric ranges are checked in
    /// [`Preferences::apply`].
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] if `value` is not an object.
    #[expect(
        clippy::too_many_lines,
        reason = "one line per stored preference, which reads best as one list"
    )]
    pub fn from_json(value: &Value) -> Result<Self, SettingsError> {
        let Some(values) = value.as_object() else {
            return Err(SettingsError::invalid(crate::i18n::gettext(
                "Preferences must be an object.",
            )));
        };
        let text = |key: &str| values.get(key).and_then(Value::as_str);
        let flag = |key: &str| values.get(key).and_then(Value::as_bool);
        Ok(Self {
            theme: text("theme").and_then(Theme::from_key),
            view: text("view").and_then(View::from_key),
            show_details_pane: flag("details"),
            show_hidden: flag("showHidden"),
            auto_index: flag("autoIndex"),
            text_size: values.get("textSize").and_then(read_text_size),
            sidebar_width: values.get("sidebarWidth").and_then(Value::as_f64),
            search_box_width: values.get("searchBoxWidth").and_then(Value::as_f64),
            details_preview_height: values.get("detailsPreviewHeight").and_then(|height| {
                if height.is_null() {
                    Some(None)
                } else {
                    height.as_f64().map(Some)
                }
            }),
            details_pane_width: values.get("detailsPaneWidth").and_then(|width| {
                if width.is_null() {
                    Some(None)
                } else {
                    width.as_f64().map(Some)
                }
            }),
            column_widths: values.get("columnWidths").and_then(read_column_widths),
            context_menu: text("contextMenu").and_then(ContextMenu::from_key),
            strip_position: text("menuStripPosition").and_then(StripPosition::from_key),
            column_header_style: text("columnHeaderStyle").and_then(ColumnHeaderStyle::from_key),
            icon_spacing: text("iconSpacing").and_then(IconSpacing::from_key),
            column_title_line: flag("columnTitleLine"),
            animate_menus: flag("animateMenus"),
            name_column_windows_width: flag("nameColumnWindowsWidth"),
            shift_f10_classic: flag("shiftF10Classic"),
            f6_like_windows: flag("f6LikeWindows"),
            network_interval: values.get("networkInterval").and_then(read_network_interval),
            show_drive_letters: flag("showDriveLetters"),
            window_size: values.get("windowSize").and_then(WindowSize::from_json),
            dialog_size: values.get("dialogSize").and_then(WindowSize::from_json),
            show_full_path: flag("showFullPath"),
            editable_location: flag("editableLocation"),
            external_folders_in_new_window: flag("externalFoldersInNewWindow"),
            browse_archives: flag("browseArchives"),
            zip_opening: text("zipOpening").and_then(ZipOpening::from_key),
            ask_archive_password: flag("askArchivePassword"),
            compress_to_opens_dialog: flag("compressToOpensDialog"),
            details_pane_options: values
                .get("detailsPaneOptions")
                .and_then(DetailsPaneOptions::from_json),
            view_options: values.get("viewOptions").and_then(ViewOptions::from_json),
            full_path_in_title: flag("fullPathInTitle"),
            confirm_trash: flag("confirmTrash"),
            confirm_delete: flag("confirmDelete"),
            confirm_empty_trash: flag("confirmEmptyTrash"),
            delete_removable_permanently: flag("deleteRemovablePermanently"),
            recycle_replaced_files: flag("recycleReplacedFiles"),
            copy_verify: text("copyVerify").and_then(CopyVerify::from_key),
            copy_speed_limit_mib: values
                .get("copySpeedLimitMib")
                .and_then(Value::as_u64)
                .and_then(|limit| u32::try_from(limit).ok()),
            restore_over_original: flag("restoreOverOriginal"),
            extension_word_starts: flag("extensionWordStarts"),
            show_all_search_matches: flag("showAllSearchMatches"),
            neutral_selection_colors: flag("neutralSelectionColors"),
            recent_files_in_navigation_pane: flag("recentFilesInNavigationPane"),
            connect_external_shares: flag("connectExternalShares"),
            modal_dialogs_on_gnome: flag("modalDialogsOnGnome"),
            allow_linux_name_characters: flag("allowLinuxNameCharacters"),
            shortcut_suffix: flag("shortcutSuffix"),
            advanced_bulk_rename: flag("advancedBulkRename"),
            confirm_close_tabs: flag("confirmCloseTabs"),
            ask_to_run_programs: flag("askToRunPrograms"),
            run_installed_launchers: flag("runInstalledLaunchers"),
            progress_details: flag("progressDetails"),
            enabled_service_actions: values.get("enabledServiceActions").and_then(read_keys),
            desktop_font: flag("desktopFont"),
            sharp_text: flag("sharpText"),
            system_window_decorations: flag("systemWindowDecorations"),
            hide_sidebar: flag("hideSidebar"),
            hide_expand_arrows: flag("hideExpandArrows"),
            more_navigation_pane_items: flag("moreNavigationPaneItems"),
            more_tab_menu_items: flag("moreTabMenuItems"),
            own_menu_commands: flag("ownMenuCommands"),
            more_navigation_pane_menu_items: flag("moreNavigationPaneMenuItems"),
            confirm_finished_actions: flag("confirmFinishedActions"),
            details_pane_options_menu: flag("detailsPaneOptionsMenu"),
            search_options_in_box: flag("searchOptionsInBox"),
            open_with_search_field: flag("openWithSearchField"),
            double_click_duplicates_tab: flag("doubleClickDuplicatesTab"),
            middle_click_duplicates_tab: flag("middleClickDuplicatesTab"),
            named_tab_sessions: flag("namedTabSessions"),
            mark_previous_versions: flag("markPreviousVersions"),
            show_places_button: flag("showPlacesButton"),
            show_settings_button: flag("showSettingsButton"),
            status_bar_notes: flag("statusBarNotes"),
            lock_emblems: flag("lockEmblems"),
            sort_folder_shortcuts_with_folders: flag("sortFolderShortcutsWithFolders"),
            empty_space_double_click: text("emptySpaceDoubleClick").and_then(EmptySpaceDoubleClick::from_key),
            show_git_status: flag("showGitStatus"),
            colour_tags: flag("colourTags"),
            folder_tree_and_terminal_in_view_menu: flag("folderTreeAndTerminalInViewMenu"),
            text_size_in_view_menu: flag("textSizeInViewMenu"),
            more_sort_and_column_items: flag("moreSortAndColumnItems"),
            linux_file_manager_commands: flag("linuxFileManagerCommands"),
            select_matching_in_more_menu: flag("selectMatchingInMoreMenu"),
            disk_usage_analyzer: flag("diskUsageAnalyzer"),
            address_history_button: flag("addressHistoryButton"),
            file_organizer: flag("fileOrganizer"),
            sidebar_icon_size: values
                .get("sidebarIconSize")
                .and_then(Value::as_u64)
                .and_then(|size| u32::try_from(size).ok()),
            hidden_sidebar_sections: values.get("hiddenSidebarSections").and_then(read_keys),
            hidden_sidebar_places: values.get("hiddenSidebarPlaces").and_then(read_keys),
            open_tabs_at_end: flag("openTabsAtEnd"),
            return_before_mount_on_unmount: flag("returnBeforeMountOnUnmount"),
            home_quick_access: flag("homeQuickAccess"),
            favorites: values.get("favorites").and_then(read_keys),
            home_folded: values.get("homeFolded").and_then(read_keys),
            gallery_folders: values.get("galleryFolders").and_then(read_keys),
            use_system_icons: flag("useSystemIcons"),
            keep_sidebar_icons: flag("keepSidebarIcons"),
            use_icon_files: flag("useIconFiles"),
            directory_file_icons: flag("directoryFileIcons"),
            icon_files: values.get("iconFiles").and_then(read_keys),
            symbol_font: text("symbolFont").map(str::to_owned),
            explorer_icons: text("explorerIcons").map(str::to_owned),
            file_icons: values.get("fileIcons").and_then(read_file_icons),
            restore_session: flag("restoreSession"),
            startup_folder: text("startupFolder").map(str::to_owned),
            begin_in_split_view: flag("beginInSplitView"),
            offer_split_view: flag("offerSplitView"),
            tab_switches_split_panes: flag("tabSwitchesSplitPanes"),
            folder_tree: values.get("folderTree").and_then(FolderTreeOptions::from_json),
            absolute_dates: flag("absoluteDates"),
            per_folder_views: flag("perFolderViews"),
            selection_marker: flag("selectionMarker"),
            item_checks_on_ctrl: flag("itemChecksOnCtrl"),
            expandable_folders: flag("expandableFolders"),
            compact_density: flag("compactView"),
            show_extensions: flag("showExtensions"),
            preview_pane: flag("previewPane"),
            open_folders_in_own_window: flag("openFoldersInOwnWindow"),
            single_click_open: flag("singleClickOpen"),
            underline_titles_always: flag("underlineTitlesAlways"),
            hide_infotips: flag("hideInfotips"),
            hide_status_bar: flag("hideStatusBar"),
            hide_type_overlay: flag("hideTypeOverlay"),
            hide_preview_handlers: flag("hidePreviewHandlers"),
            space_quick_preview: flag("spaceQuickPreview"),
            type_into_search_box: flag("typeIntoSearchBox"),
            show_search_filter_bar: flag("showSearchFilterBar"),
            search_contents: flag("searchContents"),
            search_system_directories: flag("searchSystemDirectories"),
            search_compressed_files: flag("searchCompressedFiles"),
            paste_pictures_as_files: flag("pastePicturesAsFiles"),
            copy_paths_as_text: flag("copyPathsAsText"),
            fixed_properties_size: flag("fixedPropertiesSize"),
            ask_for_star: flag("askForStar"),
            ctrl_plus_minus_text_size: flag("ctrlPlusMinusTextSize"),
            extra_keyboard_shortcuts: flag("extraKeyboardShortcuts"),
            command_palette: flag("commandPalette"),
            custom_shortcuts: values.get("customShortcuts").and_then(read_custom_shortcuts),
            use_custom_shortcuts: flag("useCustomShortcuts"),
            windows_mode: values.get(WINDOWS_MODE_KEY).and_then(read_windows_mode),
            view_defaults: values.get("viewDefaults").and_then(ViewProperties::from_json),
            folder_views: values.get("folderViews").and_then(read_folder_views),
            downloads_group_by: values
                .get("downloadsGroupBy")
                .and_then(Value::as_str)
                .and_then(GroupBy::from_key),
            update_checks: flag("updateChecks"),
            show_update_button: flag("showUpdateButton"),
            update_checked_at: values.get("updateCheckedAt").and_then(Value::as_u64),
            update_notice_dismissed: text("updateNoticeDismissed").map(str::to_owned),
            star_prompt_launches: values
                .get("starPromptLaunches")
                .and_then(Value::as_u64)
                .map(|launches| u32::try_from(launches).unwrap_or(u32::MAX)),
            star_prompt_dismissed: flag("starPromptDismissed"),
            settings_search_hint_seen: flag("settingsSearchHintSeen"),
            first_start_choice_due: flag("firstStartChoiceDue"),
            stay_ready: flag("stayReady"),
            ask_to_make_default: flag("askToMakeDefault"),
            default_prompt_snooze_until: values.get("defaultPromptSnoozeUntil").and_then(Value::as_u64),
        })
    }
}

/// A list of strings, or `None` when `value` is not one.
fn read_keys(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|key| key.as_str().map(str::to_owned))
        .collect()
}

/// The favorites of `favorites` that name a location the app can open,
/// in their canonical form, each once, at most [`MAX_FAVORITES`]: a local
/// path, a share, a remote folder (without its user name) or a connected
/// device, never one with a password, of another scheme, a relative path
/// or a virtual place. The file may have been edited by
/// hand, and Home hands each favorite to GIO.
fn canonical_favorites(favorites: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for location in favorites.iter().filter_map(|uri| favorite_key(uri)) {
        if kept.contains(&location) {
            continue;
        }
        kept.push(location);
        if kept.len() == MAX_FAVORITES {
            break;
        }
    }
    kept
}

/// The most folders Gallery's collection keeps beside Pictures.
const MAX_GALLERY_FOLDERS: usize = 64;

/// The folders of `folders` Gallery may list: local folders (`file://`)
/// in their canonical form, each once, at most [`MAX_GALLERY_FOLDERS`].
/// The file may have been edited by hand, and Gallery walks each one.
fn canonical_gallery_folders(folders: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for location in folders.iter().filter_map(|uri| gallery_folder_key(uri)) {
        if !kept.contains(&location) {
            kept.push(location);
        }
        if kept.len() == MAX_GALLERY_FOLDERS {
            break;
        }
    }
    kept
}

/// The kinds of file icons are read from, by extension.
const ICON_FILE_EXTENSIONS: [&str; 3] = ["dll", "mun", "exe"];

/// The icon files of `files` that may be read: absolute paths of at most
/// 4096 bytes without control characters, ending in `.dll`, `.mun` or
/// `.exe` in any letter case, each once, at most
/// [`crate::windows_icons::MAX_FILES`]. The file may have been
/// edited by hand, and the app opens each one.
fn canonical_icon_files(files: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for path in files {
        let extension = std::path::Path::new(path)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .map(str::to_ascii_lowercase);
        let usable = path.starts_with('/')
            && path.len() <= MAX_PLACE_LOCATION
            && !path.contains(char::is_control)
            && extension.is_some_and(|extension| ICON_FILE_EXTENSIONS.contains(&extension.as_str()));
        if usable && !kept.contains(path) {
            kept.push(path.clone());
        }
        if kept.len() == crate::windows_icons::MAX_FILES {
            break;
        }
    }
    kept
}

/// Whether `path` can be a chosen folder: absolute, of a sane length and
/// without control characters.
fn is_folder_path(path: &str) -> bool {
    path.starts_with('/') && path.len() <= MAX_PLACE_LOCATION && !path.contains(char::is_control)
}

/// Whether `path` may name the symbol font: an absolute path of at most
/// 4096 bytes without control characters, ending in `.ttf` or `.otf` in
/// any letter case. The file may have been edited by hand, and the app
/// reads the font it names.
fn is_symbol_font_path(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase);
    path.starts_with('/')
        && path.len() <= MAX_PLACE_LOCATION
        && !path.contains(char::is_control)
        && matches!(extension.as_deref(), Some("ttf" | "otf"))
}

/// The form Gallery's collection keeps the folder `uri` in: a local
/// folder's canonical `file://` address; `None` for anything else.
pub fn gallery_folder_key(uri: &str) -> Option<String> {
    favorite_key(uri).filter(|location| location.starts_with("file:///"))
}

/// The form Favorites keeps `uri` in, and compares it by: an address with
/// its scheme (never a path read against the current folder), normalised,
/// a remote one without its user name, as settings.json holds none
/// (SAFE-010). `None` for what cannot be a favorite: empty, too long,
/// with control characters or a password, of a scheme the app does not
/// open, or a virtual place. The address GIO gives a file (with `(`, `!`
/// or a user name) has the same key as the favorite it adds (HOME-014).
pub fn favorite_key(uri: &str) -> Option<String> {
    if uri.is_empty() || uri.len() > MAX_PLACE_LOCATION || uri.contains(char::is_control) {
        return None;
    }
    crate::location::scheme(uri)?;
    let location = crate::location::normalise(uri)
        .map(|uri| crate::location::without_user(&uri))
        .ok()?;
    (!crate::location::is_virtual_location(&location)).then_some(location)
}

/// A text size given as a true integer. Python checks `type(size) is int`,
/// so 150.0 and "150" are ignored.
fn read_text_size(value: &Value) -> Option<u32> {
    let size = value.as_u64()?;
    u32::try_from(size).ok()
}

/// One of the offered network intervals. Python compares with
/// `in (30, 60, 300)`, so 60.0 matches as well.
#[expect(
    clippy::float_cmp,
    reason = "Python's `in` compares with ==, so only exact values match"
)]
fn read_network_interval(value: &Value) -> Option<u32> {
    let seconds = value.as_f64()?;
    NETWORK_INTERVALS
        .into_iter()
        .find(|&choice| f64::from(choice) == seconds)
}

/// The numeric widths of the known columns in a `columnWidths` object;
/// `None` if it is not an object. Out-of-range widths are dropped when
/// applied.
pub(super) fn read_column_widths(value: &Value) -> Option<Vec<ColumnWidth>> {
    let columns = value.as_object()?;
    let numeric_width = |column: Column| {
        let pixels = columns.get(column.as_str())?.as_f64()?;
        Some(ColumnWidth { column, pixels })
    };
    Some(Column::ALL.into_iter().filter_map(numeric_width).collect())
}

/// Rounds `value` half-to-even (Python's `round()`) if it lies in `range`.
/// The range is checked before rounding, so 139.6 is rejected for 140..=560.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value lies within a u32 range, so the cast is exact after rounding"
)]
fn bounded_width(value: f64, range: RangeInclusive<u32>) -> Option<u32> {
    let low = f64::from(*range.start());
    let high = f64::from(*range.end());
    let in_range = value >= low && value <= high;
    in_range.then(|| value.round_ties_even() as u32)
}

/// Whether `value` is true, for preferences saved only when turned off.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
fn is_true(value: &bool) -> bool {
    *value
}

/// Whether `value` is zero, for counts saved only once they start.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Whether `value` is zero, for times saved only once they are set.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

/// Stores `value` in `slot` if there is one.
fn replace_if_some<T>(slot: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *slot = value;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Gallery's added folders keep only local folders, in canonical
    /// form, each once: a share, another scheme, a virtual place or a
    /// relative path is left out (HOME-025).
    ///
    /// parity: HOME-025
    #[test]
    fn gallery_folders_keep_only_local_folders_once() {
        let update = PreferencesUpdate::from_json(&json!({
            "galleryFolders": [
                "file:///home/demo/Camera%20imports",
                "file:///home/demo/Camera imports",
                "smb://nas/photos",
                "ox:gallery",
                "Pictures/Trips",
                "https://example.com/photos",
            ],
        }))
        .expect("an update");
        let mut preferences = Preferences::default();
        preferences.apply(&update);
        assert_eq!(
            preferences.gallery_folders,
            ["file:///home/demo/Camera%20imports"]
        );
        assert_eq!(gallery_folder_key("smb://nas/photos"), None);
    }

    /// The Windows symbol font is unset by default and not stored until
    /// chosen; only an absolute `.ttf` or `.otf` path is taken, and an
    /// empty one forgets it (LOOK-031).
    ///
    /// parity: LOOK-031
    #[test]
    fn the_symbol_font_is_unset_by_default_and_takes_only_font_paths() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.symbol_font, None);
        let stored = serde_json::to_value(&preferences).expect("serializable");
        assert!(stored.get("symbolFont").is_none(), "not stored until chosen");
        let choose = |path: &str| PreferencesUpdate {
            symbol_font: Some(path.to_owned()),
            ..PreferencesUpdate::default()
        };
        preferences.apply(&choose("/mnt/windows/Windows/Fonts/SegoeIcons.ttf"));
        assert_eq!(
            preferences.symbol_font.as_deref(),
            Some("/mnt/windows/Windows/Fonts/SegoeIcons.ttf")
        );
        let stored = serde_json::to_value(&preferences).expect("serializable");
        let read = PreferencesUpdate::from_json(&stored).expect("an update");
        assert_eq!(
            read.symbol_font.as_deref(),
            Some("/mnt/windows/Windows/Fonts/SegoeIcons.ttf")
        );
        for refused in [
            "fonts/segmdl2.ttf",
            "/srv/fonts/notes.txt",
            "/srv/fonts/new\nline.ttf",
        ] {
            preferences.apply(&choose(refused));
            assert_eq!(
                preferences.symbol_font.as_deref(),
                Some("/mnt/windows/Windows/Fonts/SegoeIcons.ttf"),
                "{refused}"
            );
        }
        preferences.apply(&choose("/srv/fonts/SEGMDL2.TTF"));
        assert_eq!(preferences.symbol_font.as_deref(), Some("/srv/fonts/SEGMDL2.TTF"));
        preferences.apply(&choose(""));
        assert_eq!(preferences.symbol_font, None, "empty forgets it");
    }

    /// The Windows Explorer icons folder is unset by default and not stored
    /// until chosen; only an absolute path is taken, and an empty one
    /// forgets it (LOOK-034).
    ///
    /// parity: LOOK-034
    #[test]
    fn the_explorer_icons_folder_is_unset_by_default_and_takes_only_absolute_paths() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.explorer_icons, None);
        let stored = serde_json::to_value(&preferences).expect("serializable");
        assert!(stored.get("explorerIcons").is_none(), "not stored until chosen");
        let choose = |path: &str| PreferencesUpdate {
            explorer_icons: Some(path.to_owned()),
            ..PreferencesUpdate::default()
        };
        preferences.apply(&choose("/mnt/windows/Assets/images"));
        let stored = serde_json::to_value(&preferences).expect("serializable");
        let read = PreferencesUpdate::from_json(&stored).expect("an update");
        assert_eq!(read.explorer_icons.as_deref(), Some("/mnt/windows/Assets/images"));
        for refused in ["Assets/images", "/srv/new\nline"] {
            preferences.apply(&choose(refused));
            assert_eq!(
                preferences.explorer_icons.as_deref(),
                Some("/mnt/windows/Assets/images"),
                "{refused}"
            );
        }
        preferences.apply(&choose(""));
        assert_eq!(preferences.explorer_icons, None, "empty forgets it");
    }

    /// Only absolute paths of `.dll`, `.mun` and `.exe` files are kept,
    /// each once and at most 16, from a hand-edited file.
    ///
    /// parity: LOOK-030
    #[test]
    fn icon_files_keep_only_absolute_icon_file_paths() {
        let update = PreferencesUpdate::from_json(&json!({
            "useIconFiles": "yes",
            "iconFiles": [
                "/mnt/windows/Windows/SystemResources/imageres.dll.mun",
                "/mnt/windows/Windows/SystemResources/imageres.dll.mun",
                "/mnt/windows/Windows/SystemResources/SHELL32.DLL.MUN",
                "/srv/icons/explorer.exe",
                "icons/imageres.dll",
                "/srv/icons/notes.txt",
                "/srv/icons/line\\nbreak.dll",
                "/srv/icons/new\nline.dll",
            ],
        }))
        .expect("an update");
        assert_eq!(update.use_icon_files, None, "not a boolean");
        let mut preferences = Preferences::default();
        preferences.apply(&update);
        assert_eq!(
            preferences.icon_files,
            [
                "/mnt/windows/Windows/SystemResources/imageres.dll.mun",
                "/mnt/windows/Windows/SystemResources/SHELL32.DLL.MUN",
                "/srv/icons/explorer.exe",
                "/srv/icons/line\\nbreak.dll",
            ]
        );
        let many: Vec<String> = (0..40).map(|index| format!("/srv/icons/{index}.dll")).collect();
        preferences.apply(&PreferencesUpdate {
            icon_files: Some(many),
            ..PreferencesUpdate::default()
        });
        assert_eq!(preferences.icon_files.len(), 16);
    }

    /// Favorites from a damaged or hand-edited file keep only locations
    /// the app can open, in their canonical form, each once: a name with
    /// credentials, another URI scheme, a virtual place or a relative path
    /// is left out, and a remote one loses its user name, so nothing
    /// else is handed to GIO by Home (HOME-014).
    #[test]
    fn favorites_keep_only_canonical_locations() {
        let update = PreferencesUpdate::from_json(&json!({
            "favorites": [
                "file:///home/ana/Notes%201.txt",
                "file:///home/ana/./Notes 1.txt",
                "smb://NAS/Team/plan.odt",
                "smb://ana:secret@nas/Team/plan.odt",
                "sftp://ana@host/plan.txt",
                "http://example.com/x",
                "javascript:alert(1)",
                "trash:///old.txt",
                "relative/path.txt",
                ""
            ]
        }))
        .expect("an object");
        let mut preferences = Preferences::default();
        preferences.apply(&update);
        assert_eq!(
            preferences.favorites,
            [
                "file:///home/ana/Notes%201.txt",
                "smb://nas/Team/plan.odt",
                "sftp://host/plan.txt"
            ]
        );
    }

    /// Downloads is grouped by date modified until the user chooses
    /// another Group by there, kept apart from the shared style, or in its
    /// own style when each folder keeps one; other folders are unchanged.
    ///
    /// parity: VIEW-022
    #[test]
    fn downloads_is_grouped_by_date_until_chosen_otherwise() {
        const DOWNLOADS: &str = "file:///home/ana/Downloads";
        const DOCUMENTS: &str = "file:///home/ana/Documents";
        let mut preferences = Preferences::default();
        let downloads = Some(DOWNLOADS);
        assert_eq!(
            preferences.view_in(DOWNLOADS, downloads).grouping(),
            GroupBy::Modified
        );
        assert_eq!(
            preferences.view_in(DOCUMENTS, downloads).grouping(),
            GroupBy::None
        );
        assert_eq!(
            preferences.view_in(DOWNLOADS, None).grouping(),
            GroupBy::None,
            "no Downloads"
        );
        assert!(serde_json::to_value(&preferences)
            .expect("preferences")
            .get("downloadsGroupBy")
            .is_none());

        preferences.apply(&PreferencesUpdate {
            downloads_group_by: Some(GroupBy::None),
            ..PreferencesUpdate::default()
        });
        assert_eq!(
            preferences.view_in(DOWNLOADS, downloads).grouping(),
            GroupBy::None
        );
        let saved = serde_json::to_value(&preferences).expect("preferences");
        assert_eq!(saved["downloadsGroupBy"], json!("none"));
        let read = PreferencesUpdate::from_json(&saved).expect("read");
        assert_eq!(read.downloads_group_by, Some(GroupBy::None));

        let mut own = ViewProperties::default();
        own.set_grouping(GroupBy::Type);
        let mut per_folder = Preferences {
            per_folder_views: true,
            ..Preferences::default()
        };
        assert_eq!(
            per_folder.view_in(DOWNLOADS, downloads).grouping(),
            GroupBy::Modified
        );
        per_folder.folder_views.push(FolderView {
            uri: DOWNLOADS.to_owned(),
            properties: own,
            subfolders: None,
            template: None,
        });
        assert_eq!(per_folder.view_in(DOWNLOADS, downloads).grouping(), GroupBy::Type);
    }

    /// The layout of `Settings.data['preferences']` in `v2.0.0:desktop/core.py`,
    /// with Windows 11's compact menu where the Python app stored "win10"
    /// and its closed details pane where the Python app had it open.
    /// parity: SET-016
    #[test]
    fn default_preferences_are_stored_like_the_python_app() {
        let stored = serde_json::to_value(Preferences::default()).unwrap();
        let python = json!({
            "theme": "system", "view": "details", "details": false, "showHidden": false,
            "autoIndex": true, "contextMenu": "win11", "networkInterval": 60, "textSize": 100
        });
        assert_eq!(stored, python);
    }

    /// The same validation handles both changed preferences and older
    /// settings files that already contain an account in the startup path.
    ///
    /// parity: SAFE-010, TAB-055
    #[test]
    fn the_startup_folder_does_not_keep_a_remote_account() {
        for address in ["sftp://demo@server/docs", "davs://demo@server/docs"] {
            let update =
                PreferencesUpdate::from_json(&json!({"startupFolder": address})).expect("a valid preference");
            let mut preferences = Preferences::default();
            preferences.apply(&update);
            let stored = serde_json::to_value(&preferences).expect("serializable preferences");
            assert_eq!(stored["startupFolder"], location::without_user(address));
        }
    }

    /// parity: SET-016, VIEW-045
    #[test]
    fn text_size_accepts_only_the_offered_sizes() {
        let mut preferences = Preferences::default();
        for size in TEXT_SIZES {
            preferences.apply(&PreferencesUpdate {
                text_size: Some(size),
                ..PreferencesUpdate::default()
            });
            assert_eq!(preferences.text_size, size);
        }
        let kept = preferences.text_size;
        for size in [0, 101, 201, 10_000] {
            preferences.apply(&PreferencesUpdate {
                text_size: Some(size),
                ..PreferencesUpdate::default()
            });
            assert_eq!(preferences.text_size, kept, "{size} is not offered");
        }
    }

    /// parity: SIDE-023, VIEW-028
    #[test]
    fn widths_are_bounded_before_rounding_half_to_even() {
        assert_eq!(bounded_width(280.4, SIDEBAR_WIDTHS), Some(280));
        assert_eq!(bounded_width(140.5, SIDEBAR_WIDTHS), Some(140));
        assert_eq!(bounded_width(141.5, SIDEBAR_WIDTHS), Some(142));
        assert_eq!(bounded_width(139.6, SIDEBAR_WIDTHS), None);
        assert_eq!(bounded_width(f64::NAN, SIDEBAR_WIDTHS), None);
        assert_eq!(bounded_width(f64::INFINITY, SIDEBAR_WIDTHS), None);
    }

    /// parity: TAB-054, INT-032
    #[test]
    fn the_window_size_is_kept_only_within_the_window_limits() {
        let read = |value| PreferencesUpdate::from_json(&json!({ "windowSize": value })).unwrap();
        let saved = read(json!({"width": 1000, "height": 700, "maximized": true}));
        let mut preferences = Preferences::default();
        preferences.apply(&saved);
        let stored = serde_json::to_value(&preferences).unwrap();

        assert_eq!(
            preferences.window_size,
            Some(WindowSize {
                width: 1000,
                height: 700,
                maximized: true
            })
        );
        assert_eq!(
            stored["windowSize"],
            json!({"width": 1000, "height": 700, "maximized": true})
        );
        assert_eq!(
            read(json!({"width": 300, "height": 700})).window_size,
            None,
            "below the minimum"
        );
        assert_eq!(read(json!({"width": 1000.5, "height": 700})).window_size, None);
        assert_eq!(read(json!("big")).window_size, None);

        // An Open or Save dialog's size is kept apart, the same way, and
        // never maximized (INT-032).
        let dialog = PreferencesUpdate::from_json(&json!({
            "dialogSize": {"width": 1100, "height": 720, "maximized": true}
        }))
        .unwrap();
        preferences.apply(&dialog);
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(
            stored["dialogSize"],
            json!({"width": 1100, "height": 720, "maximized": false})
        );
        assert_eq!(
            preferences.window_size.map(|size| size.width),
            Some(1000),
            "the windows' own"
        );
        let small =
            PreferencesUpdate::from_json(&json!({"dialogSize": {"width": 300, "height": 200}})).unwrap();
        assert_eq!(small.dialog_size, None, "below the minimum");
    }

    /// parity: VIEW-028
    #[test]
    fn column_widths_keep_only_known_in_range_columns() {
        let widths = ColumnWidths::from_values(&[
            ColumnWidth {
                column: Column::Name,
                pixels: 150.0,
            },
            ColumnWidth {
                column: Column::Size,
                pixels: 99_999.0,
            },
        ]);
        assert_eq!(widths.get(Column::Name), Some(150));
        assert_eq!(widths.get(Column::Size), None);
        let json = serde_json::to_value(&widths).unwrap();
        assert_eq!(json, json!({"name": 150}));
    }

    /// parity: SET-016
    #[test]
    fn network_intervals_outside_the_whitelist_are_ignored() {
        let mut preferences = Preferences::default();
        preferences.apply(&PreferencesUpdate {
            network_interval: Some(1),
            ..PreferencesUpdate::default()
        });
        assert_eq!(preferences.network_interval, 60);
        preferences.apply(&PreferencesUpdate {
            network_interval: Some(300),
            ..PreferencesUpdate::default()
        });
        assert_eq!(preferences.network_interval, 300);
    }

    /// parity: SET-016
    #[test]
    fn choices_outside_the_whitelist_are_ignored() {
        let values = json!({
            "theme": "dark", "view": "bogus", "contextMenu": "win11", "networkInterval": 1
        });
        let mut preferences = Preferences::default();
        preferences.apply(&PreferencesUpdate::from_json(&values).unwrap());
        assert_eq!(preferences.theme, Theme::Dark);
        assert_eq!(preferences.view, View::Details);
        assert_eq!(preferences.context_menu, ContextMenu::Win11);
        assert_eq!(preferences.network_interval, 60);
    }

    #[test]
    fn address_bar_and_external_folder_options_are_stored_only_when_on() {
        let values =
            json!({"showFullPath": true, "editableLocation": "yes", "externalFoldersInNewWindow": true});
        let mut preferences = Preferences::default();

        preferences.apply(&PreferencesUpdate::from_json(&values).unwrap());

        assert!(preferences.show_full_path && preferences.external_folders_in_new_window);
        assert!(!preferences.editable_location, "only a JSON boolean counts");
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["showFullPath"], json!(true));
        assert!(stored.get("editableLocation").is_none());
    }

    /// parity: SET-010
    #[test]
    fn the_confirmations_ask_as_windows_does_by_default_and_are_stored_only_when_changed() {
        let mut preferences = Preferences::default();
        assert!(!preferences.confirm_trash, "Windows 11 recycles without asking");
        assert!(preferences.confirm_delete && preferences.confirm_empty_trash);
        assert!(!preferences.confirm_close_tabs);
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("confirmTrash")
            .is_none());
        let values = json!({"confirmTrash": true, "confirmCloseTabs": true, "confirmDelete": 0});

        preferences.apply(&PreferencesUpdate::from_json(&values).unwrap());

        assert!(preferences.confirm_trash && preferences.confirm_close_tabs);
        assert!(preferences.confirm_delete, "only a JSON boolean counts");
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["confirmTrash"], json!(true));
        assert_eq!(stored["confirmCloseTabs"], json!(true));
        assert!(stored.get("confirmDelete").is_none() && stored.get("fullPathInTitle").is_none());
    }

    /// Delete on a removable drive uses the drive's own Trash by default
    /// (OPS-018); deleting there permanently, as Windows does, is a choice
    /// stored only when made.
    ///
    /// parity: OPS-018
    #[test]
    fn deleting_on_removable_drives_permanently_is_opt_in() {
        let mut preferences = Preferences::default();
        assert!(
            !preferences.delete_removable_permanently,
            "the drive's Trash by default"
        );
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("deleteRemovablePermanently")
            .is_none());

        preferences
            .apply(&PreferencesUpdate::from_json(&json!({"deleteRemovablePermanently": true})).unwrap());

        assert!(preferences.delete_removable_permanently);
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["deleteRemovablePermanently"], json!(true));
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).unwrap());
        assert!(read.delete_removable_permanently, "read back");
    }

    #[test]
    fn shortcut_suffix_is_on_by_default_and_stored_only_when_off() {
        let mut preferences = Preferences::default();
        assert!(preferences.shortcut_suffix);
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("shortcutSuffix")
            .is_none());

        preferences.apply(&PreferencesUpdate::from_json(&json!({"shortcutSuffix": false})).unwrap());

        assert!(!preferences.shortcut_suffix);
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["shortcutSuffix"], json!(false));
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).unwrap());
        assert!(!read.shortcut_suffix, "read back");
    }

    #[test]
    fn sort_folder_shortcuts_with_folders_is_off_by_default_and_stored_only_when_on() {
        let mut preferences = Preferences::default();
        assert!(!preferences.sort_folder_shortcuts_with_folders);
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("sortFolderShortcutsWithFolders")
            .is_none());

        preferences
            .apply(&PreferencesUpdate::from_json(&json!({"sortFolderShortcutsWithFolders": true})).unwrap());

        assert!(preferences.sort_folder_shortcuts_with_folders);
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["sortFolderShortcutsWithFolders"], json!(true));
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).unwrap());
        assert!(read.sort_folder_shortcuts_with_folders, "read back");
    }

    /// A double-click on empty space does nothing by default, as in
    /// Windows, which is not stored; each other choice is stored under its
    /// key and read back, and an unknown value is ignored.
    #[test]
    fn empty_space_double_click_is_nothing_by_default_and_stored_only_when_changed() {
        let mut preferences = Preferences::default();
        assert_eq!(
            preferences.empty_space_double_click,
            EmptySpaceDoubleClick::Nothing
        );
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("emptySpaceDoubleClick")
            .is_none());
        for (key, choice) in [
            ("go-up", EmptySpaceDoubleClick::GoUp),
            ("select-all", EmptySpaceDoubleClick::SelectAll),
        ] {
            preferences.apply(&PreferencesUpdate::from_json(&json!({"emptySpaceDoubleClick": key})).unwrap());
            assert_eq!(preferences.empty_space_double_click, choice);
            let stored = serde_json::to_value(&preferences).unwrap();
            assert_eq!(stored["emptySpaceDoubleClick"], json!(key));
            let mut read = Preferences::default();
            read.apply(&PreferencesUpdate::from_json(&stored).unwrap());
            assert_eq!(read.empty_space_double_click, choice, "read back");
        }
        preferences.apply(&PreferencesUpdate::from_json(&json!({"emptySpaceDoubleClick": "Up"})).unwrap());
        assert_eq!(
            preferences.empty_space_double_click,
            EmptySpaceDoubleClick::SelectAll,
            "an unknown value changes nothing"
        );
        preferences
            .apply(&PreferencesUpdate::from_json(&json!({"emptySpaceDoubleClick": "nothing"})).unwrap());
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("emptySpaceDoubleClick")
            .is_none());
    }

    /// The progress window's "More details" stays as it was last left,
    /// across sessions, as in Windows; stored only when open.
    ///
    /// parity: OPS-021
    #[test]
    fn the_progress_windows_details_are_remembered_and_stored_only_when_open() {
        let mut preferences = Preferences::default();
        assert!(!preferences.progress_details);

        preferences.apply(&PreferencesUpdate::from_json(&json!({"progressDetails": "yes"})).unwrap());
        assert!(!preferences.progress_details, "only a JSON boolean counts");
        assert!(serde_json::to_value(&preferences)
            .unwrap()
            .get("progressDetails")
            .is_none());

        preferences.apply(&PreferencesUpdate::from_json(&json!({"progressDetails": true})).unwrap());
        assert!(preferences.progress_details);
        let stored = serde_json::to_value(&preferences).unwrap();
        assert_eq!(stored["progressDetails"], json!(true));
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).unwrap());
        assert!(read.progress_details, "read back from the stored settings");
    }

    /// parity: SET-016
    #[test]
    fn choices_are_case_sensitive_and_must_be_strings() {
        let values = json!({"theme": "Dark", "view": ["grid"], "contextMenu": 11});
        let update = PreferencesUpdate::from_json(&values).unwrap();
        assert_eq!(
            (update.theme, update.view, update.context_menu),
            (None, None, None)
        );
    }

    /// Compact view is off by default and not stored then; once on it is
    /// saved as `compactView` and read back, and turning it off again
    /// takes the key away.
    ///
    /// parity: VIEW-067
    #[test]
    fn compact_view_is_off_by_default_and_stored_only_when_on() {
        let mut preferences = Preferences::default();
        assert!(!preferences.compact_density);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("compactView").is_none(), "not stored while off");

        let on = PreferencesUpdate::from_json(&json!({ "compactView": true })).expect("a valid preference");
        preferences.apply(&on);
        assert!(preferences.compact_density);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["compactView"], json!(true));
        let read = PreferencesUpdate::from_json(&stored).expect("read back");
        assert_eq!(read.compact_density, Some(true));

        preferences.apply(&PreferencesUpdate {
            compact_density: Some(false),
            ..PreferencesUpdate::default()
        });
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("compactView").is_none(), "off again, not stored");
    }

    /// The search filter bar is off by default, so a search shows Windows
    /// 11's Search options and Close search in the command bar; turned on
    /// it is saved as `showSearchFilterBar`, and turned off it leaves the
    /// file again.
    ///
    /// parity: SRCH-046
    #[test]
    fn the_search_filter_bar_is_off_by_default_and_stored_only_when_on() {
        let mut preferences = Preferences::default();
        assert!(!preferences.show_search_filter_bar);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(
            stored.get("showSearchFilterBar").is_none(),
            "not stored while off"
        );

        let on = PreferencesUpdate::from_json(&json!({ "showSearchFilterBar": true }))
            .expect("a valid preference");
        preferences.apply(&on);
        assert!(preferences.show_search_filter_bar);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["showSearchFilterBar"], json!(true));

        preferences.apply(&PreferencesUpdate {
            show_search_filter_bar: Some(false),
            ..PreferencesUpdate::default()
        });
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(
            stored.get("showSearchFilterBar").is_none(),
            "off again, not stored"
        );
    }

    /// File name extensions are hidden by default for known types, as in
    /// Windows, and not stored then; once shown they are saved as
    /// `showExtensions` and read back, and hiding them again takes the key
    /// away.
    ///
    /// parity: VIEW-069
    #[test]
    fn file_name_extensions_are_hidden_by_default_and_stored_only_when_shown() {
        let mut preferences = Preferences::default();
        assert!(!preferences.show_extensions, "hidden by default, as in Windows");
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("showExtensions").is_none(), "not stored while hidden");

        let shown =
            PreferencesUpdate::from_json(&json!({ "showExtensions": true })).expect("a valid preference");
        preferences.apply(&shown);
        assert!(preferences.show_extensions);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["showExtensions"], json!(true));
        let read = PreferencesUpdate::from_json(&stored).expect("read back");
        assert_eq!(read.show_extensions, Some(true));

        preferences.apply(&PreferencesUpdate {
            show_extensions: Some(false),
            ..PreferencesUpdate::default()
        });
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("showExtensions").is_none(), "hidden again, not stored");
    }

    /// Folder Options' own choices start as Windows' defaults and are not
    /// stored then; each one changed is saved under its key and read
    /// back, and set back to the default it leaves the file again.
    ///
    /// parity: VIEW-020
    #[test]
    fn folder_options_choices_are_stored_only_when_changed() {
        let keys = [
            "openFoldersInOwnWindow",
            "singleClickOpen",
            "underlineTitlesAlways",
            "hideInfotips",
            "hideStatusBar",
            "hideTypeOverlay",
            "hidePreviewHandlers",
            "typeIntoSearchBox",
            "searchContents",
        ];
        let mut preferences = Preferences::default();
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert!(stored.get(key).is_none(), "{key} is not stored by default");
        }
        let all = |on: bool| {
            let values = keys.iter().map(|key| ((*key).to_owned(), json!(on))).collect();
            PreferencesUpdate::from_json(&Value::Object(values)).expect("valid preferences")
        };
        preferences.apply(&all(true));
        assert!(preferences.open_folders_in_own_window && preferences.hide_infotips);
        assert!(preferences.single_click_open && preferences.underline_titles_always);
        assert!(preferences.hide_status_bar && preferences.hide_preview_handlers);
        assert!(preferences.hide_type_overlay);
        assert!(preferences.type_into_search_box && preferences.search_contents);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert_eq!(stored[key], json!(true), "{key} is stored once on");
        }
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
        assert_eq!(read, preferences, "read back as saved");
        preferences.apply(&all(false));
        assert_eq!(preferences, Preferences::default());
    }

    /// The item check boxes wait for Ctrl by default and the choice is not
    /// stored then; showing them on hover is saved as `itemChecksOnCtrl`
    /// off and read back.
    #[test]
    fn item_checks_wait_for_ctrl_by_default_and_are_stored_only_when_not() {
        let mut preferences = Preferences::default();
        assert!(preferences.item_checks_on_ctrl);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("itemChecksOnCtrl").is_none(), "not stored while on");

        let off =
            PreferencesUpdate::from_json(&json!({ "itemChecksOnCtrl": false })).expect("a valid preference");
        preferences.apply(&off);
        assert!(!preferences.item_checks_on_ctrl);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["itemChecksOnCtrl"], json!(false));
        let read = PreferencesUpdate::from_json(&stored).expect("read back");
        assert_eq!(read.item_checks_on_ctrl, Some(false));
    }

    #[test]
    fn system_window_decorations_are_opt_in_and_round_trip() {
        let mut preferences = Preferences::default();
        assert!(!preferences.system_window_decorations);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("systemWindowDecorations").is_none());
        for on in [true, false] {
            let update = PreferencesUpdate::from_json(&json!({ "systemWindowDecorations": on }))
                .expect("a boolean preference");
            preferences.apply(&update);
            let stored = serde_json::to_value(&preferences).expect("serializable preferences");
            let mut read = Preferences::default();
            read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
            assert_eq!(read.system_window_decorations, on);
        }
        for invalid in [json!(null), json!(1), json!("true"), json!([]), json!({})] {
            let update = PreferencesUpdate::from_json(&json!({ "systemWindowDecorations": invalid }))
                .expect("invalid flags are ignored");
            assert_eq!(update.system_window_decorations, None);
        }
    }

    /// System icons are off by default, stored only when on, and read back.
    #[test]
    fn system_icons_are_opt_in_and_round_trip() {
        let mut preferences = Preferences::default();
        assert!(!preferences.use_system_icons);
        assert!(
            !preferences.keep_sidebar_icons,
            "the sidebar keeps system icons by default"
        );
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("useSystemIcons").is_none());
        assert!(stored.get("keepSidebarIcons").is_none());
        for on in [true, false] {
            let update =
                PreferencesUpdate::from_json(&json!({ "useSystemIcons": on })).expect("a boolean preference");
            assert_eq!(update.use_system_icons, Some(on));
            preferences.apply(&update);
            let stored = serde_json::to_value(&preferences).expect("serializable preferences");
            let mut read = Preferences::default();
            read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
            assert_eq!(read.use_system_icons, on);
        }
        for on in [true, false] {
            let update = PreferencesUpdate::from_json(&json!({ "keepSidebarIcons": on }))
                .expect("a boolean preference");
            assert_eq!(update.keep_sidebar_icons, Some(on));
            preferences.apply(&update);
            let stored = serde_json::to_value(&preferences).expect("serializable preferences");
            let mut read = Preferences::default();
            read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
            assert_eq!(read.keep_sidebar_icons, on);
        }
        for key in ["useSystemIcons", "keepSidebarIcons"] {
            for invalid in [json!(null), json!(1), json!("true"), json!([]), json!({})] {
                let update = PreferencesUpdate::from_json(&json!({ key: invalid }))
                    .expect("invalid flags are ignored");
                assert_eq!(update.use_system_icons, None);
                assert_eq!(update.keep_sidebar_icons, None);
            }
        }
    }

    /// The expand arrows are shown by default and the choice is not
    /// stored then; hiding them is saved as `hideExpandArrows` and read
    /// back.
    ///
    /// parity: SIDE-032
    #[test]
    fn expand_arrows_are_shown_by_default_and_hiding_them_is_stored() {
        let mut preferences = Preferences::default();
        assert!(!preferences.hide_expand_arrows);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("hideExpandArrows").is_none(), "not stored while shown");

        let hide =
            PreferencesUpdate::from_json(&json!({ "hideExpandArrows": true })).expect("a valid preference");
        preferences.apply(&hide);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["hideExpandArrows"], json!(true));
        let read = PreferencesUpdate::from_json(&stored).expect("read back");
        assert_eq!(read.hide_expand_arrows, Some(true));
    }

    /// "Select items matching…" in the command bar's "…" menu, the
    /// owner's addition, starts on and is not stored then; turned off, as
    /// Pure Windows mode does, it is saved and read back.
    ///
    /// parity: CMD-007
    #[test]
    fn select_matching_in_the_more_menu_starts_on_and_is_stored_when_off() {
        let mut preferences = Preferences::default();
        assert!(preferences.select_matching_in_more_menu);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("selectMatchingInMoreMenu").is_none());
        let off = PreferencesUpdate::from_json(&json!({"selectMatchingInMoreMenu": false}))
            .expect("valid preferences");
        preferences.apply(&off);
        assert!(!preferences.select_matching_in_more_menu);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored.get("selectMatchingInMoreMenu"), Some(&json!(false)));
    }

    /// Analyze disk usage… in menus, the owner's addition, starts on and is
    /// not stored then; turned off, as Pure Windows mode does, it is saved
    /// and read back.
    #[test]
    fn the_disk_usage_analyzer_starts_on_and_is_stored_when_off() {
        let mut preferences = Preferences::default();
        assert!(preferences.disk_usage_analyzer);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("diskUsageAnalyzer").is_none());
        let off =
            PreferencesUpdate::from_json(&json!({"diskUsageAnalyzer": false})).expect("valid preferences");
        preferences.apply(&off);
        assert!(!preferences.disk_usage_analyzer);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored.get("diskUsageAnalyzer"), Some(&json!(false)));
    }

    /// The app's extras beyond Windows 11's tab menu and navigation pane
    /// start on, as both were before they could be turned off, and are not
    /// stored then; each one turned off, for Windows' layout, is saved and
    /// read back, and turned on again leaves the file.
    ///
    /// parity: TAB-060, SIDE-034
    #[test]
    fn tab_menu_and_navigation_pane_extras_start_on_and_are_stored_when_off() {
        // The address bar's history button follows the same rule.
        let mut button = Preferences::default();
        assert!(
            button.address_history_button,
            "on by default, as the owner's 2.0.0"
        );
        assert!(serde_json::to_value(&button).expect("serializable")["addressHistoryButton"].is_null());
        button.apply(&PreferencesUpdate::from_json(&json!({"addressHistoryButton": false})).expect("valid"));
        assert!(!button.address_history_button);
        assert_eq!(
            serde_json::to_value(&button).expect("serializable")["addressHistoryButton"],
            json!(false)
        );
        let keys = ["moreTabMenuItems", "moreNavigationPaneItems"];
        let mut preferences = Preferences::default();
        assert!(preferences.more_tab_menu_items && preferences.more_navigation_pane_items);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert!(stored.get(key).is_none(), "{key} is not stored by default");
        }
        let all = |on: bool| {
            let values = keys.iter().map(|key| ((*key).to_owned(), json!(on))).collect();
            PreferencesUpdate::from_json(&Value::Object(values)).expect("valid preferences")
        };
        preferences.apply(&all(false));
        assert!(!preferences.more_tab_menu_items && !preferences.more_navigation_pane_items);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert_eq!(stored[key], json!(false), "{key} is stored once off");
        }
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
        assert_eq!(read, preferences, "read back as saved");
        preferences.apply(&all(true));
        assert_eq!(preferences, Preferences::default());
    }

    /// Space's quick preview starts on and is not stored then; turned off
    /// it is saved under its key and read back, and turned on again leaves
    /// the file.
    #[test]
    fn space_quick_preview_is_on_by_default_and_stored_only_when_off() {
        let mut preferences = Preferences::default();
        assert!(preferences.space_quick_preview);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert!(stored.get("spaceQuickPreview").is_none(), "{stored}");

        preferences.apply(&PreferencesUpdate::from_json(&json!({"spaceQuickPreview": false})).unwrap());
        assert!(!preferences.space_quick_preview);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        assert_eq!(stored["spaceQuickPreview"], json!(false));
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
        assert!(!read.space_quick_preview, "read back as saved");

        preferences.apply(&PreferencesUpdate::from_json(&json!({"spaceQuickPreview": true})).unwrap());
        assert_eq!(preferences, Preferences::default());
    }

    /// The clipboard's extras beyond Windows start on, as they were before
    /// they could be turned off, and are not stored then; each one turned
    /// off, as Windows 11 File Explorer behaves, is saved under its key and
    /// read back, and turned on again leaves the file.
    ///
    /// parity: CLIP-004, CLIP-015
    #[test]
    fn clipboard_extras_are_on_by_default_and_stored_only_when_off() {
        let keys = ["pastePicturesAsFiles", "copyPathsAsText"];
        let mut preferences = Preferences::default();
        assert!(preferences.paste_pictures_as_files && preferences.copy_paths_as_text);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert!(stored.get(key).is_none(), "{key} is not stored by default");
        }
        let all = |on: bool| {
            let values = keys.iter().map(|key| ((*key).to_owned(), json!(on))).collect();
            PreferencesUpdate::from_json(&Value::Object(values)).expect("valid preferences")
        };
        preferences.apply(&all(false));
        assert!(!preferences.paste_pictures_as_files && !preferences.copy_paths_as_text);
        let stored = serde_json::to_value(&preferences).expect("serializable preferences");
        for key in keys {
            assert_eq!(stored[key], json!(false), "{key} is stored once off");
        }
        let mut read = Preferences::default();
        read.apply(&PreferencesUpdate::from_json(&stored).expect("read back"));
        assert_eq!(read, preferences, "read back as saved");
        preferences.apply(&all(true));
        assert_eq!(preferences, Preferences::default());
    }
}
