// SPDX-License-Identifier: AGPL-3.0-only
//! "Pure Windows mode": one switch that sets every setting
//! whose default is the app's own choice to the value that makes it work
//! as Windows 11 File Explorer does.
//!
//! The switch changes no behavior by itself. It only saves settings, each
//! of which keeps its own row and works on its own:
//!
//! * Turned on, it saves the Windows value of every entry of
//!   [`WINDOWS_SETTINGS`], and remembers what each one was before, stored
//!   as `behaveLikeWindows` (an object of those earlier values). Turned on
//!   again while it is on, it keeps what it remembered.
//! * Turned off, it puts the remembered values back and forgets them.
//! * While it is on, a setting changed on its own row makes it read
//!   [`WindowsMode::Custom`], as a partly ticked box does in Windows, not
//!   silently off.
//! * A setting registered by a release since it was turned on has no
//!   remembered value; it joins in when the settings are read
//!   ([`add_late_settings`]).
//!
//! Off by default, so the owner's defaults stay untouched.
//!
//! Each setting with a Windows value is one line of [`WINDOWS_SETTINGS`],
//! also one whose default is already Windows', so the switch puts back a
//! change the user made. The Settings page's tests fail when a row titled
//! "(like Windows)" or "(Windows)" has no line there.

use serde::Serialize;
use serde_json::{Map, Value};

use super::choices::{
    ColumnHeaderStyle, ContextMenu, EmptySpaceDoubleClick, IconSpacing, StripPosition, Theme, ZipOpening,
};
use super::preferences::{Preferences, PreferencesUpdate};
use crate::transfer::CopyVerify;

/// The key `settings.json` stores the earlier values under.
pub const STORED_KEY: &str = "behaveLikeWindows";

/// The most earlier values kept, which is well above the registry's size.
const MAX_REMEMBERED: usize = 128;
const _: () = assert!(WINDOWS_SETTINGS.len() <= MAX_REMEMBERED);
/// The longest key of a remembered value, such as
/// `"viewOptions.countFolderItems"`.
const MAX_KEY: usize = 64;
/// The longest remembered choice, such as `"openxplorer"`.
const MAX_CHOICE: usize = 32;
/// The largest remembered number, such as a sidebar icon size; as large as
/// the largest size a setting stores, a window's width.
const MAX_NUMBER: u64 = 16_384;
/// The most texts of a remembered list, such as the hidden navigation pane
/// places, and the longest text, a location.
const MAX_LIST: usize = 64;
const MAX_TEXT: usize = 4096;

/// One setting the switch sets: its key in `settings.json`, the row that
/// shows it, how to read it and the value Windows 11 File Explorer has.
#[derive(Debug, Clone, Copy)]
pub struct WindowsSetting {
    /// The key of `preferences` in `settings.json`, as
    /// [`PreferencesUpdate::from_json`] reads it; a setting inside an
    /// object has the object's key, a dot and its own, such as
    /// `"viewOptions.countFolderItems"`.
    pub key: &'static str,
    /// The title of the setting's row in Settings, in English; for a
    /// setting without a row, which only a menu changes, what it is.
    pub title: &'static str,
    /// Whether a row of the Settings pages shows the setting. The
    /// navigation pane's own menu and the View menu change the others.
    pub has_row: bool,
    /// The setting's current value, as `settings.json` writes it.
    pub read: fn(&Preferences) -> Value,
    /// The value that works as Windows 11 File Explorer does.
    pub windows: fn() -> Value,
}

impl WindowsSetting {
    /// Whether `preferences` has this setting at its Windows value.
    pub fn is_windows(&self, preferences: &Preferences) -> bool {
        (self.read)(preferences) == (self.windows)()
    }
}

/// `value` as JSON; every value of the registry is a flag, a choice, a
/// number or a list of texts.
fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// One line of [`WINDOWS_SETTINGS`]: the key in `settings.json`, the
/// field of [`Preferences`] (`view_options.count_folder_items` for one
/// inside an object), the Windows value and the row's title. A line that
/// starts with `menu` is a setting without a row.
macro_rules! like_windows {
    (menu $key:literal, $($field:ident).+, $windows:expr, $title:literal) => {
        like_windows!(@line false, $key, $($field).+, $windows, $title)
    };
    (@line $has_row:literal, $key:literal, $($field:ident).+, $windows:expr, $title:literal) => {
        WindowsSetting {
            key: $key,
            title: $title,
            has_row: $has_row,
            read: |preferences| json(&preferences.$($field).+),
            windows: || json($windows),
        }
    };
    ($key:literal, $($field:ident).+, $windows:expr, $title:literal) => {
        like_windows!(@line true, $key, $($field).+, $windows, $title)
    };
}

/// Every setting the switch sets, one line each, in the order of the
/// Settings pages, then the settings without a row. A new "(like Windows)"
/// setting adds its line here.
#[rustfmt::skip]
pub const WINDOWS_SETTINGS: &[WindowsSetting] = &[
    like_windows!("homeQuickAccess", home_quick_access, true, "Open Quick access on Home"),
    like_windows!("stayReady", stay_ready, true, "Keep OpenXplorer ready"),
    like_windows!("askToMakeDefault", ask_to_make_default, false, "Ask to make OpenXplorer the default file explorer"),
    like_windows!("middleClickDuplicatesTab", middle_click_duplicates_tab, false, "Middle-click the new tab button to duplicate the current tab"),
    like_windows!("doubleClickDuplicatesTab", double_click_duplicates_tab, false, "Double-click a tab to duplicate it"),
    like_windows!("offerSplitView", offer_split_view, false, "Offer split view"),
    like_windows!("beginInSplitView", begin_in_split_view, false, "Open new windows in split view"),
    like_windows!("namedTabSessions", named_tab_sessions, false, "Named tab sessions"),
    like_windows!("fixedPropertiesSize", fixed_properties_size, true, "Keep Properties windows a fixed size (like Windows)"),
    like_windows!("returnBeforeMountOnUnmount", return_before_mount_on_unmount, false, "Return to the previous folder when disconnecting a mount"),
    like_windows!("editableLocation", editable_location, false, "Type addresses instead of breadcrumbs in new windows"),
    like_windows!("theme", theme, Theme::System, "Theme"),
    like_windows!("ctrlPlusMinusTextSize", ctrl_plus_minus_text_size, false, "Ctrl+plus and Ctrl+minus change text size"),
    like_windows!("textSizeInViewMenu", text_size_in_view_menu, false, "Show text size in the View menu"),
    like_windows!("contextMenu", context_menu, ContextMenu::Win11, "Right-click menu"),
    like_windows!("menuStripPosition", strip_position, StripPosition::Pointer, "Buttons in the right-click menu"),
    like_windows!("shiftF10Classic", shift_f10_classic, true, "Shift+F10 opens the classic menu"),
    like_windows!("f6LikeWindows", f6_like_windows, true, "F6 moves like Windows"),
    like_windows!("hideExpandArrows", hide_expand_arrows, true, "Hide expand arrows in the sidebar"),
    like_windows!("moreNavigationPaneItems", more_navigation_pane_items, false, "Show more items in the navigation pane"),
    like_windows!("moreNavigationPaneMenuItems", more_navigation_pane_menu_items, false, "Show more items in the navigation pane menus"),
    like_windows!("showPlacesButton", show_places_button, false, "Show a Places button while the navigation pane is hidden"),
    like_windows!("moreTabMenuItems", more_tab_menu_items, false, "Show more items in the tab menu"),
    like_windows!("ownMenuCommands", own_menu_commands, false, "Show OpenXplorer's own commands in menus"),
    like_windows!("linuxFileManagerCommands", linux_file_manager_commands, false, "Commands from other Linux file managers"),
    like_windows!("selectMatchingInMoreMenu", select_matching_in_more_menu, false, "Show Select items matching… in the … menu"),
    like_windows!("diskUsageAnalyzer", disk_usage_analyzer, false, "Show Analyze disk usage in menus"),
    like_windows!("confirmFinishedActions", confirm_finished_actions, false, "Confirm finished actions with a short message"),
    like_windows!("markPreviousVersions", mark_previous_versions, false, "Mark tabs that show a previous version"),
    like_windows!("showSettingsButton", show_settings_button, false, "Show the Settings button in the command bar"),
    like_windows!("statusBarNotes", status_bar_notes, false, "Show more in the status bar"),
    like_windows!("folderTreeAndTerminalInViewMenu", folder_tree_and_terminal_in_view_menu, false, "Show Folder tree and Terminal in the View menu"),
    like_windows!("moreSortAndColumnItems", more_sort_and_column_items, false, "Show more items in the Sort and column menus"),
    like_windows!("addressHistoryButton", address_history_button, false, "Show the address bar's history button"),
    like_windows!("keepSidebarIcons", keep_sidebar_icons, false, "Keep original icons in the sidebar"),
    like_windows!("useSystemIcons", use_system_icons, false, "Use system icons"),
    like_windows!("columnHeaderStyle", column_header_style, ColumnHeaderStyle::Windows, "Column header style"),
    like_windows!("iconSpacing", icon_spacing, IconSpacing::Windows, "Icon grid spacing"),
    like_windows!("columnTitleLine", column_title_line, false, "Show a line under column titles"),
    like_windows!("animateMenus", animate_menus, false, "Animate menus when they open"),
    like_windows!("nameColumnWindowsWidth", name_column_windows_width, true, "Name column starts at Windows' width (256 px)"),
    like_windows!("detailsPaneOptionsMenu", details_pane_options_menu, false, "Details pane options menu"),
    like_windows!("lockEmblems", lock_emblems, false, "Mark items you can't change with a lock"),
    like_windows!("directoryFileIcons", directory_file_icons, false, "Keep custom folder icons in the folder"),
    like_windows!("sortFolderShortcutsWithFolders", sort_folder_shortcuts_with_folders, false, "Sort folder shortcuts with folders"),
    like_windows!("emptySpaceDoubleClick", empty_space_double_click, EmptySpaceDoubleClick::Nothing, "Double-click on empty space"),
    like_windows!("showGitStatus", show_git_status, false, "Show Git status and branch in repositories"),
    like_windows!("systemWindowDecorations", system_window_decorations, false, "Use system window decorations"),
    like_windows!("absoluteDates", absolute_dates, true, "Relative dates (Today, Yesterday)"),
    like_windows!("allowLinuxNameCharacters", allow_linux_name_characters, false, "Allow Linux file name characters when renaming"),
    like_windows!("shortcutSuffix", shortcut_suffix, true, "Add “ - Shortcut” to new shortcuts"),
    like_windows!("advancedBulkRename", advanced_bulk_rename, false, "Offer Bulk Rename for multiple selected items"),
    like_windows!("expandableFolders", expandable_folders, false, "Expandable folders in Details"),
    like_windows!("recycleReplacedFiles", recycle_replaced_files, false, "When replacing a file, move the old one to the Recycle Bin"),
    like_windows!("copyVerify", copy_verify, CopyVerify::Off, "Verify copied files"),
    like_windows!("copySpeedLimitMib", copy_speed_limit_mib, 0_u32, "Copy speed limit"),
    like_windows!("deleteRemovablePermanently", delete_removable_permanently, true, "Delete files on removable drives permanently (like Windows)"),
    like_windows!("restoreOverOriginal", restore_over_original, true, "Restore over the original (Windows)"),
    like_windows!("fileOrganizer", file_organizer, false, "File organizer rules"),
    like_windows!("pastePicturesAsFiles", paste_pictures_as_files, false, "Paste pictures as new files"),
    like_windows!("copyPathsAsText", copy_paths_as_text, false, "Also copy paths as text"),
    like_windows!("colourTags", colour_tags, false, "Colour tags"),
    like_windows!("extraKeyboardShortcuts", extra_keyboard_shortcuts, false, "Keep OpenXplorer's extra keyboard shortcuts"),
    like_windows!("commandPalette", command_palette, false, "Command palette"),
    like_windows!("useCustomShortcuts", use_custom_shortcuts, false, "Use custom keyboard shortcuts"),
    like_windows!("viewOptions.fullFolderThumbnails", view_options.full_folder_thumbnails, false, "Show full-size folder thumbnails"),
    like_windows!("viewOptions.preloadFolders", view_options.preload_folders, false, "Preload folders on hover"),
    like_windows!("viewOptions.countFolderItems", view_options.count_folder_items, false, "Show the number of items in folders"),
    like_windows!("browseArchives", browse_archives, true, "Open archives as folders"),
    like_windows!("zipOpening", zip_opening, ZipOpening::Folder, "Double-clicking a ZIP"),
    like_windows!("askArchivePassword", ask_archive_password, false, "Ask for a password when compressing to ZIP or 7z"),
    like_windows!("compressToOpensDialog", compress_to_opens_dialog, false, "Compress to opens the Create archive dialog"),
    like_windows!("confirmTrash", confirm_trash, false, "Moving items to the Recycle Bin"),
    like_windows!("confirmDelete", confirm_delete, true, "Deleting permanently"),
    like_windows!("confirmEmptyTrash", confirm_empty_trash, true, "Emptying the Recycle Bin"),
    like_windows!("confirmCloseTabs", confirm_close_tabs, false, "Closing a window with several tabs"),
    like_windows!("runInstalledLaunchers", run_installed_launchers, true, "Run installed apps' launchers on double-click"),
    like_windows!("searchOptionsInBox", search_options_in_box, true, "Search options write into the search box"),
    like_windows!("showSearchFilterBar", show_search_filter_bar, false, "Show the search filter bar"),
    like_windows!("extensionWordStarts", extension_word_starts, true, "Match words at the start of file extensions (like Windows)"),
    like_windows!("showAllSearchMatches", show_all_search_matches, true, "Show all search matches (like Windows)"),
    like_windows!("neutralSelectionColors", neutral_selection_colors, true, "Neutral selection colors (like Windows)"),
    like_windows!("recentFilesInNavigationPane", recent_files_in_navigation_pane, false, "Show Recent files in the navigation pane"),
    like_windows!("connectExternalShares", connect_external_shares, true, "Connect to shares opened by other apps right away (like Windows)"),
    like_windows!("modalDialogsOnGnome", modal_dialogs_on_gnome, true, "Block the app while its Open/Save dialog is open (like Windows)"),
    like_windows!("openWithSearchField", open_with_search_field, false, "Show a search field in Open with"),
    like_windows!("itemChecksOnCtrl", item_checks_on_ctrl, false, "Show check boxes only while Ctrl is held"),
    like_windows!("showUpdateButton", show_update_button, false, "Show update notices in the window"),
    like_windows!("askForStar", ask_for_star, false, "Ask for a GitHub star"),
    like_windows!(menu "folderTree.shown", folder_tree.shown, false, "Folder tree (View menu)"),
    like_windows!(menu "sidebarIconSize", sidebar_icon_size, 0_u32, "Navigation pane icon size"),
    like_windows!(menu "hiddenSidebarSections", hidden_sidebar_sections, Vec::<String>::new(), "Hidden navigation pane sections"),
    like_windows!(menu "hiddenSidebarPlaces", hidden_sidebar_places, Vec::<String>::new(), "Hidden navigation pane items"),
];

/// A change of the switch, as an update carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsModeChange {
    /// On, with the values from before it was turned on, by key.
    On(Map<String, Value>),
    /// Off: nothing is remembered.
    Off,
}

/// What the switch shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsMode {
    /// Off: the settings are the user's own.
    Off,
    /// On, and every setting has its Windows value.
    On,
    /// On, but a setting was changed on its own row since.
    Custom,
}

/// What the switch shows for `preferences`.
pub fn windows_mode(preferences: &Preferences) -> WindowsMode {
    if preferences.windows_mode_before.is_none() {
        WindowsMode::Off
    } else if differing(preferences) == 0 {
        WindowsMode::On
    } else {
        WindowsMode::Custom
    }
}

/// How many settings of the registry are not at their Windows value.
pub fn differing(preferences: &Preferences) -> usize {
    let settings = WINDOWS_SETTINGS.iter();
    settings
        .filter(|setting| !setting.is_windows(preferences))
        .count()
}

/// The change that turns the switch on: every setting at its Windows
/// value, and, unless the switch is on already, the current values
/// remembered.
pub fn turn_on(preferences: &Preferences) -> PreferencesUpdate {
    let mut values = Map::new();
    for setting in WINDOWS_SETTINGS {
        values.insert(setting.key.to_owned(), (setting.windows)());
    }
    if preferences.windows_mode_before.is_none() {
        let before = WINDOWS_SETTINGS
            .iter()
            .map(|setting| (setting.key.to_owned(), (setting.read)(preferences)));
        values.insert(STORED_KEY.to_owned(), Value::Object(before.collect()));
    }
    update_from(preferences, values)
}

/// The change that turns the switch off: the remembered values back, and
/// nothing remembered. Only a setting of [`WINDOWS_SETTINGS`] is put back,
/// and only from a value of the JSON type its Windows value has; a setting
/// without such a value keeps its own. Unknown keys a newer build stored
/// are not applied.
pub fn turn_off(preferences: &Preferences) -> PreferencesUpdate {
    let remembered = preferences.windows_mode_before.iter().flatten();
    let mut values: Map<String, Value> = remembered
        .filter(|(key, value)| {
            WINDOWS_SETTINGS
                .iter()
                .any(|setting| setting.key == key.as_str() && same_type(value, &(setting.windows)()))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    values.insert(STORED_KEY.to_owned(), Value::Bool(false));
    update_from(preferences, values)
}

/// Adds the settings registered since the mode was turned on, those without
/// a remembered value: each takes its Windows value unless the user changed
/// it from its default, and its earlier value is remembered, so it is never
/// set again. `stored` is the `preferences` object of the file that
/// `preferences` was read from. Returns whether any was added.
///
/// A value the file remembers but this build cannot use does not make its
/// setting a late one: the setting stays as it is, and that is remembered.
pub(super) fn add_late_settings(stored: &Value, preferences: &mut Preferences) -> bool {
    let Some(mut before) = preferences.windows_mode_before.clone() else {
        return false;
    };
    let remembered = before.len();
    let defaults = Preferences::default();
    let mut values = Map::new();
    for setting in WINDOWS_SETTINGS {
        let current = (setting.read)(preferences);
        if before.contains_key(setting.key) || !is_remembered_value(&current) {
            continue;
        }
        // Only a hand-edited file or a newer build's fills the list; a
        // setting that could not be remembered is not changed.
        if before.len() >= MAX_REMEMBERED {
            break;
        }
        let is_late = stored[STORED_KEY].get(setting.key).is_none();
        if is_late && current == (setting.read)(&defaults) {
            values.insert(setting.key.to_owned(), (setting.windows)());
        }
        before.insert(setting.key.to_owned(), current);
    }
    if before.len() == remembered {
        return false;
    }
    values.insert(STORED_KEY.to_owned(), Value::Object(before));
    let update = update_from(preferences, values);
    preferences.apply(&update);
    true
}

/// Whether `value` and `expected` are both flags, texts, numbers or lists.
fn same_type(value: &Value, expected: &Value) -> bool {
    std::mem::discriminant(value) == std::mem::discriminant(expected)
}

/// `values`, by key, read as any other change, so a remembered value is
/// checked as one from the settings file is. A key with a dot,
/// `"viewOptions.countFolderItems"`, changes one setting of an object:
/// the object goes in whole, as `preferences` has it, with that setting
/// changed, so the others stay.
fn update_from(preferences: &Preferences, values: Map<String, Value>) -> PreferencesUpdate {
    let mut stored = None;
    let mut change = Map::new();
    for (key, value) in values {
        let Some((object, field)) = key.split_once('.') else {
            change.insert(key, value);
            continue;
        };
        let stored: &Value = stored.get_or_insert_with(|| json(preferences));
        let whole = change.entry(object.to_owned()).or_insert_with(|| {
            // An object at its defaults is not stored; an empty one reads
            // as its defaults.
            let current = stored.get(object).filter(|current| current.is_object());
            current.cloned().unwrap_or_else(|| Value::Object(Map::new()))
        });
        if let Value::Object(whole) = whole {
            whole.insert(field.to_owned(), value);
        }
    }
    PreferencesUpdate::from_json(&Value::Object(change)).unwrap_or_default()
}

/// Whether `key` may be remembered: short letters and digits, or two such
/// parts joined by a dot for a setting inside an object.
fn is_remembered_key(key: &str) -> bool {
    let mut parts = key.split('.');
    key.len() <= MAX_KEY
        && parts.clone().count() <= 2
        && parts.all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Whether `value` may be remembered: a flag, a short choice, a number up
/// to [`MAX_NUMBER`] or a list of up to [`MAX_LIST`] texts without control
/// characters.
fn is_remembered_value(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::String(choice) => {
            choice.len() <= MAX_CHOICE && choice.chars().all(|c| c.is_ascii_alphanumeric())
        }
        Value::Number(number) => number.as_u64().is_some_and(|number| number <= MAX_NUMBER),
        Value::Array(texts) => {
            texts.len() <= MAX_LIST
                && texts.iter().all(|text| {
                    text.as_str()
                        .is_some_and(|text| text.len() <= MAX_TEXT && !text.contains(char::is_control))
                })
        }
        Value::Null | Value::Object(_) => false,
    }
}

/// Reads `behaveLikeWindows` from untrusted JSON: an object of earlier
/// values turns the switch on, `false` or `null` off; anything else is
/// ignored. Only short keys with a flag, a short choice, a small number
/// or a short list of texts are kept, as many as [`MAX_REMEMBERED`]; keys
/// this build does not know are kept for a newer one, and every value is
/// checked again when it is put back.
pub(super) fn read_before(value: &Value) -> Option<WindowsModeChange> {
    match value {
        Value::Object(values) => {
            let kept = values
                .iter()
                .filter(|(key, value)| is_remembered_key(key) && is_remembered_value(value));
            let kept = kept.take(MAX_REMEMBERED);
            let kept = kept.map(|(key, value)| (key.clone(), value.clone()));
            Some(WindowsModeChange::On(kept.collect()))
        }
        Value::Bool(false) | Value::Null => Some(WindowsModeChange::Off),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::Settings;

    /// `preferences` after `update`.
    fn after(preferences: &Preferences, update: &PreferencesUpdate) -> Preferences {
        let mut changed = preferences.clone();
        changed.apply(update);
        changed
    }

    /// `preferences` with the setting `key` changed to `value`, as its own
    /// row saves it.
    fn with(preferences: &Preferences, key: &str, value: &Value) -> Preferences {
        let values = Map::from_iter([(key.to_owned(), value.clone())]);
        after(preferences, &update_from(preferences, values))
    }

    /// Each line names a key the settings file reads into the field the
    /// line reads, and its Windows value is one the setting takes. Its
    /// default may already be Windows'; the switch then puts back a
    /// change. The switch can remember its value to put it back.
    #[test]
    fn every_line_reads_and_writes_the_same_setting() {
        let defaults = Preferences::default();
        for setting in WINDOWS_SETTINGS {
            let values = Map::from_iter([(setting.key.to_owned(), (setting.windows)())]);
            assert_ne!(
                update_from(&defaults, values),
                PreferencesUpdate::default(),
                "{} takes its Windows value",
                setting.key
            );
            assert!(
                is_remembered_key(setting.key)
                    && is_remembered_value(&(setting.read)(&defaults))
                    && is_remembered_value(&(setting.windows)()),
                "{} can be remembered",
                setting.key
            );
            let windows = with(&defaults, setting.key, &(setting.windows)());
            assert!(
                setting.is_windows(&windows),
                "{} reads what it writes",
                setting.key
            );
            let others = WINDOWS_SETTINGS.iter().filter(|other| other.key != setting.key);
            for other in others {
                assert_eq!(
                    (other.read)(&windows),
                    (other.read)(&defaults),
                    "{} changes only itself, not {}",
                    setting.key,
                    other.key
                );
            }
        }
    }

    /// On sets every Windows value at once and remembers the earlier ones,
    /// numbers, lists and settings inside an object too; off puts them back
    /// exactly, and the object's other settings stay.
    #[test]
    fn on_sets_every_windows_value_and_off_puts_the_earlier_ones_back() {
        let mut mine = with(&Preferences::default(), "pastePicturesAsFiles", &json!(false));
        mine = with(&mine, "sidebarIconSize", &json!(32));
        mine = with(&mine, "hiddenSidebarPlaces", &json!(["file:///srv/media"]));
        mine = with(
            &mine,
            "viewOptions",
            &json!({ "countFolderItems": true, "fullFolderThumbnails": true, "showPreviews": false }),
        );
        let on = after(&mine, &turn_on(&mine));
        assert!(!on.view_options.full_folder_thumbnails);
        assert!(!on.view_options.count_folder_items && !on.view_options.show_previews);
        assert_eq!(windows_mode(&on), WindowsMode::On);
        assert!(WINDOWS_SETTINGS.iter().all(|setting| setting.is_windows(&on)));
        let stored = serde_json::to_value(&on).unwrap();
        assert_eq!(
            stored[STORED_KEY]["pastePicturesAsFiles"],
            json!(false),
            "{stored}"
        );
        assert_eq!(stored[STORED_KEY]["copyPathsAsText"], json!(true), "{stored}");
        assert_eq!(stored[STORED_KEY]["sidebarIconSize"], json!(32), "{stored}");
        assert_eq!(
            stored[STORED_KEY]["viewOptions.countFolderItems"],
            json!(true),
            "{stored}"
        );
        assert!(matches!(
            read_before(&stored[STORED_KEY]),
            Some(WindowsModeChange::On(before)) if before.len() == WINDOWS_SETTINGS.len()
        ));

        let off = after(&on, &turn_off(&on));
        assert_eq!(off, mine, "off restores everything as it was");
        assert_eq!(windows_mode(&off), WindowsMode::Off);
    }

    /// On stops checking copies and lifts the copy speed limit, as
    /// Windows copies; off brings back the user's check and limit.
    #[test]
    fn on_copies_as_windows_does_and_off_brings_back_the_checks_and_limit() {
        let mut mine = with(&Preferences::default(), "copyVerify", &json!("full"));
        mine = with(&mine, "copySpeedLimitMib", &json!(50));
        assert_eq!(
            (mine.copy_verify, mine.copy_speed_limit_mib),
            (CopyVerify::Full, 50)
        );

        let on = after(&mine, &turn_on(&mine));
        assert_eq!((on.copy_verify, on.copy_speed_limit_mib), (CopyVerify::Off, 0));
        assert_eq!(windows_mode(&on), WindowsMode::On);

        let off = after(&on, &turn_off(&on));
        assert_eq!(
            (off.copy_verify, off.copy_speed_limit_mib),
            (CopyVerify::Full, 50)
        );
    }

    /// Space's quick preview is an everyday convenience the owner keeps in
    /// Pure Windows mode (`native/docs/ui-spec.md` §1.2, rule 2): it is
    /// no line of the registry, so turning the mode on leaves it on, and
    /// turning it off leaves the user's own choice.
    #[test]
    fn pure_windows_mode_keeps_space_quick_preview() {
        assert!(WINDOWS_SETTINGS
            .iter()
            .all(|setting| setting.key != "spaceQuickPreview"));
        let mine = Preferences::default();
        assert!(mine.space_quick_preview, "on by default");
        let on = after(&mine, &turn_on(&mine));
        assert!(on.space_quick_preview, "Pure Windows mode keeps it on");
        assert_eq!(windows_mode(&on), WindowsMode::On);

        let chosen_off = with(&on, "spaceQuickPreview", &json!(false));
        assert_eq!(
            windows_mode(&chosen_off),
            WindowsMode::On,
            "not a Windows setting"
        );
        let off = after(&chosen_off, &turn_off(&chosen_off));
        assert!(!off.space_quick_preview, "the user's own choice stays");
    }

    /// Custom keyboard shortcuts are no line of the registry, as an object
    /// cannot be remembered; their switch is. Pure Windows mode turns the
    /// switch off and keeps the keys, and off again they work again.
    #[test]
    fn pure_windows_mode_suspends_custom_shortcuts_and_keeps_them() {
        assert!(WINDOWS_SETTINGS
            .iter()
            .all(|setting| setting.key != "customShortcuts"));
        let mut mine = Preferences::default();
        assert!(mine.use_custom_shortcuts, "on by default");
        mine.apply(
            &PreferencesUpdate::from_json(&json!({
                "customShortcuts": {"win.refresh": ["<Control>F12"], "win.help": []}
            }))
            .unwrap(),
        );
        let keys = mine.custom_shortcuts.clone();
        assert_eq!(keys.len(), 2);

        let on = after(&mine, &turn_on(&mine));
        assert!(!on.use_custom_shortcuts, "Windows has only its own keys");
        assert_eq!(on.custom_shortcuts, keys, "the custom keys are kept");
        assert_eq!(windows_mode(&on), WindowsMode::On);

        let off = after(&on, &turn_off(&on));
        assert!(off.use_custom_shortcuts, "they work again");
        assert_eq!(off.custom_shortcuts, keys);
    }

    /// Off → on → one setting changed on its own row → the switch reads
    /// Custom, not off; off then restores what came before the switch,
    /// that setting too.
    ///
    /// parity: SET-020
    #[test]
    fn a_setting_changed_while_on_shows_custom_and_off_still_restores() {
        let mine = Preferences::default();
        let on = after(&mine, &turn_on(&mine));
        let changed = with(&on, "copyPathsAsText", &json!(true));
        assert_eq!(windows_mode(&changed), WindowsMode::Custom);
        assert_eq!(differing(&changed), 1);
        assert_eq!(changed.paste_pictures_as_files, on.paste_pictures_as_files);

        let back = with(&changed, "copyPathsAsText", &json!(false));
        assert_eq!(windows_mode(&back), WindowsMode::On, "all Windows' again");

        let off = after(&changed, &turn_off(&changed));
        assert_eq!(off, mine);
    }

    /// A hand-edited `behaveLikeWindows` keeps only short keys with flags,
    /// short choices, small numbers or short lists of texts; a value of
    /// another type changes nothing, and a bad remembered value is dropped
    /// when it is put back.
    #[test]
    fn untrusted_remembered_values_are_checked() {
        let before = read_before(&json!({
            "pastePicturesAsFiles": true,
            "columnHeaderStyle": "openxplorer",
            "textSize": 200,
            "hiddenSidebarPlaces": ["file:///srv/media"],
            "folderTree.shown": true,
            "bad key": true,
            "a.b.c": true,
            ".shown": true,
            "huge": 1_000_000,
            "negative": -1,
            "object": {"shown": true},
            "mixed": ["a", 1],
            "control": ["a\nb"],
            "columnHeaderStyleX": "no spaces allowed",
        }))
        .unwrap();
        let WindowsModeChange::On(before) = before else {
            panic!("an object turns it on")
        };
        let keys: Vec<&String> = before.keys().collect();
        assert_eq!(
            keys,
            [
                "columnHeaderStyle",
                "folderTree.shown",
                "hiddenSidebarPlaces",
                "pastePicturesAsFiles",
                "textSize"
            ]
        );
        assert_eq!(read_before(&json!(false)), Some(WindowsModeChange::Off));
        assert_eq!(read_before(&Value::Null), Some(WindowsModeChange::Off));
        assert_eq!(read_before(&json!(true)), None);
        assert_eq!(read_before(&json!("on")), None);

        let on = Preferences {
            windows_mode_before: Some(Map::from_iter([
                ("columnHeaderStyle".to_owned(), json!("nonsense")),
                ("favorites".to_owned(), json!([])),
                ("folderTree.shown".to_owned(), json!("bad")),
            ])),
            column_header_style: ColumnHeaderStyle::Windows,
            favorites: vec!["file:///srv/media".to_owned()].into(),
            ..Preferences::default()
        };
        let off = after(&on, &turn_off(&on));
        assert_eq!(off.column_header_style, ColumnHeaderStyle::Windows, "kept");
        assert_eq!(off.favorites, on.favorites, "an unregistered key is not put back");
        assert_eq!(
            off.folder_tree, on.folder_tree,
            "a value of the wrong type is not put back"
        );
        assert_eq!(windows_mode(&off), WindowsMode::Off);
    }

    /// A settings folder whose `settings.json` holds `preferences`.
    fn folder_with(preferences: &Value) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let file = json!({
            "version": 1,
            "pins": [{"uri": "file:///home/demo/Projects", "label": "Projects"}],
            "shares": [], "hiddenQuick": [], "quickOrder": [], "recent": [],
            "preferences": preferences,
        });
        std::fs::write(folder.path().join(Settings::FILE_NAME), file.to_string()).unwrap();
        folder
    }

    /// The preferences of `settings.json` after Pure Windows mode was
    /// turned on by a release that lacked the settings `late`, with
    /// `changed` stored since.
    fn turned_on_without(late: &[&str], changed: &Value) -> Value {
        let mine = Preferences::default();
        let mut stored = json(after(&mine, &turn_on(&mine)));
        for key in late {
            stored.as_object_mut().unwrap().remove(*key);
            stored[STORED_KEY].as_object_mut().unwrap().remove(*key);
        }
        for (key, value) in changed.as_object().unwrap() {
            stored[key] = value.clone();
        }
        stored
    }

    fn file_text(folder: &tempfile::TempDir) -> String {
        std::fs::read_to_string(folder.path().join(Settings::FILE_NAME)).unwrap()
    }

    /// A setting a later release registers takes its Windows value when the
    /// settings load, and turning the mode off brings its default back. A
    /// setting inside an object leaves the object's others alone.
    #[test]
    fn a_late_setting_takes_its_windows_value_and_off_restores_it() {
        let mut stored = turned_on_without(
            &["ownMenuCommands", "askToMakeDefault", "f6LikeWindows"],
            &json!({"viewOptions": {"preloadFolders": true, "showPreviews": false}}),
        );
        let before = stored[STORED_KEY].as_object_mut().unwrap();
        before.remove("viewOptions.preloadFolders");
        before.remove("viewOptions.countFolderItems");
        let folder = folder_with(&stored);
        let mut settings = Settings::open(folder.path());
        let on = settings.data().preferences.clone();
        assert!(!on.own_menu_commands && !on.ask_to_make_default && on.f6_like_windows);
        assert!(!on.view_options.show_previews, "not a Windows setting");
        let before = on.windows_mode_before.as_ref().unwrap();
        assert_eq!(before["ownMenuCommands"], json!(true));
        assert_eq!(before.len(), WINDOWS_SETTINGS.len());

        let off = settings.set_windows_mode(false).unwrap();
        assert!(off.own_menu_commands && off.ask_to_make_default && !off.f6_like_windows);
        assert!(!off.view_options.show_previews);
        assert_eq!(windows_mode(&off), WindowsMode::Off);
    }

    /// A late setting the user already changed stays as it is, and the mode
    /// reads Custom. Changed back to its default on its row since, which the
    /// file does not store, it stays so after a restart.
    #[test]
    fn a_late_setting_changed_by_hand_is_kept() {
        let folder = folder_with(&turned_on_without(
            &["ownMenuCommands", "copySpeedLimitMib"],
            &json!({"copySpeedLimitMib": 50}),
        ));
        let mut settings = Settings::open(folder.path());
        let on = settings.data().preferences.clone();
        assert_eq!(on.copy_speed_limit_mib, 50);
        assert!(!on.own_menu_commands);
        assert_eq!(windows_mode(&on), WindowsMode::Custom);
        assert_eq!(differing(&on), 1);
        let before = on.windows_mode_before.as_ref().unwrap();
        assert_eq!(before["copySpeedLimitMib"], json!(50));

        let update = PreferencesUpdate::from_json(&json!({"ownMenuCommands": true})).unwrap();
        settings.update_preferences(&update).unwrap();
        let restarted = Settings::open(folder.path());
        assert!(restarted.data().preferences.own_menu_commands, "changed by hand");
    }

    /// The settings added are saved once; loading and saving again leaves
    /// the file as it is, and nothing else in it is lost.
    #[test]
    fn late_settings_are_saved_once() {
        let folder = folder_with(&turned_on_without(
            &["ownMenuCommands"],
            &json!({"textSize": 125}),
        ));
        let mut settings = Settings::open(folder.path());
        settings.save_late_windows_settings().unwrap();
        let saved = file_text(&folder);
        let stored: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(stored["preferences"]["ownMenuCommands"], json!(false));
        assert_eq!(stored["preferences"][STORED_KEY]["ownMenuCommands"], json!(true));
        assert_eq!(stored["preferences"]["textSize"], json!(125));
        assert_eq!(stored["pins"][0]["label"], json!("Projects"));

        // Written differently, the file shows whether it is saved again.
        let path = folder.path().join(Settings::FILE_NAME);
        std::fs::write(&path, stored.to_string()).unwrap();
        let mut again = Settings::open(folder.path());
        assert_eq!(again.data(), settings.data());
        again.save_late_windows_settings().unwrap();
        assert_eq!(file_text(&folder), stored.to_string(), "not saved again");
        again.update_preferences(&PreferencesUpdate::default()).unwrap();
        assert_eq!(file_text(&folder), saved, "loaded twice, the same file");
    }

    /// With the mode off no setting changes and nothing is saved; nor does
    /// anything replace a file that cannot be read.
    #[test]
    fn nothing_is_added_with_the_mode_off_or_to_an_unreadable_file() {
        let folder = folder_with(&json!({"theme": "dark"}));
        let text = file_text(&folder);
        let mut settings = Settings::open(folder.path());
        settings.save_late_windows_settings().unwrap();
        let mut expected = Preferences::default();
        expected.apply(&PreferencesUpdate::from_json(&json!({"theme": "dark"})).unwrap());
        assert_eq!(settings.data().preferences, expected);
        assert_eq!(file_text(&folder), text);

        let damaged = r#"{"preferences": {"behaveLikeWindows": {}, "#;
        std::fs::write(folder.path().join(Settings::FILE_NAME), damaged).unwrap();
        let mut settings = Settings::open(folder.path());
        settings.save_late_windows_settings().unwrap();
        assert_eq!(file_text(&folder), damaged);
    }

    /// An imported file from an earlier release gains the late settings as
    /// `settings.json` does, and keeps what the user changed.
    #[test]
    fn import_adds_the_late_settings_too() {
        let stored = turned_on_without(
            &["ownMenuCommands", "copySpeedLimitMib"],
            &json!({"copySpeedLimitMib": 50}),
        );
        let file = json!({"kind": "openxplorer-settings", "format": 1, "preferences": stored});
        let folder = tempfile::tempdir().unwrap();
        let mut settings = Settings::open(folder.path());
        settings.import(&file.to_string()).unwrap();
        let imported = settings.data().clone();
        assert!(!imported.preferences.own_menu_commands);
        assert_eq!(imported.preferences.copy_speed_limit_mib, 50);
        assert_eq!(Settings::open(folder.path()).data(), &imported);
        assert!(settings.set_windows_mode(false).unwrap().own_menu_commands);
    }

    /// A remembered value that cannot be used does not make its setting a
    /// late one: the setting stays as the user has it, now and after the
    /// next save. A full list of unknown keys gains nothing.
    #[test]
    fn a_damaged_or_full_list_of_remembered_values_changes_no_setting() {
        let mut stored = turned_on_without(&["ownMenuCommands"], &json!({"textSize": 125}));
        stored[STORED_KEY]["ownMenuCommands"] = json!({"bad": 1});
        let folder = folder_with(&stored);
        let mut settings = Settings::open(folder.path());
        settings.save_late_windows_settings().unwrap();
        let restarted = Settings::open(folder.path());
        assert_eq!(restarted.data(), settings.data());
        assert!(restarted.data().preferences.own_menu_commands);
        assert_eq!(restarted.data().preferences.text_size, 125);

        let unknown = (0..MAX_REMEMBERED).map(|index| (format!("future{index}"), json!(true)));
        let full = json!({STORED_KEY: Value::Object(unknown.collect())});
        let preferences = Settings::open(folder_with(&full).path())
            .data()
            .preferences
            .clone();
        assert!(preferences.own_menu_commands);
        assert_eq!(preferences.windows_mode_before.unwrap().len(), MAX_REMEMBERED);
    }

    /// The answer to the question of the first start: "Pure Windows" is
    /// exactly what the switch in Settings does, the other answer changes
    /// no setting, and both clear the mark, which the file then no longer
    /// holds.
    #[test]
    fn the_answer_of_the_first_start_is_the_switch_or_nothing() {
        let due = PreferencesUpdate {
            first_start_choice_due: Some(true),
            ..PreferencesUpdate::default()
        };
        let asked = || {
            let folder = tempfile::tempdir().unwrap();
            let mut settings = Settings::open(folder.path());
            settings.update_preferences(&due).unwrap();
            assert!(file_text(&folder).contains("\"firstStartChoiceDue\": true"));
            assert!(
                Settings::open(folder.path())
                    .data()
                    .preferences
                    .first_start_choice_due
            );
            (folder, settings)
        };

        let (folder, mut settings) = asked();
        let pure = settings.answer_first_start_choice(true).unwrap();
        let switched = tempfile::tempdir().unwrap();
        let by_switch = Settings::open(switched.path()).set_windows_mode(true).unwrap();
        assert_eq!(pure, by_switch, "as the switch in Settings turns it on");
        assert_eq!(windows_mode(&pure), WindowsMode::On);
        assert!(!file_text(&folder).contains("firstStartChoiceDue"));
        assert_eq!(file_text(&folder), file_text(&switched));

        let (folder, mut settings) = asked();
        let kept = settings.answer_first_start_choice(false).unwrap();
        assert_eq!(kept, Preferences::default(), "nothing changes");
        assert!(!file_text(&folder).contains("firstStartChoiceDue"));
        assert!(
            !Settings::open(folder.path())
                .data()
                .preferences
                .first_start_choice_due
        );
    }

    /// Settings of an earlier version never hold the mark: a file without
    /// it, one that cannot be read and an imported one all read as
    /// answered, and an import does not bring the mark of another
    /// computer along nor clear this one's.
    #[test]
    fn earlier_settings_and_imports_never_hold_the_mark_of_the_first_start() {
        let earlier = folder_with(&json!({"theme": "dark"}));
        assert!(
            !Settings::open(earlier.path())
                .data()
                .preferences
                .first_start_choice_due
        );

        let damaged = tempfile::tempdir().unwrap();
        std::fs::write(
            damaged.path().join(Settings::FILE_NAME),
            r#"{"preferences": {"firstStartChoiceDue": true, "#,
        )
        .unwrap();
        let settings = Settings::open(damaged.path());
        assert!(settings.warning().is_some());
        assert!(!settings.data().preferences.first_start_choice_due);

        let file = json!({"kind": "openxplorer-settings", "format": 1,
                          "preferences": {"theme": "dark", "firstStartChoiceDue": true}});
        let mut settings = Settings::open(earlier.path());
        settings.import(&file.to_string()).unwrap();
        assert!(!settings.data().preferences.first_start_choice_due);
        assert!(!file_text(&earlier).contains("firstStartChoiceDue"));

        let exported = crate::settings::backup::export_text(&Settings::open(earlier.path()).snapshot());
        let fresh = tempfile::tempdir().unwrap();
        let mut settings = Settings::open(fresh.path());
        settings
            .update_preferences(&PreferencesUpdate {
                first_start_choice_due: Some(true),
                ..PreferencesUpdate::default()
            })
            .unwrap();
        assert!(!export_has_mark(&settings.snapshot()));
        settings.import(&exported).unwrap();
        assert!(
            settings.data().preferences.first_start_choice_due,
            "an import leaves this computer's question as it was"
        );
    }

    /// Whether an export of `data` holds the mark of the first start.
    fn export_has_mark(data: &crate::settings::SettingsData) -> bool {
        crate::settings::backup::export_text(data).contains("firstStartChoiceDue")
    }
}
