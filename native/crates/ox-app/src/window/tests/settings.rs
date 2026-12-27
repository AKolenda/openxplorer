// SPDX-License-Identifier: AGPL-3.0-only
//! Settings as a location of the window: opening it, what stays around
//! it, moving through its views and leaving it, and the layout reset it
//! offers every window.
//!
//! The page itself is tested in `settings_page::tests`.

use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::{Column, ColumnWidth, PreferencesUpdate, Settings};

use crate::app_context::AppContext;
use crate::folder_view::sorting::SortColumn;
use crate::locations::Page;
use crate::settings_page::{Category, SettingsView};
use crate::test_support::harness::{application, descendants, wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::python::python_preference;
use crate::window::tests::file_ops_support::open_dialog;
use crate::window::window_action::WindowAction;

/// How long a test lets the work a tab switch queues run, such as giving
/// the file list its focus back, before it checks where focus is.
const FOCUS_SETTLE_TIME: Duration = Duration::from_millis(300);

/// A window on the standard fixture, with its folder in the first tab and
/// Settings opened with Ctrl+, in a second.
fn window_with_settings_open() -> (Fixture, TestWindow) {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    (fixture, test)
}

/// The title of the tab in front.
fn active_tab_title(test: &TestWindow) -> String {
    let uri = test.window.current_uri().expect("a tab is in front");
    test.window.imp().locations.borrow().title_for(&uri)
}

/// parity: SET-001, SET-019
#[gtk::test]
fn ctrl_comma_opens_settings_as_a_tab_of_its_own() {
    let (_fixture, test) = window_with_settings_open();

    let keys = application().accels_for_action(&WindowAction::Settings.detailed_name());
    assert_eq!(keys, ["<Control>comma"]);
    assert_eq!(test.window.tab_count(), 2);
    assert_eq!(active_tab_title(&test), "General", "Settings opens at General");
    assert!(test.window.shows_settings());
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));
    let imp = test.window.imp();
    assert!(imp.navigation_row.is_visible(), "the navigation row stays");
    assert!(imp.search_box.is_visible() && imp.search_box.is_sensitive());
    assert!(
        imp.settings_column.is_mapped() && !imp.sidebar.is_mapped(),
        "the column of categories is in the navigation pane's place at once"
    );
    assert!(!imp.folder_area.is_visible(), "Settings is where the files were");
    assert!(!imp.command_bar.is_visible(), "no command bar");
    assert!(!imp.status_bar.is_visible(), "no status bar");
    assert!(
        test.window
            .lookup_action("location")
            .is_some_and(|action| action.is_enabled()),
        "the address can be edited on Settings"
    );
}

/// The labels of the crumbs the address bar shows for the tab in front.
fn crumb_labels(test: &TestWindow) -> Vec<String> {
    let uri = test.window.current_uri().expect("a tab is in front");
    let crumbs = test.window.imp().locations.borrow().breadcrumbs(&uri);
    crumbs.into_iter().map(|crumb| crumb.label).collect()
}

/// The name of the page the Settings page shows.
fn shown_page(page: &crate::settings_page::SettingsPage) -> Option<String> {
    let pages = descendants::<gtk::Stack>(page);
    let shown = pages.iter().find(|stack| stack.has_css_class("settings-pages"));
    shown
        .and_then(gtk::Stack::visible_child_name)
        .map(|name| name.to_string())
}

/// Whether the window's action `name` is enabled.
fn is_enabled(test: &TestWindow, name: &str) -> bool {
    let action = test.window.lookup_action(name);
    action.is_some_and(|action| action.is_enabled())
}

/// Settings is a location like a folder, as Control Panel is in Windows
/// 11's File Explorer: a category is one crumb below Settings, Back and
/// Forward step through the categories visited and then back to the
/// folder shown before. Settings has no page above the categories, so Up
/// is off on a category, as on This PC, and the Settings crumb leads to
/// General.
///
/// parity: SET-001, SET-019
#[gtk::test]
fn back_and_forward_move_through_settings_like_folders() {
    let (fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    let general = SettingsView::Category(Category::General);
    assert_eq!(page.view(), general);
    assert_eq!(crumb_labels(&test), ["Settings", "General"]);
    assert!(!is_enabled(&test, "up"), "nothing above a category");

    // A click on Appearance in the column.
    let appearance = SettingsView::Category(Category::Appearance);
    test.window.settings_column_rows()[1].emit_by_name::<()>("activate", &[]);
    assert_eq!(page.view(), appearance);
    assert_eq!(
        test.window.current_uri().as_deref(),
        Some("ox:settings/appearance")
    );
    assert_eq!(crumb_labels(&test), ["Settings", "Appearance"]);
    assert_eq!(active_tab_title(&test), "Appearance");
    assert!(!is_enabled(&test, "up"));

    test.activate("back", None);
    assert_eq!(page.view(), general);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 2, "in the same tab");
    assert!(test.window.imp().command_bar.is_visible());

    test.activate("forward", None);
    assert!(test.window.shows_settings());
    assert_eq!(page.view(), general);
    test.activate("forward", None);
    assert_eq!(page.view(), appearance);

    // The Settings crumb.
    test.window.navigate("ox:settings").expect("Settings");
    assert_eq!(page.view(), general);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));
}

/// No location stored while Settings had a front page leads to it: in a
/// tab's history, as a saved session keeps it, `ox:settings` is General
/// once it is shown, in the address bar as on the page.
///
/// parity: SET-001, TAB-053
#[gtk::test]
fn a_stored_settings_location_shows_general() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.navigate("ox:settings/about").expect("About");
    {
        let mut session = test.window.imp().session.borrow_mut();
        let tab = session.active_mut().expect("a tab");
        tab.history.replace_current("ox:settings");
        tab.history.push("ox:settings/overview");
    }
    test.window.render_navigation();
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));
    assert_eq!(crumb_labels(&test), ["Settings", "General"]);

    test.activate("back", None);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));
    assert_eq!(
        test.window.imp().settings_page.view(),
        SettingsView::Category(Category::General)
    );
}

/// A page one of a category's rows opens is a location below the
/// category, and the crumbs lead back through both.
///
/// parity: SET-019
#[gtk::test]
fn a_page_a_row_opens_is_a_location_below_its_category() {
    let (_fixture, test) = window_with_settings_open();

    test.window
        .navigate("ox:settings/search/indexed-folders")
        .expect("the Indexed folders page");

    assert_eq!(crumb_labels(&test), ["Settings", "Search", "Indexed folders"]);
    test.activate("up", None);
    assert_eq!(
        test.window.imp().settings_page.view(),
        SettingsView::Category(Category::Search)
    );
}

/// Typing the name of Settings in the address bar opens it in the tab in
/// front, as any other location; a folder's path typed there leaves it
/// for that folder, in the same tab; and so does a place of the
/// navigation pane.
///
/// parity: SET-001, NAV-026
#[gtk::test]
fn settings_typed_in_the_address_bar_opens_in_the_tab_in_front() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    test.window.submit_address("Settings");
    wait_until("Settings", || test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));

    test.window.submit_address("settings / appearance");
    wait_until("Appearance", || {
        test.window.current_uri().as_deref() == Some("ox:settings/appearance")
    });

    test.window.submit_address(&fixture.root().to_string_lossy());
    wait_until("the folder typed on Settings", || {
        test.window.current_uri() == Some(fixture.uri())
    });
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);

    test.window.submit_address("settings:");
    wait_until("Settings by its address", || test.window.shows_settings());
    test.window
        .navigate(&fixture.uri())
        .expect("a place of the navigation pane");
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);
}

/// The address of a page of Settings reads like a folder's path,
/// "Settings/Search/Indexed folders", and is read back in every spelling:
/// any letter case, spaces around a slash as the address read for a
/// while, a slash at the end, the pages' keys, and `ox:settings/...`. A
/// name that is no page there is not a Settings address.
///
/// parity: SET-001, NAV-026
#[gtk::test]
fn a_settings_address_reads_like_a_folders_path() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let shown = |uri: &str| test.window.imp().locations.borrow().display_location(uri);
    assert_eq!(shown("ox:settings/general"), "Settings/General");
    assert_eq!(
        shown("ox:settings/search/indexed-folders"),
        "Settings/Search/Indexed folders"
    );

    let titled = crate::window::BrowserWindow::settings_location_titled;
    let general = Some("ox:settings/general".to_owned());
    let indexed = Some("ox:settings/search/indexed-folders".to_owned());
    for typed in [
        "Settings",
        "settings",
        " SETTINGS/ ",
        "Settings/General",
        "settings / general/",
    ] {
        assert_eq!(titled(typed), general, "{typed}");
    }
    for typed in [
        "Settings/Search/Indexed folders",
        "settings/SEARCH/indexed FOLDERS/",
        "Settings / Search / Indexed folders",
        "settings/search/indexed-folders",
    ] {
        assert_eq!(titled(typed), indexed, "{typed}");
    }
    assert_eq!(
        titled("Settings/Files & folders"),
        Some("ox:settings/files".to_owned())
    );
    for typed in [
        "Settings/Nope",
        "Settings//General",
        "Settings/General/Indexed folders",
        "Documents/General",
        "",
    ] {
        assert_eq!(titled(typed), None, "{typed}");
    }
    for typed in ["ox:settings/search/", "OX:Settings/Search", "ox:settings/search"] {
        assert_eq!(
            test.window.resolve_address(typed).ok().as_deref(),
            Some("ox:settings/search"),
            "{typed}"
        );
    }

    // What the completions offer below Settings and below a category.
    let below = |folder: &str| crate::window::BrowserWindow::settings_pages_below(folder);
    let categories = below("ox:settings");
    assert_eq!(categories.len(), Category::ALL.len());
    assert_eq!(categories[0], ("General".to_owned(), false));
    assert!(categories.contains(&("Search".to_owned(), true)));
    assert_eq!(
        below("ox:settings/search"),
        [("Indexed folders".to_owned(), false)]
    );
    assert!(below("ox:settings/general").is_empty());
}

/// A split tab taken to Settings shows the one Settings page in place of
/// both panes, and Back shows both panes again: Settings is never a pane
/// of its own.
///
/// parity: SET-001
#[gtk::test]
fn settings_in_a_split_tab_takes_the_place_of_both_panes() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.split_tab(None).expect("a second pane");
    let imp = test.window.imp();
    assert!(imp.end_pane_column.is_visible(), "the tab is split");

    test.window.navigate("settings:").expect("Settings");
    assert!(test.window.shows_settings());
    assert!(!imp.folder_area.is_visible());
    test.window
        .split_tab(Some("settings:"))
        .expect("no pane for Settings");
    assert_eq!(test.window.tab_count(), 1);

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    assert!(!test.window.shows_settings());
    assert!(imp.end_pane_column.is_visible(), "both panes are back");
}

/// The column of categories is in the navigation pane's slot whenever
/// the tab is at Settings, from the moment it opens, at the pane's width:
/// the nine categories, the one shown marked. A click or Enter opens an
/// entry and changes nothing but the page; the navigation pane is back,
/// as it was, with the folder. The column shows also while the
/// navigation pane itself is hidden.
///
/// parity: SET-001, SET-003, SET-019
#[gtk::test]
fn a_column_of_categories_is_always_beside_settings() {
    let (fixture, test) = window_with_settings_open();
    let imp = test.window.imp();
    let width = imp.workspace.position();
    assert!(imp.side_slot.is_visible());
    assert!(imp.settings_column.is_mapped() && !imp.sidebar.is_mapped());
    let rows = test.window.settings_column_rows();
    let names: Vec<String> = rows
        .iter()
        .flat_map(descendants::<gtk::Label>)
        .map(|label| label.text().to_string())
        .collect();
    let titles: Vec<&str> = Category::ALL.iter().map(|category| category.title()).collect();
    assert_eq!(names, titles);
    let marked = || -> Vec<usize> {
        (0..rows.len())
            .filter(|at| rows[*at].has_css_class("current"))
            .collect()
    };
    assert_eq!(marked(), [0], "General is marked as Settings opens");

    rows[3].emit_by_name::<()>("activate", &[]);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/files"));
    assert_eq!(marked(), [3]);
    assert!(imp.settings_column.is_mapped());
    assert_eq!(imp.workspace.position(), width, "at the pane's width");

    // A page a row opens keeps its category marked; a search keeps the
    // column.
    test.window
        .navigate("ox:settings/search/indexed-folders")
        .expect("Indexed folders");
    assert_eq!(marked(), [6]);
    test.window.search_settings("zoom");
    assert!(imp.settings_column.is_mapped());
    test.window.search_settings("");

    test.window.navigate(&fixture.uri()).expect("the folder");
    assert!(imp.sidebar.is_mapped(), "the navigation pane is back");
    assert_eq!(imp.workspace.position(), width);

    // With the navigation pane hidden, Settings still has its column.
    test.window.show_sidebar(false);
    assert!(!imp.side_slot.is_visible());
    test.activate("back", None);
    assert!(test.window.shows_settings());
    assert!(imp.settings_column.is_mapped());
    test.activate("forward", None);
    assert!(!imp.side_slot.is_visible(), "the pane stays hidden for folders");
}

/// The hint that the settings search moved to the search box shows the
/// first time Settings opens, and never again once Settings was left; a
/// profile new with this start of the app never sees it.
///
/// parity: SET-004
#[gtk::test]
fn the_search_hint_shows_once_and_not_in_a_new_profile() {
    let (_fixture, test) = window_with_settings_open();
    let hint = test.window.imp().search_hint.get();
    assert!(hint.is_visible());
    let texts: Vec<String> = descendants::<gtk::Label>(&hint)
        .iter()
        .map(|label| label.text().to_string())
        .collect();
    assert_eq!(texts, ["Search has moved here."]);
    let search = test.window.search_box();
    assert!(search.has_css_class("hinted"), "the search box is lit");
    let focus = GtkWindowExt::focus(&test.window).expect("something has the keyboard");
    assert!(!focus.is_ancestor(&hint) && !focus.is_ancestor(search));

    test.activate("previous-tab", None);
    assert!(!hint.is_visible(), "leaving Settings puts it away");
    assert!(!search.has_css_class("hinted"));
    test.activate("settings", None);
    assert!(!hint.is_visible(), "for good");
    let context = test.context.clone();
    wait_until("the choice to be saved", || {
        context.settings_data().preferences.settings_search_hint_seen
    });

    let fixture = Fixture::standard();
    let fresh = TestWindow::open_prepared(&fixture.uri(), AppContext::skip_search_hint_in_a_new_profile);
    fresh.activate("settings", None);
    assert!(!fresh.window.imp().search_hint.is_visible());
}

/// A click on the Settings page takes the keyboard out of the search box,
/// as a click in a folder's files does; the search typed and its results
/// stay.
///
/// parity: SET-004
#[gtk::test]
fn a_click_on_the_settings_page_takes_the_keyboard_from_the_search_box() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    test.window.search_settings("zoom");
    test.activate("search", None);
    let entry = test.window.search_box().entry();
    assert!(entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));

    let controllers = page.observe_controllers();
    let click = controllers
        .iter::<gtk::glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
        .expect("the page hears clicks");
    click.emit_by_name::<()>("pressed", &[&1_i32, &40.0_f64, &40.0_f64]);

    assert!(!entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));
    assert!(page.has_focus(), "Settings as a whole has the keyboard");
    assert_eq!(page.search_text(), "zoom", "the search stays");
}

/// The chevron after the Settings crumb lists the nine categories, the
/// one shown in bold, as a folder crumb's chevron lists its subfolders;
/// a category's chevron lists the pages its rows open, and a page that
/// leads nowhere has no menu.
///
/// parity: SET-019, NAV-020
#[gtk::test]
fn the_settings_crumbs_chevron_lists_the_categories() {
    use crate::window::crumb_menus::settings_menu;
    use crate::window::menu_popover::MenuEntry;

    let listed = |folder: &str, shown: &str| -> Vec<(String, String, bool)> {
        let entries = settings_menu(folder, shown).into_iter();
        entries
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => {
                    let target = item.target.and_then(|target| target.get::<String>());
                    Some((item.label, target.unwrap_or_default(), item.emphasised))
                }
                MenuEntry::Divider => None,
            })
            .collect()
    };
    let categories = listed("ox:settings", "ox:settings/appearance");
    let labels: Vec<&str> = categories.iter().map(|(label, ..)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "General",
            "Appearance",
            "Menus & shortcuts",
            "Files & folders",
            "ZIP & archives",
            "Confirmations",
            "Search",
            "Default apps",
            "About"
        ]
    );
    assert_eq!(categories[1].1, "ox:settings/appearance");
    let bold: Vec<&str> = categories
        .iter()
        .filter(|(.., bold)| *bold)
        .map(|(label, ..)| label.as_str())
        .collect();
    assert_eq!(bold, ["Appearance"], "the category shown is bold");
    let pages = listed("ox:settings/search", "");
    assert_eq!(
        pages,
        [(
            "Indexed folders".to_owned(),
            "ox:settings/search/indexed-folders".to_owned(),
            false
        )]
    );
    assert!(listed("ox:settings/appearance", "").is_empty());
}

/// The search box of the navigation row searches the settings while
/// Settings is shown, and the folder is not searched.
///
/// parity: SET-004, SET-019
#[gtk::test]
fn the_search_box_searches_the_settings_while_settings_is_shown() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    let entry = test.window.search_box().entry();
    assert_eq!(entry.placeholder_text().as_deref(), Some("Search Settings"));

    entry.set_text("zoom");

    assert!(!test.window.is_searching(), "no folder is searched");
    let pages = descendants::<gtk::Stack>(&page);
    let shown = pages.iter().find(|stack| stack.has_css_class("settings-pages"));
    let shown = shown.and_then(gtk::Stack::visible_child_name);
    assert_eq!(shown.as_deref(), Some("search-results"));

    entry.set_text("");
    assert_eq!(
        shown_page(&page).as_deref(),
        Some("general"),
        "the page shown before is back"
    );

    test.activate("previous-tab", None);
    assert!(
        entry
            .placeholder_text()
            .is_some_and(|text| text != "Search Settings"),
        "a folder's own search again"
    );
}

/// The arrow keys reach Settings at once, not the file list the Settings
/// tab hides: the keyboard is on the category shown, in the column.
///
/// parity: SET-019
#[gtk::test]
fn opening_settings_moves_keyboard_focus_into_the_column() {
    let (_fixture, test) = window_with_settings_open();

    wait_for(FOCUS_SETTLE_TIME);

    let focus = GtkWindowExt::focus(&test.window).expect("a widget has keyboard focus");
    let general = test.window.settings_column_rows()[0].clone();
    assert_eq!(
        focus,
        general.upcast::<gtk::Widget>(),
        "the focus is on a {}, not on General in the column",
        focus.type_()
    );
}

/// F6 and Shift+F6 stop on the Settings page, which is the region the
/// files are for a folder, between the column of categories and the tab
/// strip. The page itself takes the keyboard then, not a control in it.
///
/// parity: ACC-015, SET-019
#[gtk::test]
fn f6_stops_on_the_settings_page() {
    use crate::window::focus_regions::Region;

    let (_fixture, test) = window_with_settings_open();
    wait_for(FOCUS_SETTLE_TIME);
    assert_eq!(test.window.focused_region(), Some(Region::Sidebar));

    let mut forward = Vec::new();
    for _ in 0..5 {
        forward.push(test.window.focus_next_region(false));
        assert_eq!(test.window.focused_region(), forward.last().copied().flatten());
    }
    let some = |regions: [Region; 5]| regions.map(Some).to_vec();
    assert_eq!(
        forward,
        some([
            Region::Files,
            Region::Tabs,
            Region::Address,
            Region::Search,
            Region::Sidebar
        ])
    );

    let mut backward = Vec::new();
    for _ in 0..5 {
        backward.push(test.window.focus_next_region(true));
        assert_eq!(test.window.focused_region(), backward.last().copied().flatten());
    }
    assert_eq!(
        backward,
        some([
            Region::Search,
            Region::Address,
            Region::Tabs,
            Region::Files,
            Region::Sidebar
        ])
    );
}

/// parity: SET-019
#[gtk::test]
fn an_open_settings_tab_is_shown_again() {
    let (_fixture, test) = window_with_settings_open();
    test.activate("new-tab", None);
    test.wait_for_listing("the new tab");

    test.activate("default-file-explorer", None);

    assert_eq!(test.window.tab_count(), 3, "no second Settings tab");
    assert!(test.window.shows_settings());
    assert_eq!(
        test.window.imp().settings_page.view(),
        SettingsView::Category(Category::DefaultApps),
        "More > Default file explorer… opens Default apps"
    );
}

#[gtk::test]
fn other_tabs_show_the_browsing_area_again() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let folder_tab = test.active_tab().expect("the folder's tab");
    test.activate("settings", None);

    test.activate_tab(folder_tab);

    assert!(!test.window.shows_settings());
    let imp = test.window.imp();
    assert!(imp.navigation_row.is_visible());
    assert!(imp.status_bar.is_visible());
    assert!(test
        .window
        .lookup_action("location")
        .is_some_and(|action| action.is_enabled()));
}

/// Settings had keyboard focus; the files Back returns to take it back,
/// rather than the first sidebar row GTK would hand it to.
///
/// parity: SET-019
#[gtk::test]
fn back_to_the_folder_gives_the_file_list_keyboard_focus_again() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    wait_for(FOCUS_SETTLE_TIME);

    assert!(!test.window.shows_settings());
    assert!(
        test.window.folder_pane().view_has_focus(),
        "the file list has keyboard focus"
    );
}

/// Closing the Settings tab closes it like any tab; closing the window's
/// only tab closes the window, whatever it shows.
///
/// parity: SET-001
#[gtk::test]
fn closing_the_settings_tab_shows_the_tab_before_it() {
    let (fixture, test) = window_with_settings_open();

    test.activate("close-tab", None);

    assert_eq!(test.window.tab_count(), 1);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert!(!test.window.shows_settings());
}

/// A Settings tab left for another tab keeps its search: the folder's
/// tab does not show it, and the Settings tab shown again shows the text
/// and its results. Settings opened again after its tab was closed
/// starts with an empty search.
///
/// parity: SET-019
#[gtk::test]
fn a_closed_settings_tab_opens_again_with_an_empty_search() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    test.window.search_settings("zoom");

    assert_eq!(page.search_text(), "zoom");
    test.activate("previous-tab", None);
    assert_eq!(page.search_text(), "", "the folder's tab has its own search");
    assert!(!test.window.is_searching(), "the folder is not searched");
    test.activate("next-tab", None);
    assert_eq!(page.search_text(), "zoom", "a tab switch keeps the search");
    let pages = descendants::<gtk::Stack>(&page);
    let shown = pages.iter().find(|stack| stack.has_css_class("settings-pages"));
    let shown = shown.and_then(gtk::Stack::visible_child_name);
    assert_eq!(shown.as_deref(), Some("search-results"), "with its results");

    test.activate("close-tab", None);
    assert!(!test.window.shows_settings());
    test.activate("settings", None);

    assert_eq!(page.search_text(), "");
}

/// Switching to the Settings tab from the file list leaves the keyboard
/// in Settings, not nowhere.
#[gtk::test]
fn switching_from_the_list_to_the_settings_tab_keeps_its_keyboard() {
    let (_fixture, test) = window_with_settings_open();
    test.activate("search", None);
    test.activate("previous-tab", None);
    test.window.folder_pane().focus_view();
    assert!(test.window.folder_pane().view_has_focus());

    test.activate("next-tab", None);

    assert!(test.window.shows_settings());
    let column = test.window.imp().settings_column.get();
    let focus = GtkWindowExt::focus(&test.window).expect("something has focus");
    assert!(focus.is_ancestor(&column), "the focus is in Settings' column");
}

#[gtk::test]
fn ctrl_f_on_the_settings_tab_focuses_the_search_box() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("search", None);

    let focus = GtkWindowExt::focus(&test.window).expect("something has focus");
    let search = test.window.search_box();
    assert!(focus.is_ancestor(search), "the search box has the keyboard");
}

#[gtk::test]
fn settings_typed_in_the_address_bar_opens_a_folder_called_settings() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Settings")).expect("a folder called Settings");
    let test = TestWindow::open(&fixture.uri());

    test.window.submit_address("Settings");

    let folder = fixture.uri_of("Settings");
    wait_until("the Settings folder", || {
        test.window.current_uri().as_ref() == Some(&folder)
    });
    assert!(!test.window.shows_settings());
    let typed_uri = test.window.resolve_address(Page::Settings.uri()).ok();
    assert_eq!(
        typed_uri.as_deref(),
        Some("ox:settings/general"),
        "ox:settings still opens it, at General"
    );
}

/// On a page of Settings too, a folder called Settings comes first when
/// "Settings" is typed: there the names typed start at the home folder,
/// as the completions offer that folder's items. The address shown,
/// "Settings/General", entered as it is, stays where it is.
///
/// parity: SET-001, NAV-026
#[gtk::test]
fn settings_typed_on_settings_opens_a_folder_called_settings_in_the_home_folder() {
    /// Removes the folder made in the test's home folder again.
    struct Removed(std::path::PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.navigate("ox:settings/general").expect("Settings");
    let folder = test.window.resolve_relative("Settings").expect("a location");
    let path = gtk::gio::File::for_uri(&folder)
        .path()
        .expect("a folder of this PC");
    assert!(!path.exists(), "the test's home folder has no Settings yet");

    test.window.submit_address("Settings/General");
    wait_for(FOCUS_SETTLE_TIME);
    assert_eq!(
        test.window.current_uri().as_deref(),
        Some("ox:settings/general"),
        "the address shown stays put"
    );

    std::fs::create_dir(&path).expect("a folder called Settings");
    let _removed = Removed(path);
    test.window.submit_address("Settings");
    wait_until("the folder called Settings", || {
        test.window.current_uri().as_ref() == Some(&folder)
    });
    assert!(!test.window.shows_settings());
}

/// Settings > Appearance > "Reset" returns every window's sidebar and
/// columns to their default widths, and saves the Python app's layout
/// (`resetLayout`: a 210 px sidebar and no column widths).
///
/// parity: SET-015, VIEW-046, SET-005
#[gtk::test]
fn reset_returns_every_windows_sidebar_to_its_default_width() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let beside = test.open_beside(&fixture.uri());
    let widened = PreferencesUpdate {
        sidebar_width: Some(320.0),
        column_widths: Some(vec![ColumnWidth {
            column: Column::Name,
            pixels: 400.0,
        }]),
        ..PreferencesUpdate::default()
    };
    Settings::open(test.settings_directory())
        .update_preferences(&widened)
        .expect("the test settings take a layout");
    for window in [&test.window, &beside.window] {
        window.imp().workspace.set_position(320);
    }

    test.activate("reset-layout", None);

    for window in [&test.window, &beside.window] {
        assert_eq!(window.imp().workspace.position(), 210);
        let details = window.folder_pane().details();
        let name = details.column(SortColumn::Name).expect("a Name column");
        assert!(name.expands(), "Name fills the space again");
    }
    let directory = test.settings_directory();
    wait_until("the default layout to be saved", || {
        let saved = Settings::open(directory).data().preferences.clone();
        saved.sidebar_width == Some(210) && saved.column_widths.is_none_or(|widths| widths.is_empty())
    });
    assert_eq!(python_preference(directory, "sidebarWidth"), "210");
    assert_eq!(python_preference(directory, "columnWidths"), "{}");
}

/// "Read license & source information" shows the copyright, where the
/// source is and the AGPL, in a dialog that fits the window and scrolls.
///
/// parity: SET-009
#[gtk::test]
fn the_license_dialog_shows_the_copyright_the_source_and_the_agpl() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("license", None);

    let dialog = open_dialog(&test);
    assert_eq!(dialog.title_text(), "OpenXplorer · License & source");
    let text = dialog.message_text();
    assert!(
        text.starts_with("Copyright (c) 2026 OpenXplorer contributors."),
        "{text}"
    );
    assert!(text.contains("https://github.com/AKolenda/openxplorer, tag v"));
    assert!(dialog
        .scrolled_text()
        .contains("GNU AFFERO GENERAL PUBLIC LICENSE"));
    wait_until("the dialog to have its size", || dialog.height() > 0);
    assert!(
        dialog.height() < test.window.height(),
        "the licence scrolls in the dialog"
    );
    dialog.press("OK");
}
