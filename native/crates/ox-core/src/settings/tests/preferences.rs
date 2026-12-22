// SPDX-License-Identifier: AGPL-3.0-only
//! Preference persistence, validation and cross-window updates.
//!
//! Ports the preference cases of `v2.0.0:desktop/tests/test_v05.py`,
//! `test_v06.py` and `test_zip_extract.py`.

use super::*;
use crate::grouping::GroupBy;

/// Ported from `v2.0.0:desktop/tests/test_v05.py::SettingsWindowsTests::test_default_context_menu_classic`,
/// whose classic default became Windows 11's compact menu, as Windows 11
/// Explorer opens it.
/// parity: SET-016
#[test]
fn the_default_context_menu_is_the_compact_one() {
    let root = temporary_folder();
    let preferences = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(preferences.context_menu, ContextMenu::Win11);
}

/// A classic menu an older release or the Python app stored as its
/// default gives way to the compact one once; a classic menu chosen in
/// this app is marked and stays after a restart.
/// parity: SET-016
#[test]
fn a_stored_old_default_menu_becomes_the_compact_one_unless_chosen() {
    let root = temporary_folder();
    let older = json!({"version": 2, "preferences": {"contextMenu": "win10", "theme": "dark"}});
    std::fs::write(root.path().join("settings.json"), older.to_string()).unwrap();
    let mut store = Settings::open(root.path());
    let preferences = store.snapshot().preferences;
    assert_eq!(preferences.context_menu, ContextMenu::Win11);
    assert_eq!(preferences.theme, Theme::Dark, "the rest is read as before");

    save_preferences(&mut store, &json!({"contextMenu": "win10"}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(file.contains("\"classicMenuChosen\": true"), "{file}");
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(
        reread.context_menu,
        ContextMenu::Win10,
        "a chosen classic menu stays"
    );

    save_preferences(&mut store, &json!({"contextMenu": "win11"}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(!file.contains("classicMenuChosen"), "{file}");
}

/// Folder item counts an older release stored as its default, with
/// another view option, give way to Explorer's empty folder Size once;
/// counts turned on in this app are marked and stay after a restart.
/// parity: VIEW-037
#[test]
fn stored_old_default_item_counts_turn_off_unless_chosen() {
    let root = temporary_folder();
    let older = json!({"version": 2, "preferences": {
        "viewOptions": {"previewVideos": false, "countFolderItems": true}
    }});
    std::fs::write(root.path().join("settings.json"), older.to_string()).unwrap();
    let mut store = Settings::open(root.path());
    let options = store.snapshot().preferences.view_options;
    assert!(!options.count_folder_items, "the old default gives way");
    assert!(!options.preview_videos, "the other options are read as before");

    save_preferences(
        &mut store,
        &json!({"viewOptions": {"previewVideos": false, "countFolderItems": true}}),
    );
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(file.contains("\"itemCountsChosen\": true"), "{file}");
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert!(reread.view_options.count_folder_items, "counts turned on stay");
}

/// Icons in network folders that 2.0.19 to 2.0.26 stored as their
/// default, with another view option, give way to thumbnails there once;
/// icons chosen in this app are marked and stay after a restart, and
/// thumbnails stored on stay on, whether or not 2.0.18 or a later release
/// marked them chosen.
/// parity: VIEW-058
#[test]
fn stored_old_default_network_icons_turn_to_thumbnails_unless_chosen() {
    let root = temporary_folder();
    let older = json!({"version": 2, "preferences": {
        "viewOptions": {"previewVideos": false, "remotePreviews": false}
    }});
    std::fs::write(root.path().join("settings.json"), older.to_string()).unwrap();
    let mut store = Settings::open(root.path());
    let options = store.snapshot().preferences.view_options;
    assert!(options.remote_previews, "the old default gives way");
    assert!(!options.preview_videos, "the other options are read as before");

    save_preferences(
        &mut store,
        &json!({"viewOptions": {"previewVideos": false, "remotePreviews": false}}),
    );
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(file.contains("\"remotePreviewsOffChosen\": true"), "{file}");
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert!(!reread.view_options.remote_previews, "icons chosen stay");

    save_preferences(&mut store, &json!({"viewOptions": {"remotePreviews": true}}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(!file.contains("remotePreviewsOffChosen"), "{file}");

    for stored_on in [
        json!({"viewOptions": {"previewVideos": false, "remotePreviews": true}}),
        json!({"remotePreviewsChosen": true,
               "viewOptions": {"previewVideos": false, "remotePreviews": true}}),
    ] {
        let older = json!({"version": 2, "preferences": stored_on});
        std::fs::write(root.path().join("settings.json"), older.to_string()).unwrap();
        let options = Settings::open(root.path()).snapshot().preferences.view_options;
        assert!(options.remote_previews, "thumbnails stored on stay: {older}");
    }

    // 2.0.18 defaulted to thumbnails and stored icons chosen there with
    // every other view option at its default, which no later release
    // stored at all: that choice stays.
    let chosen_in_2_0_18 = json!({"version": 2, "preferences": {"viewOptions": {
        "showPreviews": true, "remotePreviews": false, "skipLargePreviews": true,
        "previewPictures": true, "previewVideos": true, "previewDocuments": true
    }}});
    std::fs::write(root.path().join("settings.json"), chosen_in_2_0_18.to_string()).unwrap();
    let options = Settings::open(root.path()).snapshot().preferences.view_options;
    assert!(!options.remote_previews, "icons chosen in 2.0.18 stay");
}

/// Ported from `v2.0.0:desktop/tests/test_v05.py::SettingsWindowsTests::test_network_interval_whitelist`
/// parity: SET-016
#[test]
fn a_network_interval_outside_the_whitelist_is_not_saved() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"networkInterval": 30}));
    save_preferences(&mut store, &json!({"networkInterval": 1}));
    assert_eq!(store.snapshot().preferences.network_interval, 30);
}

/// The view starts as details, is saved, and ignores unknown values.
///
/// parity: VIEW-007
#[test]
fn the_view_is_details_grid_or_left_as_it_was() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.view, View::Details);
    save_preferences(&mut store, &json!({"view": "grid"}));
    save_preferences(&mut store, &json!({"view": "tiles"}));
    assert_eq!(store.snapshot().preferences.view, View::Grid);
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reopened.view, View::Grid);
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_layout_persists`
/// parity: SIDE-023, VIEW-028
#[test]
fn sidebar_and_column_widths_persist() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(
        &mut store,
        &json!({"sidebarWidth": 333, "columnWidths": {"name": 460, "size": 100}}),
    );
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.sidebar_width, Some(333));
    let columns = serde_json::to_value(reread.column_widths).unwrap();
    assert_eq!(columns, json!({"name": 460, "size": 100}));
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_sidebar_width_bounds`
/// parity: SIDE-023
#[test]
fn sidebar_widths_out_of_bounds_are_ignored() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let rejected = [
        json!(-1),
        json!(139),
        json!(561),
        json!(null),
        json!(true),
        json!("350"),
    ];
    for value in rejected {
        save_preferences(&mut store, &json!({"sidebarWidth": value}));
        assert_eq!(store.snapshot().preferences.sidebar_width, None, "{value}");
    }
    let not_a_number = PreferencesUpdate {
        sidebar_width: Some(f64::NAN),
        ..PreferencesUpdate::default()
    };
    store.update_preferences(&not_a_number).unwrap();
    assert_eq!(store.snapshot().preferences.sidebar_width, None);
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_width_rounding`
/// parity: SIDE-023, VIEW-028
#[test]
fn sidebar_widths_are_rounded_when_saved() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"sidebarWidth": 280.4}));
    assert_eq!(store.snapshot().preferences.sidebar_width, Some(280));
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_columns_whitelist`
/// parity: VIEW-028, SAFE-018
#[test]
fn only_known_in_range_column_widths_are_saved() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let update = json!({"columnWidths": {"name": 150, "css": "url(bad)", "size": 99999, "type": true}});
    save_preferences(&mut store, &update);
    let columns = serde_json::to_value(store.snapshot().preferences.column_widths).unwrap();
    assert_eq!(columns, json!({"name": 150}));
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_column_reset`
/// parity: VIEW-028
#[test]
fn an_empty_column_widths_object_resets_every_column() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"columnWidths": {"name": 700}}));
    save_preferences(&mut store, &json!({"columnWidths": {}}));
    let columns = serde_json::to_value(store.snapshot().preferences.column_widths).unwrap();
    assert_eq!(columns, json!({}));
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_other_preferences_retained`
/// parity: SET-014, SIDE-023
#[test]
fn changing_the_sidebar_width_keeps_other_preferences() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"theme": "dark", "contextMenu": "win11"}));
    save_preferences(&mut store, &json!({"sidebarWidth": 300}));
    let current = store.snapshot().preferences;
    assert_eq!(
        (current.theme, current.context_menu),
        (Theme::Dark, ContextMenu::Win11)
    );
}

/// Ported from `v2.0.0:desktop/tests/test_v06.py::PrefTests::test_partial_window_updates_do_not_remove_other_preferences`
/// parity: SET-014, VIEW-028
#[test]
fn partial_window_updates_do_not_remove_other_preferences() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let mut other = Settings::open(root.path());
    save_preferences(&mut store, &json!({"sidebarWidth": 270}));
    save_preferences(&mut other, &json!({"columnWidths": {"modified": 200}}));
    let merged = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(merged.sidebar_width, Some(270));
    assert_eq!(merged.column_widths.unwrap().get(Column::Modified), Some(200));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::TextPreferenceTests::test_default_round_trip`
/// parity: VIEW-045
#[test]
fn text_size_defaults_to_100_and_persists() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.text_size, 100);
    save_preferences(&mut store, &json!({"textSize": 150}));
    assert_eq!(Settings::open(root.path()).snapshot().preferences.text_size, 150);
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::TextPreferenceTests::test_invalid_values_ignored`
/// parity: VIEW-045
#[test]
fn invalid_text_sizes_are_ignored() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"textSize": 125}));
    let rejected = [
        json!(true),
        json!(false),
        json!("150"),
        json!(150.0),
        json!(0),
        json!(201),
        json!(-1),
        json!(10000),
        json!(101),
        json!(null),
        json!({}),
    ];
    for value in rejected {
        save_preferences(&mut store, &json!({"textSize": value}));
        assert_eq!(store.snapshot().preferences.text_size, 125, "{value}");
    }
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::TextPreferenceTests::test_all_sizes`
/// parity: VIEW-045
#[test]
fn every_offered_text_size_is_saved() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    for size in TEXT_SIZES {
        let saved = save_preferences(&mut store, &json!({"textSize": size}));
        assert_eq!(saved.text_size, size);
    }
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::TextPreferenceTests::test_preserves_other_settings`
/// parity: VIEW-045
#[test]
fn changing_the_text_size_keeps_other_preferences() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(
        &mut store,
        &json!({"theme": "dark", "sidebarWidth": 310, "showHidden": true}),
    );
    save_preferences(&mut store, &json!({"textSize": 150}));
    let current = store.snapshot().preferences;
    assert_eq!(current.theme, Theme::Dark);
    assert_eq!(current.sidebar_width, Some(310));
    assert!(current.show_hidden);
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::TextPreferenceTests::test_multiple_instances_merge`
/// parity: VIEW-045, SET-014
#[test]
fn text_size_changes_from_two_windows_merge() {
    let root = temporary_folder();
    let mut first = Settings::open(root.path());
    let mut second = Settings::open(root.path());
    save_preferences(&mut first, &json!({"textSize": 175}));
    save_preferences(&mut second, &json!({"theme": "dark"}));
    let merged = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(merged.text_size, 175);
    assert_eq!(merged.theme, Theme::Dark);
}

/// parity: SIDE-022
#[test]
fn sections_and_places_hidden_from_two_windows_merge() {
    let root = temporary_folder();
    let mut first = Settings::open(root.path());
    let mut second = Settings::open(root.path());
    first.set_section_hidden("network", true).expect("hidden");
    second.set_section_hidden("drives", true).expect("hidden");
    first.set_section_hidden("drives", false).expect("shown");
    first.set_place_hidden("trash:///", true).expect("hidden");
    second.set_place_hidden("recent:///", true).expect("hidden");
    first.set_place_hidden("trash:///", false).expect("shown");
    let merged = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(merged.hidden_sidebar_sections, ["network"]);
    assert_eq!(merged.hidden_sidebar_places, ["recent:///"]);
}

/// ZIPs open like folders, as in Windows Explorer, until the user chooses
/// the window, which is then stored; an unknown value changes nothing.
///
/// parity: ARC-026
#[test]
fn zip_opening_is_the_folder_until_the_window_is_chosen() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.zip_opening, ZipOpening::Folder);
    save_preferences(&mut store, &json!({"zipOpening": "window"}));
    save_preferences(&mut store, &json!({"zipOpening": "popup"}));
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reopened.zip_opening, ZipOpening::Window);
    save_preferences(&mut store, &json!({"zipOpening": "folder"}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(!file.contains("zipOpening"), "the folder is not stored");
}

/// Compress to asks for no password, as in Windows, until the user turns
/// the question on, which is then stored; turned off again, nothing is
/// stored.
#[test]
fn archive_password_is_asked_only_once_turned_on() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(!store.snapshot().preferences.ask_archive_password);
    save_preferences(&mut store, &json!({"askArchivePassword": true}));
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert!(reopened.ask_archive_password);
    save_preferences(&mut store, &json!({"askArchivePassword": false}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(!file.contains("askArchivePassword"), "the default is not stored");
}

/// Compress to opens Windows' submenu until the user chooses the Create
/// archive dialog, which is then stored.
#[test]
fn compress_to_opens_the_submenu_until_the_dialog_is_chosen() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(!store.snapshot().preferences.compress_to_opens_dialog);
    save_preferences(&mut store, &json!({"compressToOpensDialog": true}));
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert!(reopened.compress_to_opens_dialog);
    save_preferences(&mut store, &json!({"compressToOpensDialog": false}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(
        !file.contains("compressToOpensDialog"),
        "the default is not stored"
    );
}

/// The compact menu's strip sits on the pointer's side until the user
/// chooses the top or the bottom, which is then stored; an unknown value
/// changes nothing, and the pointer's side is not stored.
///
/// parity: CMD-008
#[test]
fn the_strip_position_is_the_pointers_side_until_chosen() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(
        store.snapshot().preferences.strip_position,
        StripPosition::Pointer
    );
    save_preferences(&mut store, &json!({"menuStripPosition": "bottom"}));
    save_preferences(&mut store, &json!({"menuStripPosition": "left"}));
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reopened.strip_position, StripPosition::Bottom);
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(file.contains("\"menuStripPosition\": \"bottom\""), "{file}");
    save_preferences(&mut store, &json!({"menuStripPosition": "pointer"}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(
        !file.contains("menuStripPosition"),
        "the pointer's side is not stored"
    );
    assert!(StripPosition::Pointer.at_bottom(true));
    assert!(!StripPosition::Pointer.at_bottom(false));
    assert!(!StripPosition::Top.at_bottom(true));
    assert!(StripPosition::Bottom.at_bottom(false));
}

/// Apply to all folders gives Downloads the applied Group by too: the
/// Group by kept for Downloads apart from the shared style would
/// otherwise outlive the change, so Downloads stayed grouped by date.
/// parity: VIEW-020, VIEW-022
#[test]
fn apply_to_all_folders_gives_downloads_the_applied_group_by() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    store
        .update_preferences(&PreferencesUpdate {
            downloads_group_by: Some(GroupBy::Type),
            ..PreferencesUpdate::default()
        })
        .unwrap();
    let mut applied = ViewProperties::default();
    applied.set_grouping(GroupBy::None);

    let saved = store.remember_view("", applied, ViewScope::AllFolders).unwrap();

    let downloads = "file:///home/someone/Downloads";
    assert_eq!(saved.downloads_group_by, Some(GroupBy::None));
    assert_eq!(
        saved.view_in(downloads, Some(downloads)).grouping(),
        GroupBy::None
    );
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.downloads_group_by, Some(GroupBy::None), "saved to disk");
}

/// This PC keeps a style of its own, as Network does, whether or not
/// each folder keeps one: Windows 11 opens it in Tiles grouped and sorted
/// by Type,
/// and a view chosen there stays there and nowhere else.
/// parity: VIEW-020, VIEW-022
#[test]
fn this_pc_starts_in_tiles_grouped_by_type_and_keeps_its_own_style() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    store
        .update_preferences(&PreferencesUpdate {
            per_folder_views: Some(false),
            ..PreferencesUpdate::default()
        })
        .unwrap();
    let pc = crate::location::PC_URI;

    let first = store.snapshot().preferences.view_in(pc, None);
    assert_eq!((first.mode.as_str(), first.grouping()), ("tiles", GroupBy::Type));
    assert_eq!(
        (first.sort.as_str(), first.descending),
        ("type", false),
        "sorted by type"
    );
    let network = store
        .snapshot()
        .preferences
        .view_in(crate::location::NETWORK_URI, None);
    assert_eq!(network.sort, "name", "Network keeps its sort");

    let mut chosen = first.clone();
    chosen.mode = "content".to_owned();
    chosen.set_grouping(GroupBy::None);
    let saved = store.remember_view(pc, chosen, ViewScope::Folder).unwrap();
    assert!(!saved.per_folder_views, "one style for all folders");
    let shown = saved.view_in(pc, None);
    assert_eq!(
        (shown.mode.as_str(), shown.grouping()),
        ("content", GroupBy::None)
    );
    let folder = saved.view_in("file:///home/someone/Projects", None);
    assert_ne!(folder.mode, "content", "the folders keep the shared style");
}

/// Reset folders forgets the Group by chosen in Downloads too, so
/// Downloads is grouped by date again, as it is by default.
/// parity: VIEW-020, VIEW-022
#[test]
fn reset_folders_forgets_the_group_by_chosen_in_downloads() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    store
        .update_preferences(&PreferencesUpdate {
            downloads_group_by: Some(GroupBy::None),
            ..PreferencesUpdate::default()
        })
        .unwrap();

    let reset = store.reset_folder_views().unwrap();

    let downloads = "file:///home/someone/Downloads";
    assert_eq!(reset.downloads_group_by, None);
    assert_eq!(
        reset.view_in(downloads, Some(downloads)).grouping(),
        GroupBy::Modified
    );
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.downloads_group_by, None, "saved to disk");
}

/// Views saved before Folder Options replaced the display style dialog
/// still load: a folder saved "and its subfolders" still reaches below it,
/// and the dropped "hidden items last" is ignored. Saving another change
/// keeps them.
/// parity: VIEW-020
#[test]
fn views_saved_by_the_old_display_style_dialog_still_load() {
    let root = temporary_folder();
    let saved = json!({"preferences": {
        "view": "grid",
        "perFolderViews": true,
        "showHidden": false,
        "viewDefaults": {"mode": "icons", "sort": "type", "hiddenLast": true, "showHidden": true},
        "folderViews": [
            {"uri": "file:///home/someone/Projects", "mode": "details", "sort": "size",
             "hiddenLast": true, "subfolders": true, "showHidden": true, "showPreviews": false},
            {"uri": "file:///home/someone/Music", "mode": "compact", "sort": "modified"}
        ]
    }});
    std::fs::write(root.path().join("settings.json"), saved.to_string()).unwrap();

    let mut store = Settings::open(root.path());
    assert!(store.warning().is_none());
    let preferences = store.snapshot().preferences;
    assert_eq!(preferences.folder_views.len(), 2);
    assert_eq!(
        preferences.view_for("file:///home/someone/Projects/site").sort,
        "size"
    );
    assert_eq!(preferences.view_for("file:///home/someone/Music").mode, "compact");
    assert_eq!(
        preferences.view_for("file:///home/someone/Pictures").mode,
        "icons"
    );
    assert!(
        !preferences.show_hidden,
        "hidden files are one setting, not a folder's"
    );
    assert!(preferences.view_options.show_previews, "and so are thumbnails");
    let style = serde_json::to_value(preferences.view_for("file:///home/someone/Projects")).unwrap();
    assert!(style.get("showHidden").is_none() && style.get("showPreviews").is_none());

    save_preferences(&mut store, &json!({"theme": "dark"}));
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.folder_views, preferences.folder_views);
    assert!(reread.folder_views[0].subfolders.is_some());
    assert_eq!(reread.view_for("file:///home/someone/Projects/site").sort, "size");
}

/// Window titles always take Windows' hyphen (`Documents - OpenXplorer`),
/// so the separator is no longer a setting: a `hyphenInWindowTitles` that
/// a test build stored is ignored on load and dropped by the next save.
/// parity: LOOK-033
#[test]
fn the_retired_title_hyphen_setting_is_ignored() {
    let root = temporary_folder();
    let saved = json!({"preferences": {"showHidden": true, "hyphenInWindowTitles": true}});
    std::fs::write(root.path().join("settings.json"), saved.to_string()).unwrap();

    let mut store = Settings::open(root.path());
    assert!(store.warning().is_none());
    assert!(
        store.snapshot().preferences.show_hidden,
        "the other settings load"
    );

    save_preferences(&mut store, &json!({"showHidden": false}));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.path().join("settings.json")).unwrap()).unwrap();
    assert!(
        written["preferences"].get("hyphenInWindowTitles").is_none(),
        "{written}"
    );
}

/// Reset Folders shows every folder in the default view, Details by name,
/// even when the view the Python app reads was saved as icons; whether
/// hidden files show is not a view of a folder and stays, as in Windows.
/// parity: VIEW-020
#[test]
fn reset_folders_shows_details_by_name_again() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(
        &mut store,
        &json!({"view": "grid", "showHidden": true, "perFolderViews": true}),
    );
    store
        .remember_view(
            "",
            ViewProperties {
                mode: "icons".to_owned(),
                sort: "size".to_owned(),
                ..ViewProperties::default()
            },
            ViewScope::AllFolders,
        )
        .unwrap();

    let reset = store.reset_folder_views().unwrap();

    let style = reset.view_for("file:///home/someone/Pictures");
    assert_eq!(style.mode, "details");
    assert_eq!(style.sort, "name");
    assert!(reset.show_hidden, "hidden files stay as they were");
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.view_for("file:///home/someone/Pictures").mode, "details");
}

/// "Remember each folder's view settings" is on unless the user turned it
/// off, as in Windows 11: a settings file without the choice gets it on,
/// and turning it off is saved and kept.
/// parity: VIEW-020
#[test]
fn each_folder_remembers_its_view_unless_turned_off() {
    let root = temporary_folder();
    std::fs::write(
        root.path().join("settings.json"),
        r#"{"preferences": {"theme": "dark"}}"#,
    )
    .unwrap();
    let mut store = Settings::open(root.path());
    assert!(store.snapshot().preferences.per_folder_views);
    assert!(Preferences::default().per_folder_views);

    save_preferences(&mut store, &json!({"perFolderViews": false}));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["preferences"]["perFolderViews"], json!(false));
    assert!(
        !Settings::open(root.path())
            .snapshot()
            .preferences
            .per_folder_views
    );

    save_preferences(&mut store, &json!({"perFolderViews": true}));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.path().join("settings.json")).unwrap()).unwrap();
    assert!(
        saved["preferences"].get("perFolderViews").is_none(),
        "on is the default"
    );
    assert!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .per_folder_views
    );
}

/// The settings file the version before Folder Options saved (eece04ab,
/// its own serializer's output) after "Apply to all folders" in the display
/// style dialog with Show previews unticked: the shared view had thumbnails
/// off, the setting did not. After the upgrade thumbnails stay off, also
/// once another change is saved.
/// parity: VIEW-058
#[test]
fn thumbnails_turned_off_for_all_folders_stay_off_after_an_upgrade() {
    let root = temporary_folder();
    let saved = json!({
        "version": 2,
        "pins": [],
        "shares": [],
        "hiddenQuick": [],
        "quickOrder": [],
        "recent": [],
        "preferences": {
            "theme": "dark",
            "view": "details",
            "details": true,
            "showHidden": false,
            "autoIndex": true,
            "contextMenu": "win10",
            "networkInterval": 60,
            "textSize": 100,
            "viewDefaults": {
                "mode": "icons",
                "iconSize": 56,
                "sort": "name",
                "descending": false,
                "groups": false,
                "foldersFirst": true,
                "showHidden": false,
                "hiddenLast": false,
                "showPreviews": false,
                "detailsColumns": ["modified", "type", "size"]
            },
            "downloadsGroupBy": "none"
        }
    });
    std::fs::write(root.path().join("settings.json"), saved.to_string()).unwrap();

    let mut store = Settings::open(root.path());
    assert!(store.warning().is_none());
    assert!(
        !store.snapshot().preferences.view_options.show_previews,
        "thumbnails off"
    );

    save_preferences(&mut store, &json!({"theme": "light"}));
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert!(!reread.view_options.show_previews, "and still off after a save");
}

/// Turning thumbnails off or on, as Folder Options' "Always show icons,
/// never thumbnails" does with the whole view options, keeps the columns
/// Apply to Folders gave every folder: only a change of the columns
/// themselves reaches the shared view.
/// parity: VIEW-020, VIEW-058
#[test]
fn a_thumbnail_toggle_keeps_the_applied_columns() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let applied = ViewProperties {
        details_columns: Some(vec!["size".to_owned(), "owner".to_owned()]),
        ..ViewProperties::default()
    };
    store.remember_view("", applied, ViewScope::AllFolders).unwrap();
    let mut options = store.snapshot().preferences.view_options;
    options.show_previews = false;

    let saved = store
        .update_preferences(&PreferencesUpdate {
            view_options: Some(options.clone()),
            ..PreferencesUpdate::default()
        })
        .unwrap();

    let columns = vec!["size".to_owned(), "owner".to_owned()];
    assert_eq!(
        saved.view_for("file:///home/someone/Pictures").details_columns,
        Some(columns)
    );
    options.details_columns = vec!["type".to_owned()];
    let saved = store
        .update_preferences(&PreferencesUpdate {
            view_options: Some(options),
            ..PreferencesUpdate::default()
        })
        .unwrap();
    assert_eq!(
        saved.view_for("file:///home/someone/Pictures").details_columns,
        Some(vec!["type".to_owned()]),
        "choosing the columns in Settings still reaches the shared view"
    );
}

/// Optimizing Downloads on the Customize tab changes its view but keeps
/// the Group by date modified it shows until the user chooses another.
/// parity: PROP-036
#[test]
fn a_template_keeps_downloads_grouped_by_date() {
    const DOWNLOADS: &str = "file:///home/someone/Downloads";
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    save_preferences(&mut store, &json!({"perFolderViews": true}));

    let saved = store
        .customize_folder(DOWNLOADS, Some(DOWNLOADS), FolderTemplate::Pictures, false)
        .unwrap();

    let style = saved.view_in(DOWNLOADS, Some(DOWNLOADS));
    assert_eq!(style.mode, "icons");
    assert_eq!(style.grouping(), GroupBy::Modified);
}

/// The command bar's Update button shows until the user turns it off in
/// Settings › About; only the choice to hide it is stored, so a file
/// that saved `showUpdateButton: true` reads as the default and drops
/// the key on its next save.
///
/// parity: UPD-001
#[test]
fn the_command_bar_update_button_shows_until_turned_off() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(store.snapshot().preferences.show_update_button);
    save_preferences(&mut store, &json!({"showUpdateButton": false}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(file.contains("\"showUpdateButton\": false"), "{file}");
    let reopened = Settings::open(root.path()).snapshot().preferences;
    assert!(!reopened.show_update_button);
    save_preferences(&mut store, &json!({"showUpdateButton": true}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).expect("saved");
    assert!(!file.contains("showUpdateButton"), "shown is not stored");
    assert!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .show_update_button
    );
}

/// "Shift+F10 opens the classic menu" is off as it comes, so Shift+F10
/// opens the right-click menu as in Windows 11; turned on, it is saved
/// and read back, and stored only while on.
/// parity: CMD-013
#[test]
fn the_shift_f10_classic_menu_choice_is_off_and_saved_only_when_on() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(!store.snapshot().preferences.shift_f10_classic, "off as it comes");

    save_preferences(&mut store, &json!({"shiftF10Classic": true}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(file.contains("\"shiftF10Classic\": true"), "{file}");
    assert!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .shift_f10_classic
    );

    save_preferences(&mut store, &json!({"shiftF10Classic": false}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(!file.contains("shiftF10Classic"), "{file}");
    assert!(
        !Settings::open(root.path())
            .snapshot()
            .preferences
            .shift_f10_classic
    );
}

/// "F6 moves like Windows" is off as it comes, so F6 keeps the app's own
/// cycle through the address bar, search box and command bar too;
/// turned on, it is saved and read back, and stored only while on.
/// parity: ACC-015
#[test]
fn the_f6_like_windows_choice_is_off_and_saved_only_when_on() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(!store.snapshot().preferences.f6_like_windows, "off as it comes");

    save_preferences(&mut store, &json!({"f6LikeWindows": true}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(file.contains("\"f6LikeWindows\": true"), "{file}");
    assert!(Settings::open(root.path()).snapshot().preferences.f6_like_windows);

    save_preferences(&mut store, &json!({"f6LikeWindows": false}));
    let file = std::fs::read_to_string(root.path().join("settings.json")).unwrap();
    assert!(!file.contains("f6LikeWindows"), "{file}");
    assert!(!Settings::open(root.path()).snapshot().preferences.f6_like_windows);
}

/// A favorite is matched by its canonical form, so the address GIO gives a
/// file (with `(`, `!` or a remote user name) adds it once and removes it
/// again, and is known as a favorite (HOME-014).
///
/// parity: HOME-014
#[test]
fn a_favorite_is_added_and_removed_by_its_gio_address() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let shown = PreferencesUpdate {
        home_quick_access: Some(true),
        ..PreferencesUpdate::default()
    };
    store.update_preferences(&shown).expect("Home shows Favorites");
    let local = "file:///home/ana/Notes%20(1)!.txt";
    let remote = "sftp://ana@build/srv/plan.txt";
    let canonical = favorite_key(local).expect("a local file");
    assert_eq!(favorite_key(remote).as_deref(), Some("sftp://build/srv/plan.txt"));

    store.set_favorite(local, true).expect("added");
    store.set_favorite(local, true).expect("added again");
    store.set_favorite(remote, true).expect("added");
    let preferences = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(
        preferences.favorites,
        [canonical.clone(), "sftp://build/srv/plan.txt".to_owned()]
    );
    assert!(preferences.is_favorite(local));
    assert!(preferences.is_favorite(&canonical));
    assert!(preferences.is_favorite("sftp://build/srv/plan.txt"));
    assert!(!preferences.is_favorite("file:///home/ana/Other.txt"));

    store.set_favorite(local, false).expect("removed");
    store.set_favorite(remote, false).expect("removed");
    assert!(Settings::open(root.path())
        .snapshot()
        .preferences
        .favorites
        .is_empty());
}

/// Favorites change whatever Home shows, as Windows 11's Add to
/// Favorites always pins to Home's Favorites: a file added while Home
/// shows the home folder is listed once "Open Quick access on Home" is
/// turned on, and a later window's change keeps the others (HOME-014).
///
/// parity: HOME-014
#[test]
fn favorites_change_whatever_home_shows() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    let notes = "file:///home/ana/Notes.txt";
    let plan = "file:///home/ana/Plan.txt";
    store.set_favorite(notes, true).expect("added while off");
    let preferences = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(preferences.favorites, [notes]);
    assert!(!preferences.home_quick_access, "the option stays as it was");

    store.set_favorite(plan, true).expect("added");
    store.set_favorite(notes, false).expect("removed");
    let preferences = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(preferences.favorites, [plan]);
    assert!(!preferences.home_quick_access);
}

/// A renamed favorite, or a favorite inside a renamed folder, keeps its
/// place in Favorites under its new address; the others stay as they are
/// (HOME-036).
///
/// parity: HOME-036
#[test]
fn a_renamed_favorite_keeps_its_place_under_its_new_name() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    store
        .update_preferences(&PreferencesUpdate {
            home_quick_access: Some(true),
            ..PreferencesUpdate::default()
        })
        .expect("on");
    let notes = "file:///home/ana/Notes.txt";
    let plan = "file:///home/ana/Work/Plan.txt";
    let photo = "file:///home/ana/Work%20old/Beach.jpg";
    for favorite in [notes, plan, photo] {
        store.set_favorite(favorite, true).expect("added");
    }

    store
        .move_favorites(notes, "file:///home/ana/Notes%20(final).txt")
        .expect("renamed");
    store
        .move_favorites("file:///home/ana/Work", "file:///home/ana/Projects")
        .expect("folder renamed");
    store
        .move_favorites("file:///home/ana/Unrelated.txt", "file:///home/ana/Other.txt")
        .expect("nothing to follow");

    let preferences = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(
        preferences.favorites,
        [
            favorite_key("file:///home/ana/Notes%20(final).txt").unwrap(),
            "file:///home/ana/Projects/Plan.txt".to_owned(),
            photo.to_owned(),
        ]
    );
}

/// Running installed apps' launchers on open is off until chosen, as
/// OPEN-007 keeps opening from running anything, and is saved once on.
///
/// parity: OPEN-029
#[test]
fn running_installed_launchers_is_off_until_chosen() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert!(!store.snapshot().preferences.run_installed_launchers);
    save_preferences(&mut store, &json!({"runInstalledLaunchers": true}));
    assert!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .run_installed_launchers
    );
}

/// The details pane's preview height, once the divider under the preview
/// was moved, is kept within 96 to 640 pixels as `detailsPreviewHeight`;
/// until then nothing is stored. `null` clears it, as a double-click on
/// the divider asks, and so does the "Sidebar and column widths" reset.
///
/// parity: PROP-040
#[test]
fn the_details_preview_height_persists_within_bounds_and_clears() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.details_preview_height, None);
    for value in [json!(95), json!(641), json!("300"), json!(true)] {
        save_preferences(&mut store, &json!({"detailsPreviewHeight": value}));
        assert_eq!(
            store.snapshot().preferences.details_preview_height,
            None,
            "{value}"
        );
    }
    for (value, kept) in [(json!(96), 96), (json!(640), 640), (json!(300.4), 300)] {
        save_preferences(&mut store, &json!({"detailsPreviewHeight": value}));
        assert_eq!(
            Settings::open(root.path())
                .snapshot()
                .preferences
                .details_preview_height,
            Some(kept),
            "{value}"
        );
    }
    // A value out of range leaves the kept one alone; null clears it.
    save_preferences(&mut store, &json!({"detailsPreviewHeight": 9000}));
    assert_eq!(store.snapshot().preferences.details_preview_height, Some(300));
    save_preferences(&mut store, &json!({"detailsPreviewHeight": null}));
    assert_eq!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .details_preview_height,
        None
    );
    // The layout reset clears it with the sidebar and column widths.
    save_preferences(&mut store, &json!({"detailsPreviewHeight": 250}));
    let mut reset = PreferencesUpdate::default();
    reset.reset_layout(210.0);
    assert_eq!(reset.sidebar_width, Some(210.0));
    assert_eq!(reset.column_widths, Some(Vec::new()));
    assert_eq!(reset.details_preview_height, Some(None));
    let mut preferences = store.snapshot().preferences;
    assert_eq!(preferences.details_preview_height, Some(250));
    preferences.apply(&reset);
    assert_eq!(preferences.details_preview_height, None);
    assert_eq!(preferences.sidebar_width, Some(210));
}

/// The search box's width, once the divider between it and the address
/// bar was dragged, is kept within 173 to 1200 pixels, as `searchBoxWidth`;
/// until then nothing is stored and the window uses Windows' default.
///
/// parity: LOOK-012
#[test]
fn the_search_box_width_persists_within_bounds() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.search_box_width, None);
    for value in [json!(172), json!(1201), json!(null), json!("400"), json!(true)] {
        save_preferences(&mut store, &json!({"searchBoxWidth": value}));
        assert_eq!(store.snapshot().preferences.search_box_width, None, "{value}");
    }
    save_preferences(&mut store, &json!({"searchBoxWidth": 420.4}));
    let reread = Settings::open(root.path()).snapshot().preferences;
    assert_eq!(reread.search_box_width, Some(420));
}

/// The details and Preview panes' width, once the pane's edge was moved,
/// is kept within 180 to 1600 pixels as `detailsPaneWidth`; until then
/// nothing is stored. `null` clears it, as a double-click on the edge
/// asks, and so does the "Sidebar and column widths" reset.
///
/// parity: PROP-041
#[test]
fn the_details_pane_width_persists_within_bounds_and_clears() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    assert_eq!(store.snapshot().preferences.details_pane_width, None);
    for value in [json!(179), json!(1601), json!("400"), json!(true)] {
        save_preferences(&mut store, &json!({"detailsPaneWidth": value}));
        assert_eq!(store.snapshot().preferences.details_pane_width, None, "{value}");
    }
    for (value, kept) in [(json!(180), 180), (json!(1600), 1600), (json!(400.4), 400)] {
        save_preferences(&mut store, &json!({"detailsPaneWidth": value}));
        assert_eq!(
            Settings::open(root.path())
                .snapshot()
                .preferences
                .details_pane_width,
            Some(kept),
            "{value}"
        );
    }
    // A value out of range leaves the kept one alone; null clears it.
    save_preferences(&mut store, &json!({"detailsPaneWidth": 9000}));
    assert_eq!(store.snapshot().preferences.details_pane_width, Some(400));
    save_preferences(&mut store, &json!({"detailsPaneWidth": null}));
    assert_eq!(
        Settings::open(root.path())
            .snapshot()
            .preferences
            .details_pane_width,
        None
    );
    // The layout reset clears it with the sidebar and column widths.
    save_preferences(&mut store, &json!({"detailsPaneWidth": 500}));
    let mut reset = PreferencesUpdate::default();
    reset.reset_layout(210.0);
    assert_eq!(reset.details_pane_width, Some(None));
    let mut preferences = store.snapshot().preferences;
    assert_eq!(preferences.details_pane_width, Some(500));
    preferences.apply(&reset);
    assert_eq!(preferences.details_pane_width, None);
}

/// 最近文件和最近位置即使在全局共享视图模式下也保持独立样式，默认按访问时间倒序且不分组、不文件夹优先；
/// 视图模式仍沿用用户的常规设置，手动切换排序后仅保存于该位置本身，不污染普通文件夹。
#[test]
fn recent_places_default_to_accessed_descending_even_with_shared_view() {
    let root = temporary_folder();
    let mut store = Settings::open(root.path());
    store
        .update_preferences(&PreferencesUpdate {
            per_folder_views: Some(false),
            view: Some(View::Grid),
            view_defaults: Some(ViewProperties {
                mode: "icons".to_owned(),
                sort: "name".to_owned(),
                descending: false,
                folders_first: true,
                ..ViewProperties::default()
            }),
            ..PreferencesUpdate::default()
        })
        .unwrap();

    for place in [crate::location::RECENT_URI, crate::location::RECENT_LOCATIONS_URI] {
        let style = store.snapshot().preferences.view_in(place, None);
        assert_eq!(style.mode, "icons", "{place}");
        assert_eq!(style.grouping(), GroupBy::None, "{place}");
        assert_eq!(style.sort, "accessed", "{place}");
        assert!(style.descending, "{place}");
        assert!(!style.folders_first, "{place}");
    }

    let mut custom = store
        .snapshot()
        .preferences
        .view_in(crate::location::RECENT_URI, None);
    custom.sort = "name".to_owned();
    custom.descending = false;
    let saved = store
        .remember_view(crate::location::RECENT_URI, custom, ViewScope::Folder)
        .unwrap();
    let recent = saved.view_in(crate::location::RECENT_URI, None);
    assert_eq!((recent.sort.as_str(), recent.descending), ("name", false));
    let folder = saved.view_in("file:///home/someone/Projects", None);
    assert_eq!((folder.sort.as_str(), folder.descending), ("name", false));
    assert!(folder.folders_first);
}
