// SPDX-License-Identifier: AGPL-3.0-only
//! Using the address bar: the crumbs' clicks, keys and wheel, editing
//! the address and submitting it, against `renderNavigation`,
//! `editAddress`, `finishAddress` and `submitAddress` in
//! `v2.0.0:desktop/ui/app.js`.
//!
//! GTK has no public way to synthesise input events, so these tests emit
//! the signals of the controllers a real click, key or wheel reaches.

use std::time::Duration;

use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use super::archives::{archive_browser, fixture_with_zip, opening_zips_in_the_window};
use super::support::middle_click_at;
use crate::locations::Page;
use crate::test_support::harness::{
    application, descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow,
};
use crate::window::address_bar::AddressMode;
use crate::window::menu_popover::MenuPopover;

/// The controllers of type `T` that `widget` has.
fn controllers<T: IsA<gtk::EventController> + IsA<glib::Object>>(widget: &impl IsA<gtk::Widget>) -> Vec<T> {
    widget
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<T>().ok())
        .collect()
}

/// The click gesture of `widget` for mouse button `button`.
pub(super) fn click_gesture(widget: &impl IsA<gtk::Widget>, button: u32) -> gtk::GestureClick {
    controllers::<gtk::GestureClick>(widget)
        .into_iter()
        .find(|gesture| gesture.button() == button)
        .unwrap_or_else(|| panic!("the widget listens to button {button}"))
}

/// Emits `key-pressed` with `key` on the first key controller of `widget`;
/// whether a handler took the key.
pub(super) fn press_key(widget: &impl IsA<gtk::Widget>, key: gdk::Key) -> bool {
    let keys = controllers::<gtk::EventControllerKey>(widget);
    let controller = keys.first().expect("the widget has a key controller");
    let no_keycode = 0_u32;
    controller.emit_by_name::<bool>(
        "key-pressed",
        &[&key.into_glib(), &no_keycode, &gdk::ModifierType::empty()],
    )
}

/// The box that holds the crumb buttons.
fn crumb_box(test: &TestWindow) -> gtk::Widget {
    let crumbs = test.window.address_bar().crumb_buttons();
    let first = crumbs.first().expect("a location has crumbs");
    first.parent().expect("crumbs sit in their box")
}

/// A crumb's location.
fn crumb_target(crumb: &gtk::Button) -> String {
    let target = crumb
        .action_target_value()
        .and_then(|target| target.get::<String>());
    target.expect("every crumb opens a location")
}

/// Shows `uri` in the active tab's frame without listing it, as a tab on
/// a share the test cannot reach would show it.
fn show_unlisted(test: &TestWindow, uri: &str) {
    {
        let mut session = test.window.imp().session.borrow_mut();
        let tab = session.active_mut().expect("one tab");
        tab.history.push(uri);
    }
    test.window.render_navigation();
}

/// parity: NAV-017
#[gtk::test]
fn an_smb_path_has_server_share_and_folder_crumbs_with_the_uri_encoded() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    show_unlisted(&test, "smb://nas:1445/Team%20files/Q3%20%231");

    let crumbs = test.window.address_bar().crumb_buttons();
    let labels: Vec<String> = crumbs
        .iter()
        .filter_map(|crumb| crumb.label().map(Into::into))
        .collect();
    // Network > server > share > folder, as Windows starts the address of
    // a computer's share at Network.
    assert_eq!(labels[0], "Network");
    assert_eq!(labels[2..], ["Team files", "Q3 #1"]);
    assert_eq!(crumb_target(&crumbs[0]), "network:///");
    assert!(crumb_target(&crumbs[1]).starts_with("smb://nas:1445/"));
    assert_eq!(crumb_target(&crumbs[3]), "smb://nas:1445/Team%20files/Q3%20%231");
    let dividers: Vec<gtk::Label> = descendants::<gtk::Label>(&crumb_box(&test))
        .into_iter()
        .filter(|label| label.has_css_class("crumb-divider"))
        .collect();
    // Network › server › share › folder ›, the last listing the folder's
    // subfolders, as Windows ends the crumbs.
    assert_eq!(dividers.len(), 4, "Network › server › share › folder ›");
    assert_eq!(
        dividers[3].prev_sibling().as_ref(),
        Some(crumbs[3].upcast_ref::<gtk::Widget>()),
        "the fourth chevron follows the folder's crumb"
    );
    assert!(
        dividers.iter().all(|label| label.text().is_empty()),
        "dividers are drawn as Explorer's chevrons, not as the path's '\\'"
    );
}

/// Left and Right stop at the last crumb and at the chevron before the
/// first, which takes the keyboard as the crumbs do. Where the first
/// crumbs are collapsed behind the «, as the test's long temporary path is
/// beside Windows' 499 pixel search box, the « takes the chevron's place
/// and Left from the first crumb shown goes on to it; This PC's one crumb
/// always fits, so the chevron itself is tried there.
///
/// parity: NAV-018
#[gtk::test]
fn left_and_right_stop_at_the_first_chevron_and_the_last_crumb() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let address = test.window.address_bar();
    let crumbs = address.crumb_buttons();
    let (chevron, overflow) = address.strip_buttons();
    let hidden = address.hidden_crumbs().len();
    let first = &crumbs[hidden];
    let last = crumbs.last().expect("crumbs");
    let before_last = &crumbs[crumbs.len() - 2];
    let first_stop = if hidden == 0 { &chevron } else { &overflow };

    last.grab_focus();
    assert!(press_key(&crumb_box(&test), gdk::Key::Right));
    assert!(last.has_focus(), "Right stops at the last crumb");
    press_key(&crumb_box(&test), gdk::Key::Left);
    assert!(before_last.has_focus());
    first.grab_focus();
    assert!(first.has_focus(), "the first crumb shown takes the keyboard");
    press_key(&crumb_box(&test), gdk::Key::Left);
    assert!(first_stop.has_focus(), "Left goes on to the chevron or «");
    press_key(&crumb_box(&test), gdk::Key::Left);
    assert!(first_stop.has_focus(), "and stops there");
    press_key(&crumb_box(&test), gdk::Key::Right);
    assert!(first.has_focus());

    test.window.navigate(ox_core::location::PC_URI).expect("This PC");
    // The chevron comes back once the strip is laid out with one crumb.
    wait_until("This PC's crumb", || {
        address.crumb_buttons().len() == 1 && address.hidden_crumbs().is_empty() && chevron.is_mapped()
    });
    wait_for_frames(&test.window, 2);
    let pc = address.crumb_buttons()[0].clone();
    pc.grab_focus();
    assert!(press_key(&crumb_box(&test), gdk::Key::Right));
    assert!(pc.has_focus(), "Right stops at the only crumb");
    press_key(&crumb_box(&test), gdk::Key::Left);
    assert!(chevron.has_focus(), "Left goes on to the chevron");
    press_key(&crumb_box(&test), gdk::Key::Left);
    assert!(chevron.has_focus(), "and stops there");
    press_key(&crumb_box(&test), gdk::Key::Right);
    assert!(pc.has_focus());
}

/// parity: NAV-018
#[gtk::test]
fn activating_a_focused_crumb_opens_it_not_the_selected_file() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let parent = crumbs[crumbs.len() - 2].clone();
    test.window.navigate(&fixture.uri()).expect("valid folder");
    test.wait_for_listing("the folder");
    test.window
        .folder_model()
        .select_only(test.position_of("Notes 2.txt"));

    parent.grab_focus();
    parent.activate();
    test.wait_for_listing("the crumb's folder");

    assert_eq!(test.window.current_uri(), Some(crumb_target(&parent)));
    assert!(test.context.recorded_launches().is_empty(), "no file opens");
    assert_eq!(test.window.address_bar().mode(), AddressMode::Crumbs);
}

/// parity: NAV-018
#[gtk::test]
fn a_middle_clicked_crumb_opens_in_a_background_tab() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let parent = &crumbs[crumbs.len() - 2];

    middle_click_at(parent, (1.0, 1.0));

    assert_eq!(test.window.tab_count(), 2);
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
}

/// parity: NAV-026
#[gtk::test]
fn ctrl_l_alt_d_the_chevron_and_blank_space_edit_the_whole_address() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let keys = application().accels_for_action("win.location");
    assert_eq!(keys, ["<Control>l", "<Alt>d"]);
    let path = fixture.root().display().to_string();
    // As Windows 11 File Explorer (deb 60 next to Windows): no tooltip on
    // the address bar.
    assert_eq!(address.tooltip_text(), None, "no tooltip");
    // The owner's history button at the right end shows by default; off
    // in Settings, or with "Behave like Windows Explorer", the bar has
    // nothing there, as Windows'. F4 and Alt+Down list the typed
    // addresses either way.
    let history_button = descendants::<gtk::Button>(address)
        .into_iter()
        .find(|button| button.action_name().as_deref() == Some("win.address-history"))
        .expect("the history button");
    assert!(history_button.is_visible(), "shown by default");
    assert!(gtk::test_accessible_has_property(
        &history_button,
        gtk::AccessibleProperty::Label
    ));
    test.context.update_preferences(
        ox_core::settings::PreferencesUpdate {
            address_history_button: Some(false),
            ..ox_core::settings::PreferencesUpdate::default()
        },
        |result| result.expect("saved"),
    );
    wait_until("the button hidden", || !history_button.is_visible());
    test.context.update_preferences(
        ox_core::settings::PreferencesUpdate {
            address_history_button: Some(true),
            ..ox_core::settings::PreferencesUpdate::default()
        },
        |result| result.expect("saved"),
    );
    wait_until("the button back", || history_button.is_visible());
    let windows = ox_core::settings::turn_on(&test.context.settings_data().preferences);
    test.context
        .update_preferences(windows, |result| result.expect("saved"));
    wait_until("hidden by Behave like Windows Explorer", || {
        !history_button.is_visible()
    });

    // The bar's own click, which the icon and blank space reach; the
    // crumbs and chevrons claim theirs.
    click_gesture(address, gdk::BUTTON_PRIMARY).emit_by_name::<()>("released", &[&1_i32, &1.0_f64, &1.0_f64]);

    assert_eq!(address.mode(), AddressMode::Entry);
    let entry = address.entry();
    assert_eq!(entry.text().as_str(), path);
    let length = i32::try_from(path.chars().count()).expect("a short path");
    assert_eq!(entry.selection_bounds(), Some((0, length)), "fully selected");
}

/// Whether a folder that is not on this PC exists, which decides between
/// a real folder called Settings and the pages of Settings while
/// "Settings/" is typed on a share, is asked of GIO without waiting: the
/// answer is not known at first, then kept. A folder is one, a file and a
/// missing location are none. The app's own icons, which GIO serves from
/// memory, stand in for a share here: like one, they have no local path.
///
/// parity: NAV-030, SET-001
#[gtk::test]
fn a_folder_that_is_not_on_this_pc_is_asked_about_without_waiting() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let icons = "resource:///io/winspace/Development/Native/icons/scalable";
    let folder = format!("{icons}/actions");
    let file = format!("{folder}/ox-add-20-symbolic.svg");
    let missing = format!("{icons}/Settings");
    assert!(gtk::gio::File::for_uri(&folder).path().is_none());

    for (location, is_folder) in [(folder, true), (file, false), (missing, false)] {
        assert_eq!(
            test.window.typed_folder_exists(&location),
            None,
            "not known before GIO answered: {location}"
        );
        assert_eq!(
            test.window.typed_folder_exists(&location),
            None,
            "and asked once: {location}"
        );
        wait_until("GIO to answer", || {
            test.window.typed_folder_exists(&location).is_some()
        });
        assert_eq!(
            test.window.typed_folder_exists(&location),
            Some(is_folder),
            "{location}"
        );
    }
}

/// While "Settings/" is typed, whether the current folder holds a folder
/// of that name is asked without waiting on a folder of this PC too,
/// which may be a slow or lost network mount: nothing is offered until
/// the answer is there, so the pages of Settings never show before a real
/// folder's items, and the answer completes the text typed by then.
///
/// parity: NAV-030, SET-001
#[gtk::test]
fn settings_typed_beside_a_folder_named_settings_waits_for_the_answer() {
    use crate::test_support::held;

    let fixture = Fixture::standard();
    std::fs::create_dir_all(fixture.root().join("Settings/Printers")).expect("a folder named Settings");
    std::fs::create_dir_all(fixture.root().join("Settings/Scanners")).expect("another folder in it");
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let folder = test.window.resolve_relative("Settings/").expect("a location");
    let lookup = held::lookup_key(&folder);
    let hold = held::hold(&lookup);
    test.activate("location", None);

    address.entry().set_text("Settings/");
    wait_until("the folder to be asked about", || held::waits(&lookup) == 1);
    wait_for(Duration::from_millis(200));
    assert!(
        !address.suggestions_shown(),
        "nothing before the answer: {:?}",
        address.suggestion_rows()
    );
    // One more character, as a key types it: the same folder is not asked
    // about again.
    let mut end = -1;
    address.entry().insert_text("S", &mut end);
    assert_eq!(address.entry().text(), "Settings/S");
    wait_for(Duration::from_millis(200));
    assert!(!address.suggestions_shown());
    assert_eq!(held::waits(&lookup), 1, "asked once while it is edited");

    drop(hold);
    wait_until("the folder's items", || address.suggestions_shown());
    assert_eq!(address.suggestion_rows(), ["Settings/Scanners/"]);
    // Backspace: the answer is kept, so both folders show at once.
    address.entry().delete_text(9, 10);
    assert_eq!(address.entry().text(), "Settings/");
    assert_eq!(
        address.suggestion_rows(),
        ["Settings/Printers/", "Settings/Scanners/"]
    );
}

/// Without a folder of that name, "Settings/" offers the pages of
/// Settings once the same question is answered, and not before.
///
/// parity: NAV-030, SET-001
#[gtk::test]
fn settings_typed_without_such_a_folder_offers_its_pages_after_the_answer() {
    use crate::test_support::held;

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let folder = test.window.resolve_relative("Settings/").expect("a location");
    let lookup = held::lookup_key(&folder);
    let hold = held::hold(&lookup);
    test.activate("location", None);

    address.entry().set_text("Settings/");
    wait_until("the folder to be asked about", || held::waits(&lookup) == 1);
    wait_for(Duration::from_millis(200));
    assert!(!address.suggestions_shown(), "not before the answer");

    drop(hold);
    wait_until("the pages of Settings", || address.suggestions_shown());
    let rows = address.suggestion_rows();
    assert_eq!(rows.len(), 9, "{rows:?}");
    assert_eq!(rows[..2], ["Settings/General", "Settings/Appearance"]);
}

/// parity: NAV-026
#[gtk::test]
fn the_settings_tab_edits_its_address_like_a_folder() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    wait_until("the Settings tab", || {
        test.window.current_uri().as_deref() == Some("ox:settings/general")
    });

    test.activate("location", None);

    let address = test.window.address_bar();
    assert_eq!(address.mode(), AddressMode::Entry);
    assert_eq!(address.entry().text().as_str(), "Settings/General");
}

/// Alt+D and Ctrl+L always select the address bar, as Explorer's
/// "Alt+D: Select the address bar": pressing either again while editing
/// keeps editing with the whole text selected, so the next keys still go
/// to the address and never to the file list. F4 does not leave editing
/// either.
///
/// parity: NAV-026
#[gtk::test]
fn ctrl_l_and_alt_d_again_keep_editing_with_everything_selected() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let selects_all = |text: &str| {
        let entry = address.entry();
        assert_eq!(address.mode(), AddressMode::Entry, "still editing");
        assert!(address.is_typing(), "the entry keeps the keyboard");
        assert_eq!(entry.text().as_str(), text);
        let length = i32::try_from(text.chars().count()).expect("a short text");
        assert_eq!(entry.selection_bounds(), Some((0, length)), "everything selected");
    };
    let path = fixture.root().display().to_string();
    test.activate("location", None);
    selects_all(&path);

    test.activate("location", None);
    selects_all(&path);

    address.entry().set_text("/tm");
    address.entry().set_position(-1);
    test.activate("location", None);
    selects_all("/tm");

    test.activate("address-history", None);
    assert_eq!(address.mode(), AddressMode::Entry, "F4 keeps editing");
    address.entry().set_text("Notes");
    test.activate("address-history", None);
    test.activate("location", None);
    selects_all("Notes");
}

/// parity: NAV-043
#[gtk::test]
fn f4_lists_the_typed_addresses_most_recent_first_and_a_row_goes_there() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    assert_eq!(application().accels_for_action("win.address-history"), ["F4"]);
    for (folder, uri) in [("Documents", fixture.uri_of("Documents")), ("", fixture.uri())] {
        test.activate("location", None);
        address.submit_text(&fixture.path(folder).display().to_string());
        // The typed folder is looked up in the background before it opens.
        wait_until("the typed folder", || {
            test.window.current_uri() == Some(uri.clone())
        });
        test.wait_for_listing(folder);
    }

    test.activate("address-history", None);
    let typed = address.entry().text();

    assert_eq!(address.mode(), AddressMode::Entry);
    assert!(address.suggestions_shown());
    let documents = fixture.path("Documents").display().to_string();
    let root = fixture.path("").display().to_string();
    assert_eq!(address.suggestion_rows(), [root.clone(), documents.clone()]);
    let list_keys = controllers::<gtk::EventControllerKey>(&address.entry())
        .into_iter()
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .expect("the list's keys");
    for _ in 0..2 {
        let no_keycode = 0_u32;
        let down = gdk::Key::Down.into_glib();
        list_keys.emit_by_name::<bool>("key-pressed", &[&down, &no_keycode, &gdk::ModifierType::empty()]);
    }
    assert_eq!(
        address.entry().text(),
        documents,
        "Down puts the row into the address"
    );
    let press = |key: gdk::Key| {
        let no_keycode = 0_u32;
        list_keys.emit_by_name::<bool>(
            "key-pressed",
            &[&key.into_glib(), &no_keycode, &gdk::ModifierType::empty()],
        )
    };
    press(gdk::Key::Up);
    assert_eq!(address.entry().text(), root, "Up goes back a row");
    press(gdk::Key::Up);
    assert_eq!(
        address.entry().text(),
        typed,
        "Up past the first row puts back the typed text"
    );
    press(gdk::Key::Up);
    assert_eq!(
        address.entry().text(),
        documents,
        "Up from no row wraps to the last"
    );
    press(gdk::Key::Down);
    assert_eq!(
        address.entry().text(),
        typed,
        "Down past the last row puts back the typed text"
    );
    press(gdk::Key::Down);
    press(gdk::Key::Escape);
    assert_eq!(address.entry().text(), typed, "Escape puts back the typed text");
    assert!(!address.suggestions_shown(), "Escape closes the list");
    test.activate("address-history", None);
    press(gdk::Key::Down);
    press(gdk::Key::Down);
    address.entry().emit_by_name::<()>("activate", &[]);
    wait_until("the typed address", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents"))
    });
    test.wait_for_listing("Documents");

    test.activate("address-history", None);
    assert_eq!(address.suggestion_rows(), [documents, root]);
    address.suggestion_row(1).activate();
    wait_until("the chosen address", || {
        test.window.current_uri() == Some(fixture.uri())
    });
}

/// parity: NAV-030
#[gtk::test]
fn typing_a_path_offers_the_matching_names() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.activate("location", None);

    let typed = format!("{}/No", fixture.root().display());
    address.entry().set_text(&typed);

    wait_until("the completions", || address.suggestions_shown());
    let base = fixture.root().display();
    assert_eq!(
        address.suggestion_rows(),
        [format!("{base}/Notes 2.txt"), format!("{base}/Notes 10.txt")]
    );

    // Typing on into a folder not listed yet leaves the old rows showing
    // while it is listed; Escape then puts back what was typed last, not
    // the text the rows were listed for.
    // As typed: set_text would first empty the entry, which closes the list.
    let entry = address.entry();
    entry.delete_text(
        i32::try_from(typed.chars().count()).expect("a short path") - 2,
        -1,
    );
    let mut end = -1;
    entry.insert_text("Documents/", &mut end);
    let typed_on = format!("{base}/Documents/");
    assert_eq!(entry.text(), typed_on);
    assert!(
        address.suggestions_shown(),
        "the old rows show while Documents is listed"
    );
    let list_keys = controllers::<gtk::EventControllerKey>(&address.entry())
        .into_iter()
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .expect("the list's keys");
    let no_keycode = 0_u32;
    let escape = gdk::Key::Escape.into_glib();
    list_keys.emit_by_name::<bool>(
        "key-pressed",
        &[&escape, &no_keycode, &gdk::ModifierType::empty()],
    );
    assert_eq!(
        address.entry().text(),
        typed_on,
        "Escape keeps the text typed last"
    );
    assert!(!address.suggestions_shown(), "Escape closes the list");
    address.hide_suggestions();
}

/// parity: NAV-020
#[gtk::test]
fn choosing_a_folder_from_a_crumb_menu_goes_there() {
    let fixture = Fixture::standard();
    for folder in ["Documents/Letters", "Documents/Bills"] {
        std::fs::create_dir(fixture.path(folder)).expect("fixture subfolder");
    }
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let address = test.window.address_bar();
    let target = (fixture.uri_of("Documents"), "").to_variant();

    WidgetExt::activate_action(&test.window, "win.crumb-subfolders", Some(&target)).expect("the action");

    let menu = || {
        descendants::<MenuPopover>(address)
            .into_iter()
            .find(WidgetExt::is_visible)
    };
    wait_until("the crumb menu", || menu().is_some());
    let menu = menu().expect("the menu");
    assert_eq!(menu.row_labels(), ["Bills", "Letters"]);
    menu.row("Letters").activate();
    wait_until("the chosen folder", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents/Letters"))
    });
    test.wait_for_listing("Letters");
    wait_for(std::time::Duration::from_millis(100));
    // The bar keeps its menu, closed, to show it again.
    assert!(!menu.is_visible(), "the menu is closed");
}

/// As in Windows Explorer, the wheel over a crumb never switches to the
/// folder beside it: no crumb takes the wheel, and the crumbs never
/// scroll, as those that do not fit collapse into the « button.
#[gtk::test]
fn the_wheel_on_a_crumb_never_switches_folders() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();

    assert!(!crumbs.is_empty());
    assert!(
        crumbs[0].ancestor(gtk::ScrolledWindow::static_type()).is_none(),
        "the crumbs never scroll"
    );
    for crumb in &crumbs {
        assert!(
            controllers::<gtk::EventControllerScroll>(crumb).is_empty(),
            "{} takes no wheel",
            crumb.label().unwrap_or_default()
        );
    }
}

/// parity: NAV-029
#[gtk::test]
fn the_address_can_stay_editable_across_folders_until_toggled_back() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();

    test.activate("editable-location", None);
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("valid folder");
    test.wait_for_listing("Documents");
    test.window.folder_pane().focus_view();

    assert_eq!(address.mode(), AddressMode::Entry);
    assert_eq!(
        address.entry().text(),
        fixture.path("Documents").display().to_string()
    );
    let state = test
        .window
        .lookup_action("editable-location")
        .and_then(|action| action.state());
    assert_eq!(state.and_then(|state| state.get::<bool>()), Some(true));
    test.activate("editable-location", None);
    assert_eq!(address.mode(), AddressMode::Crumbs);
}

/// parity: NAV-027
#[gtk::test]
fn escape_keeps_the_folder_and_the_selection_and_switching_tabs_ends_editing() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.window
        .folder_model()
        .select_only(test.position_of("Notes 2.txt"));
    test.activate("location", None);
    address.entry().set_text("/tmp");

    assert!(press_key(&address.entry(), gdk::Key::Escape));

    assert_eq!(address.mode(), AddressMode::Crumbs);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert_eq!(test.selected_names(), ["Notes 2.txt"]);
    test.window
        .add_tab(&fixture.uri_of("Documents"))
        .expect("valid folder");
    test.wait_for_listing("the second tab");
    test.activate("location", None);
    test.activate("previous-tab", None);
    assert_eq!(address.mode(), AddressMode::Crumbs);
}

/// Enter on "Recycle Bin", "Recent" or "Recent locations", or on their
/// addresses, opens that place, so they stay reachable while the
/// navigation pane does not list them (SIDE-034); a folder of that name
/// in the current folder still comes first.
///
/// parity: SIDE-034, NAV-033
#[gtk::test]
fn the_recycle_bin_and_recent_open_from_the_typed_address() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let opens = |typed: &str, expected: &str| {
        test.window.navigate(&fixture.uri()).expect("the fixture");
        test.wait_for_listing("the fixture");
        test.activate("location", None);
        test.window.submit_address(typed);
        wait_until(typed, || test.window.current_uri().as_deref() == Some(expected));
    };

    opens("Recycle Bin", "trash:///");
    opens("trash:///", "trash:///");
    opens("Recent", "recent:///");
    opens("recent:///", "recent:///");
    opens("Recent locations", "ox:recent-locations");
    opens("ox:recent-locations", "ox:recent-locations");
    std::fs::create_dir(fixture.path("Recent")).expect("a folder called Recent");
    opens("Recent", &fixture.uri_of("Recent"));
    assert_eq!(test.window.tab_count(), 1);
}

/// parity: NAV-033
#[gtk::test]
fn a_typed_relative_name_or_tilde_opens_in_the_same_tab() {
    let fixture = Fixture::standard();
    // Not a standard folder's name, which would open that folder.
    std::fs::create_dir(fixture.path("Letters")).expect("fixture subfolder");
    let test = TestWindow::open(&fixture.uri());
    test.activate("location", None);

    test.window.submit_address("Letters");

    wait_until("the typed folder", || {
        test.window.current_uri() == Some(fixture.uri_of("Letters"))
    });
    assert_eq!(test.window.address_bar().mode(), AddressMode::Crumbs);
    test.window.submit_address("~");
    let home = ox_core::location::file_uri(&glib::home_dir());
    wait_until("the home folder", || {
        test.window.current_uri() == Some(home.clone())
    });
    assert_eq!(test.window.tab_count(), 1);
}

/// As in Windows 11 File Explorer, typing "Recycle Bin" or "This PC"
/// into the address bar and pressing Enter opens that place, ignoring
/// case and surrounding spaces, from any folder; Back returns to the
/// folder and Forward to the place.
///
/// parity: NAV-033, OPS-040
#[gtk::test]
fn typing_recycle_bin_or_this_pc_opens_it() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the fixture");
    for typed in ["Recycle Bin", "recycle bin", "  Recycle Bin  ", "RECYCLE BIN"] {
        test.activate("location", None);
        test.window.submit_address(typed);
        wait_until("the Recycle Bin", || {
            test.window.current_uri().as_deref() == Some(ox_core::location::TRASH_URI)
        });
        assert_eq!(
            test.window.shown_message().as_str(),
            "",
            "{typed:?} is not refused"
        );
        assert_eq!(test.window.address_bar().mode(), AddressMode::Crumbs);
        test.activate("back", None);
        wait_until("the folder again", || {
            test.window.current_uri() == Some(fixture.uri())
        });
    }
    test.activate("forward", None);
    wait_until("the Recycle Bin again", || {
        test.window.current_uri().as_deref() == Some(ox_core::location::TRASH_URI)
    });
    for typed in ["This PC", "  this pc  "] {
        test.activate("location", None);
        test.window.submit_address(typed);
        wait_until("This PC", || {
            test.window.current_uri().as_deref() == Some(Page::ThisPc.uri())
        });
        test.activate("back", None);
        wait_until("the Recycle Bin again", || {
            test.window.current_uri().as_deref() == Some(ox_core::location::TRASH_URI)
        });
    }
    assert_eq!(test.window.tab_count(), 1);
}

/// parity: NAV-033, NAV-035
#[gtk::test]
fn a_refused_address_is_explained_and_the_field_stays_open() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("location", None);

    test.window.submit_address("C:\\Windows");

    assert_eq!(
        test.window.shown_message().as_str(),
        "Windows drive letters are not Linux paths. Use /home/… or \\\\server\\share."
    );
    assert_eq!(test.window.address_bar().mode(), AddressMode::Entry);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// A mistyped address is answered as File Explorer answers it: a small
/// message box titled with the app's name, the red error icon, "… can't
/// find '<what was typed>'. Check the spelling and try again." and one OK
/// button, the default; GIO's own "Error when getting information for
/// file" text is not shown. After OK the address bar holds the typed text
/// again, to correct it, and the tab stays where it was.
///
/// parity: NAV-033
#[gtk::test]
fn a_mistyped_address_says_it_was_not_found_in_a_message_box() {
    use super::file_ops_support::{focused_button, open_dialog, wait_for_no_dialog};

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the fixture");
    let full = fixture
        .path("Documnets")
        .to_str()
        .expect("UTF-8 fixture")
        .to_owned();
    for typed in ["Documnets", full.as_str()] {
        test.activate("location", None);
        test.window.submit_address(typed);
        let message_box = open_dialog(&test);
        let shown = (
            message_box.title_text(),
            message_box.message_text(),
            message_box.button_labels(),
        );
        let error_icon = descendants::<gtk::Image>(&message_box).into_iter().any(|image| {
            image.icon_name().as_deref() == Some("ox-dismiss-circle-32-color") && image.is_visible()
        });
        let default = focused_button(&message_box);
        let is_box = message_box.has_css_class("message-box");
        message_box.press("OK");
        wait_for_no_dialog(&test);

        assert_eq!(
            shown,
            (
                "OpenXplorer".to_owned(),
                format!("OpenXplorer can’t find ‘{typed}’. Check the spelling and try again."),
                vec!["OK".to_owned()]
            )
        );
        assert!(error_icon, "the error icon shows");
        assert!(is_box, "the shared message-box style");
        assert_eq!(default.as_deref(), Some("OK"), "Enter presses OK");
        assert_eq!(test.window.shown_message(), "", "no toast");
        wait_until("the typed text to come back", || {
            test.window.address_bar().mode() == AddressMode::Entry
                && test.window.address_bar().entry().text() == typed
        });
        assert_eq!(test.window.current_uri(), Some(fixture.uri()), "the folder stays");
    }
}

/// parity: NAV-036
#[gtk::test]
fn a_typed_web_address_opens_in_the_browser_and_other_schemes_are_refused() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("location", None);

    test.window.submit_address(" https://example.org/docs ");

    assert_eq!(test.context.recorded_launches(), ["https://example.org/docs"]);
    let notice = test.window.shown_message();
    assert_eq!(
        notice.as_str(),
        "Opening https://example.org/docs in your web browser."
    );
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    test.activate("location", None);
    test.window.submit_address("gopher://example.org/");
    assert_eq!(
        test.window.shown_message().as_str(),
        "Only local paths, smb:// locations and connected devices are supported in this build."
    );
    assert_eq!(test.context.recorded_launches().len(), 1);
}

/// parity: NAV-031
#[gtk::test]
fn the_address_menu_copies_the_address_and_pastes_one_to_go_to() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));

    test.activate("copy-address", None);
    let clipboard = test.window.clipboard();
    let copied = glib::MainContext::default().block_on(clipboard.read_text_future());
    let copied = copied.ok().flatten().map(String::from);
    assert_eq!(copied, Some(fixture.path("Documents").display().to_string()));
    clipboard.set_text(&fixture.root().display().to_string());
    test.activate("paste-address", None);
    wait_until("the pasted address", || {
        test.window.current_uri() == Some(fixture.uri())
    });
}

/// parity: NAV-032
#[gtk::test]
fn a_middle_click_on_blank_address_space_opens_the_selected_text() {
    let fixture = Fixture::standard();
    fixture.write("Documents/Letter.txt");
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let primary = WidgetExt::display(address).primary_clipboard();
    // "Documents" alone names the standard folder; a relative path names
    // the one here.
    primary.set_text("./Documents");

    middle_click_at(address, (1.0, 1.0));

    wait_until("the selected folder", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents"))
    });
    test.wait_for_listing("Documents");
    test.window.navigate(&fixture.uri()).expect("valid folder");
    test.wait_for_listing("the fixture");
    primary.set_text(&fixture.path("Documents/Letter.txt").display().to_string());
    middle_click_at(address, (1.0, 1.0));
    wait_until("the file selected in its folder", || {
        test.window.folder_pane().model().selected_uris() == [fixture.uri_of("Documents/Letter.txt")]
    });
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    test.activate("address-history", None);
    assert!(
        address.suggestion_rows().is_empty(),
        "pasted text is not typed history"
    );
}

/// parity: NAV-033
#[gtk::test]
fn a_typed_zip_opens_the_archive_browser() {
    let fixture = fixture_with_zip();
    let test = opening_zips_in_the_window(&fixture);
    test.activate("location", None);

    test.window
        .submit_address(fixture.path("Bundle.zip").to_str().expect("UTF-8 fixture"));

    archive_browser(&test);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// The key controller of the address entry that moves through the list.
fn list_keys(address: &crate::window::address_bar::AddressBar) -> gtk::EventControllerKey {
    controllers::<gtk::EventControllerKey>(&address.entry())
        .into_iter()
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .expect("the list's keys")
}

/// Presses `key` on the list's keys.
fn press_list_key(keys: &gtk::EventControllerKey, key: gdk::Key) {
    let no_keycode = 0_u32;
    keys.emit_by_name::<bool>(
        "key-pressed",
        &[&key.into_glib(), &no_keycode, &gdk::ModifierType::empty()],
    );
}

/// Escape right after an edit keeps the edit while the edited folder's
/// names are still being listed: only the stale list closes.
///
/// parity: NAV-030
#[gtk::test]
fn escape_keeps_an_edit_whose_folder_is_still_being_listed() {
    let fixture = Fixture::standard();
    fixture.write("Documents/Report.txt");
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.activate("location", None);
    address
        .entry()
        .set_text(&format!("{}/No", fixture.root().display()));
    wait_until("the completions", || address.suggestions_shown());

    // Typed as keys change the text: "No" goes, then the rest comes,
    // each a single change.
    let entry = address.entry();
    let root_end = i32::try_from(fixture.root().display().to_string().chars().count() + 1).expect("short");
    entry.delete_text(root_end, -1);
    let mut position = root_end;
    entry.insert_text("Documents/R", &mut position);
    let edited = format!("{}/Documents/R", fixture.root().display());
    assert_eq!(entry.text(), edited);
    assert!(
        address.suggestions_shown(),
        "the old list still shows while Documents is listed"
    );
    press_list_key(&list_keys(address), gdk::Key::Escape);

    assert_eq!(address.entry().text(), edited, "the edit stays");
    assert!(!address.suggestions_shown(), "the stale list closes");
    // Documents' names arrive after Escape; "Report.txt" matches, but the
    // list Escape closed stays closed until the next edit.
    wait_for(std::time::Duration::from_millis(500));
    assert!(!address.suggestions_shown(), "late completions stay closed");
    assert_eq!(address.entry().text(), edited);
    let mut position = -1;
    entry.insert_text("e", &mut position);
    wait_until("the completions of the next edit", || address.suggestions_shown());
    assert_eq!(
        address.suggestion_rows(),
        [format!("{}/Documents/Report.txt", fixture.root().display())]
    );
    address.hide_suggestions();
}

/// A list taller than its room scrolls, and the arrow keys bring the
/// selected row into view, as Windows' address bar drop-down does.
///
/// parity: NAV-030
#[gtk::test]
fn a_list_taller_than_its_room_scrolls_to_the_selected_row() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.activate("location", None);
    let rows: Vec<String> = (0..12).map(|number| format!("/srv/folder {number:02}")).collect();
    let typed = address.typed_text();
    address.show_completions(&typed, &rows);
    assert!(address.suggestions_shown());
    let scroller = address.suggestion_scroller();
    let limit = scroller.max_content_height();
    let display = gdk::Display::default().expect("a display");
    let monitor = display
        .monitor_at_surface(
            &address
                .native()
                .and_then(|native| native.surface())
                .expect("a surface"),
        )
        .expect("a monitor");
    assert!(
        limit > 0 && limit <= monitor.geometry().height() / 2,
        "the list is held to half the monitor"
    );

    scroller.set_max_content_height(100);
    wait_until("the list cut to its room", || {
        scroller.height() <= 100 && scroller.vadjustment().upper() > 200.0
    });
    let keys = list_keys(address);
    for _ in 0..12 {
        press_list_key(&keys, gdk::Key::Down);
    }

    let last = address.suggestion_row(11);
    assert_eq!(address.entry().text(), rows[11]);
    let parent = last.parent().expect("the list");
    let bounds = last.compute_bounds(&parent).expect("the row is laid out");
    let adjustment = scroller.vadjustment();
    assert!(adjustment.value() > 0.0, "the list scrolled");
    assert!(
        f64::from(bounds.y() + bounds.height()) <= adjustment.value() + adjustment.page_size() + 0.5,
        "the selected row shows whole"
    );
    press_list_key(&keys, gdk::Key::Down);
    press_list_key(&keys, gdk::Key::Down);
    assert!(adjustment.value().abs() < 0.5, "the first row again, at the top");
    address.hide_suggestions();
}
