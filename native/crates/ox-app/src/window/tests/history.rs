// SPDX-License-Identifier: AGPL-3.0-only
//! Back, Forward, Up, Refresh and Home: the navigation buttons, their
//! keys and the mouse's side buttons, against `goHistory`, `onKey` and
//! `renderNavigation` in `v2.0.0:desktop/ui/app.js` and the mouse-button
//! handling of `v2.0.0:desktop/winspace.py`.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use super::file_ops_support::{press_shortcut, press_shortcut_where_focused};
use super::support::middle_click_at;
use crate::locations::Page;
use crate::search::SearchScope;
use crate::test_support::harness::{application, descendants, wait_until, Fixture, TestWindow};
use crate::window::address_bar::AddressMode;
use crate::window::session::Direction;
use crate::window::type_to_select::monotonic_now;

/// The home folder's URI, as tabs store it.
fn home_uri() -> String {
    ox_core::location::file_uri(&glib::home_dir())
}

/// A window on the fixture's Documents folder, reached from the fixture
/// folder, so Back has one step to take.
fn window_one_step_in(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("valid folder");
    test.wait_for_listing("the subfolder");
    test
}

/// The fixture folder's name, as its tab and the navigation buttons name it.
fn root_title(fixture: &Fixture) -> String {
    fixture
        .root()
        .file_name()
        .expect("the fixture folder has a name")
        .to_string_lossy()
        .into_owned()
}

/// The tooltip text of `button`.
fn tooltip(button: &gtk::Button) -> String {
    button
        .tooltip_text()
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// The button before the address bar that runs `action` (`win.` omitted).
pub(super) fn navigation_button(test: &TestWindow, action: &str) -> gtk::Button {
    let detailed = format!("win.{action}");
    descendants::<gtk::Button>(&test.window)
        .into_iter()
        .find(|button| {
            button.action_name().as_deref() == Some(detailed.as_str()) && button.tooltip_text().is_some()
        })
        .unwrap_or_else(|| panic!("the window has a {action} button"))
}

const ALT: gdk::ModifierType = gdk::ModifierType::ALT_MASK;

/// Back and Forward name where they lead, as Windows 11 Explorer's do,
/// without a keyboard shortcut, and only their name where they lead
/// nowhere.
///
/// parity: NAV-001
#[gtk::test]
fn back_and_forward_name_where_they_lead_and_follow_each_tabs_own_history() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    let back = navigation_button(&test, "back");
    let forward = navigation_button(&test, "forward");
    let root = root_title(&fixture);
    assert_eq!(tooltip(&back), format!("Back to {root}"));
    assert_eq!(tooltip(&forward), "Forward");
    assert!(back.is_sensitive() && !forward.is_sensitive());

    test.window.add_tab(&fixture.uri()).expect("valid folder");
    test.wait_for_listing("the second tab");

    assert!(!back.is_sensitive(), "the new tab has its own, empty history");
    test.activate("previous-tab", None);
    assert!(back.is_sensitive(), "the first tab kept its history");
    back.emit_clicked();
    test.wait_for_listing("the folder before");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert!(!back.is_sensitive() && forward.is_sensitive());
    assert_eq!(tooltip(&back), "Back");
    assert_eq!(tooltip(&forward), "Forward to Documents");
}

/// parity: NAV-002
#[gtk::test]
fn alt_left_and_alt_right_walk_the_history_from_the_file_list() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    test.window.folder_pane().focus_view();

    assert!(press_shortcut_where_focused(&test, gdk::Key::Left, ALT));
    test.wait_for_listing("the folder before");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    press_shortcut_where_focused(&test, gdk::Key::Left, ALT);
    assert_eq!(
        test.window.current_uri(),
        Some(fixture.uri()),
        "no step before the first"
    );

    assert!(press_shortcut_where_focused(&test, gdk::Key::Right, ALT));
    test.wait_for_listing("the subfolder again");
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
}

/// parity: NAV-002
#[gtk::test]
fn the_history_keys_leave_text_fields_and_dialogs_alone() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    test.window.search_box().entry().grab_focus();

    let in_search_box = press_shortcut_where_focused(&test, gdk::Key::Left, ALT);

    assert!(!in_search_box, "the search box keeps Alt+Left");
    test.activate("location", None);
    assert!(
        !press_shortcut_where_focused(&test, gdk::Key::Left, ALT),
        "so does the address"
    );
    test.window.folder_pane().focus_view();
    test.window.show_result_dialog("Operation stopped", "Done.");
    wait_until("the dialog", || test.window.dialog_layer().shown().is_some());

    let in_dialog = press_shortcut_where_focused(&test, gdk::Key::Left, ALT);

    assert!(!in_dialog, "a dialog is open");
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
}

/// The side buttons cannot be pressed without a real pointer, so this
/// checks the window listens to every button before its widgets do, then
/// runs what a side button runs.
///
/// parity: NAV-003
#[gtk::test]
fn the_mouse_side_buttons_step_through_history_unless_a_dialog_is_open() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    let listens_first = test
        .window
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerLegacy>().ok())
        .any(|controller| controller.propagation_phase() == gtk::PropagationPhase::Capture);
    assert!(listens_first, "the window hears every mouse button first");
    test.window.folder_pane().focus_view();
    test.window.show_result_dialog("Operation stopped", "Done.");
    wait_until("the dialog", || test.window.dialog_layer().shown().is_some());

    test.window.go_history_from_mouse(Direction::Backward);

    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    let dialog = test.window.dialog_layer().shown().expect("the dialog is open");
    dialog.close();
    wait_until("the dialog to close", || {
        test.window.dialog_layer().shown().is_none()
    });
    test.window.go_history_from_mouse(Direction::Backward);
    test.wait_for_listing("the folder before");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// parity: NAV-010
#[gtk::test]
fn up_and_alt_up_open_the_parent_and_stop_at_pages_and_roots() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    let up = navigation_button(&test, "up");
    let root = root_title(&fixture);
    assert_eq!(tooltip(&up), format!("Up to \"{root}\""));
    test.window.folder_pane().focus_view();

    assert!(press_shortcut_where_focused(&test, gdk::Key::Up, ALT));
    test.wait_for_listing("the parent folder");

    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    let page = Page::ThisPc;
    test.window.navigate(page.uri()).expect("a landing page");
    test.wait_for_listing(page.title());
    assert!(!up.is_sensitive(), "{} has no parent", page.title());
    test.window.navigate("file:///").expect("the root folder");
    test.wait_for_listing("the root folder");
    assert!(!up.is_sensitive(), "/ has no parent");
    assert_eq!(tooltip(&up), "Up");
}

/// parity: NAV-011
#[gtk::test]
fn going_up_or_to_an_ancestor_crumb_selects_the_folder_left() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Documents/Letters")).expect("fixture subfolder");
    let test = TestWindow::open(&fixture.uri_of("Documents/Letters"));

    test.activate("up", None);
    test.wait_for_listing("Documents");
    assert_eq!(test.selected_names(), ["Letters"]);
    test.window
        .navigate(&fixture.uri_of("Documents/Letters"))
        .expect("valid folder");
    test.wait_for_listing("Letters again");
    test.activate("go-to", Some(&fixture.uri()));
    test.wait_for_listing("the crumb's folder");

    assert_eq!(test.selected_names(), ["Documents"]);
}

/// parity: NAV-012
#[gtk::test]
fn alt_home_and_the_homepage_key_open_the_home_folder() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.folder_pane().focus_view();

    assert!(press_shortcut_where_focused(&test, gdk::Key::Home, ALT));
    test.wait_for_listing("the home folder");
    assert_eq!(test.window.current_uri(), Some(home_uri()));
    test.window.navigate(&fixture.uri()).expect("valid folder");
    test.wait_for_listing("the fixture folder");
    assert!(press_shortcut_where_focused(
        &test,
        gdk::Key::HomePage,
        gdk::ModifierType::empty()
    ));
    test.wait_for_listing("the home folder again");

    assert_eq!(test.window.current_uri(), Some(home_uri()));
}

/// parity: NAV-006
#[gtk::test]
fn the_back_menu_lists_the_history_and_jumps_straight_to_an_entry() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Documents/Letters")).expect("fixture subfolder");
    let test = TestWindow::open(&fixture.uri());
    for folder in ["Documents", "Documents/Letters"] {
        test.window
            .navigate(&fixture.uri_of(folder))
            .expect("valid folder");
        test.wait_for_listing(folder);
    }
    let back = navigation_button(&test, "back");

    let menu = test
        .window
        .popup_history_menu(back.upcast_ref(), Direction::Backward)
        .expect("Back has a menu");

    // Each folder by its name, as its tab is titled, not by its path.
    assert_eq!(menu.row_labels(), ["Documents".to_owned(), root_title(&fixture)]);
    menu.popdown();
    assert!(test
        .window
        .popup_history_menu(back.upcast_ref(), Direction::Forward)
        .is_none());
    let two_back = (-2_i32).to_variant();
    WidgetExt::activate_action(&test.window, "win.go-history", Some(&two_back)).expect("the action");
    test.wait_for_listing("two steps back");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    let forward = test.window.history_menu_entries(Direction::Forward);
    assert_eq!(forward.len(), 2, "both steps are ahead now");
}

/// parity: NAV-007
#[gtk::test]
fn a_middle_click_on_back_or_up_opens_its_target_in_a_background_tab() {
    let fixture = Fixture::standard();
    let test = window_one_step_in(&fixture);
    let middle_click = |action: &str| {
        let button = navigation_button(&test, action);
        middle_click_at(&button, (1.0, 1.0));
    };

    middle_click("back");
    middle_click("up");
    let back = navigation_button(&test, "back");
    let menu = test
        .window
        .popup_history_menu(back.upcast_ref(), Direction::Backward)
        .expect("Back has a menu");
    wait_until("the menu to show", || {
        menu.rows().iter().all(|row| row.height() > 0)
    });
    menu.middle_click_row(&root_title(&fixture));

    assert_eq!(test.window.tab_count(), 4);
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    let session = test.window.imp().session.borrow();
    let uris: Vec<&str> = session
        .tabs()
        .iter()
        .map(super::super::session::Tab::uri)
        .collect();
    assert_eq!(uris[1..], [fixture.uri(), fixture.uri(), fixture.uri()]);
}

/// parity: NAV-013
#[gtk::test]
fn refresh_names_its_folder_and_f5_and_ctrl_r_work_even_from_text_fields() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let refresh = navigation_button(&test, "refresh");
    let root = root_title(&fixture);
    assert_eq!(tooltip(&refresh), format!("Refresh \"{root}\""));

    let keys = application().accels_for_action("win.refresh");

    // Application accelerators run before the focused widget, so a text
    // field never keeps them (`onKey` handles F5 before its input check).
    // Ctrl+F5 is Windows' other Refresh key (CMD-039).
    assert_eq!(keys, ["F5", "<Control>r", "<Control>F5"]);
}

/// parity: NAV-015
#[gtk::test]
fn navigating_ends_the_search_prefix_and_address_editing_and_updates_the_frame() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.search_box().entry().set_text("Notes");
    wait_until("the filter", || test.names().len() == 2);
    test.window
        .imp()
        .search
        .borrow_mut()
        .set_scope(SearchScope::AllCachedFolders);
    test.window.folder_pane().focus_view();
    test.window.type_text("n");
    test.activate("location", None);

    test.activate("go-to", Some(&fixture.uri_of("Documents")));
    test.wait_for_listing("the subfolder");

    assert_eq!(test.window.search_box().entry().text().as_str(), "");
    assert_eq!(test.window.imp().search.borrow().scope(), SearchScope::ThisFolder);
    let typing = test.window.imp().typeahead.borrow().is_active(monotonic_now());
    assert!(!typing, "the typed prefix is gone");
    assert_eq!(test.window.address_bar().mode(), AddressMode::Crumbs);
    assert_eq!(test.window.title().as_deref(), Some("Documents - OpenXplorer"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let last = crumbs.last().and_then(ButtonExt::label);
    assert_eq!(last.as_deref(), Some("Documents"));
}

/// parity: NAV-038
#[gtk::test]
fn home_new_tabs_and_ctrl_t_open_the_real_home_folder_titled_home() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let home_row = test
        .window
        .sidebar()
        .list()
        .row_at_index(0)
        .expect("Home comes first");

    home_row.activate();
    test.wait_for_listing("the home folder");

    assert_eq!(test.window.current_uri(), Some(home_uri()));
    assert_eq!(test.window.title().as_deref(), Some("Home - OpenXplorer"));
    press_shortcut(&test, gdk::Key::t, gdk::ModifierType::CONTROL_MASK);
    test.wait_for_listing("the new tab");
    assert_eq!(test.window.tab_count(), 2);
    assert_eq!(test.window.current_uri(), Some(home_uri()));
    wait_until("a listed home folder", || test.window.load_error().is_none());
}

/// A location that turns out to be a file is replaced by its folder in
/// the history, so Back skips it; a share's target opens directly.
///
/// parity: NAV-009
#[gtk::test]
fn a_location_that_redirects_is_not_kept_as_its_own_history_step() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));

    test.window
        .navigate(&fixture.uri_of("Notes 2.txt"))
        .expect("valid location");
    wait_until("the file's folder", || {
        test.window.current_uri() == Some(fixture.uri())
    });
    test.wait_for_listing("the file's folder");
    test.window.go_history(Direction::Backward);
    test.wait_for_listing("the folder before");

    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    test.window.go_history(Direction::Forward);
    wait_until("forward to the folder", || {
        test.window.current_uri() == Some(fixture.uri())
    });
}

/// Pressing the mouse's Back side button over a folder row returns to the
/// previous folder without leaving GTK's pointer target stuck on the
/// removed row, so moving the pointer over the returned folder's items
/// still lights them up on hover without needing an extra click.
///
/// parity: NAV-003
#[gtk::test]
fn mouse_back_over_a_folder_row_keeps_hover_working() {
    use crate::test_support::harness::wait_for_frames;
    use crate::test_support::pointer::{screen_point, Button, Pointer};

    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Documents/Letters")).expect("fixture subfolder");
    let mut pointer = Pointer::connect();
    let test = window_one_step_in(&fixture);
    let view = test.window.folder_pane().input_widget();
    let owners = test.window.folder_pane().owners();
    let row_of = |position: u32| -> Option<gtk::Widget> {
        let cell = owners.file_cell_at(position, &view)?;
        let row = cell.parent()?.parent()?;
        (cell.width() > 0 && row.width() > 0).then_some(row)
    };
    wait_until("the subfolder's row to be laid out", || row_of(0).is_some());
    wait_for_frames(&test.window, 3);

    let sub_row = row_of(0).expect("Letters row");
    let sub_bounds = sub_row.compute_bounds(&view).expect("row bounds");
    let sub_center = (
        f64::from(sub_bounds.x() + sub_bounds.width() / 2.0),
        f64::from(sub_bounds.y() + sub_bounds.height() / 2.0),
    );
    let (x, y) = screen_point(&mut pointer, &view, sub_center, (8, 8));
    pointer.move_to(x, y);
    wait_until("the subfolder row to light up on hover", || {
        sub_row.state_flags().contains(gtk::StateFlags::PRELIGHT)
    });

    pointer.press(Button::Back);
    pointer.release(Button::Back);
    wait_until("mouse Back to return to the parent folder", || {
        test.window.current_uri() == Some(fixture.uri())
    });
    test.wait_for_listing("the folder before");
    wait_until("the parent folder's rows to be laid out", || {
        row_of(0).is_some() && row_of(1).is_some()
    });
    wait_for_frames(&test.window, 3);

    let target_row = row_of(1).expect("second row in parent folder");
    let target_bounds = target_row.compute_bounds(&view).expect("target row bounds");
    let target_center = (
        f64::from(target_bounds.x() + target_bounds.width() / 2.0),
        f64::from(target_bounds.y() + target_bounds.height() / 2.0),
    );
    let (tx, ty) = screen_point(&mut pointer, &view, target_center, (8, 8));
    pointer.move_to(tx, ty);
    wait_until("hovering a row after mouse Back to light it up", || {
        target_row.state_flags().contains(gtk::StateFlags::PRELIGHT)
    });

    // At the start of history, releasing Back must not close the command
    // palette by emitting a transient focus-loss notification.
    test.window.open_command_palette();
    wait_until("the command palette to open", || {
        test.window.command_palette().is_open()
    });
    pointer.press(Button::Back);
    pointer.release(Button::Back);
    wait_for_frames(&test.window, 2);
    assert!(
        test.window.command_palette().is_open(),
        "releasing mouse Back at the start of history keeps the command palette open"
    );
    test.window.close_command_palette(false);

    // Pressing mouse Back while an in-window dialog is open must not arm
    // navigation when the dialog closes before the button is released.
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("Documents");
    test.wait_for_listing("Documents");
    test.window.show_result_dialog("Operation stopped", "Done.");
    wait_until("the dialog", || test.window.dialog_layer().shown().is_some());
    pointer.press(Button::Back);
    let dialog = test.window.dialog_layer().shown().expect("the dialog is open");
    dialog.close();
    wait_until("the dialog to close", || {
        test.window.dialog_layer().shown().is_none()
    });
    pointer.release(Button::Back);
    wait_for_frames(&test.window, 2);
    assert_eq!(
        test.window.current_uri(),
        Some(fixture.uri_of("Documents")),
        "a Back press that started while a dialog was open does not navigate on release"
    );
}

/// Right after Back or Up the folder's rows are there, but the item and
/// the place it was left at come back only when the listing ends. A key
/// pressed in between, which GTK starts from the first file, is let go, so
/// what comes back is the item left, and Delete can take no other.
///
/// parity: NAV-008, NAV-011
#[gtk::test]
fn a_key_before_the_folder_is_back_does_not_select_its_first_file() {
    let fixture = Fixture::with_files(3000);
    let last = 2999;
    std::fs::create_dir(fixture.path("zz last")).expect("a folder");
    let selected = |test: &TestWindow| test.window.folder_model().selected_positions();
    for (view, key) in [
        ("details", gdk::Key::Down),
        ("details", gdk::Key::Home),
        ("extra-large", gdk::Key::Down),
        ("small", gdk::Key::space),
    ] {
        for goes_up in [false, true] {
            let test = TestWindow::open(&fixture.uri());
            test.activate("view", Some(view));
            // Its one folder comes first in the list, the files after it.
            let left = if goes_up { 0 } else { last };
            let pane = test.window.folder_pane();
            wait_until("all rows", || test.window.folder_model().n_items() == 3001);
            pane.select_and_reveal(left);
            pane.focus_view();
            let folder = fixture.uri_of("zz last");
            test.window.navigate(&folder).expect("the folder inside");
            test.wait_for_listing("the folder inside");
            if goes_up {
                test.window.go_up();
            } else {
                test.window.go_history(Direction::Backward);
            }
            // One event at a time: the listing ends soon after its rows come.
            while test.window.folder_model().n_items() == 0 {
                glib::MainContext::default().iteration(true);
            }
            let is_returning = test
                .window
                .imp()
                .session
                .borrow()
                .active()
                .is_some_and(crate::window::session::Tab::returns_to_a_place);
            assert!(is_returning, "{view}: still listing");
            for _ in 0..3 {
                super::selection::press_key(&test, key, gdk::ModifierType::empty());
            }
            assert_eq!(selected(&test), Vec::<u32>::new(), "{view} {key:?}: let go");
            test.wait_for_listing("the folder again");
            assert_eq!(selected(&test), [left], "{view} {key:?}: the item left");
            super::selection::press_key(&test, gdk::Key::Home, gdk::ModifierType::empty());
            assert_eq!(selected(&test), [0], "{view}: keys work again");
        }
    }
}

/// A Space typed in a prefix while the folder is coming back is text of the
/// prefix, as at any other time: it is left to the input method. Without a
/// prefix, or with Ctrl, it is let go.
///
/// parity: NAV-008, SEL-023
#[gtk::test]
fn a_space_in_a_typed_prefix_counts_before_the_folder_is_back() {
    let fixture = Fixture::with_files(3000);
    std::fs::create_dir(fixture.path("zz last")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    wait_until("all rows", || test.window.folder_model().n_items() == 3001);
    let pane = test.window.folder_pane();
    pane.select_and_reveal(2999);
    pane.focus_view();
    test.window
        .navigate(&fixture.uri_of("zz last"))
        .expect("the folder inside");
    test.wait_for_listing("the folder inside");
    test.window.go_history(Direction::Backward);
    while test.window.folder_model().n_items() == 0 {
        glib::MainContext::default().iteration(true);
    }
    let stops = |key, modifiers| super::selection::view_handles_key(&test, key, modifiers);
    assert!(stops(gdk::Key::space, gdk::ModifierType::empty()), "no prefix");

    test.window.type_text("my");
    assert!(
        test.window.folder_model().first_selected().is_none(),
        "nothing matches yet"
    );
    assert!(
        stops(gdk::Key::space, gdk::ModifierType::CONTROL_MASK),
        "Ctrl+Space"
    );
    test.window.type_text("my");
    assert!(
        !stops(gdk::Key::space, gdk::ModifierType::empty()),
        "text of the prefix"
    );

    // What the input method gets of the keys that are let go: all but a
    // Space that is neither text nor part of a composition.
    let offered = |key, modifiers, is_composing| {
        let was_offered = std::cell::Cell::new(false);
        let is_let_go = test.window.lets_early_key_go(key, modifiers, is_composing, || {
            was_offered.set(true);
            true
        });
        assert!(is_let_go, "{key:?} never reaches the list");
        was_offered.get()
    };
    let none = gdk::ModifierType::empty();
    for key in [
        gdk::Key::Return,
        gdk::Key::KP_Enter,
        gdk::Key::ISO_Enter,
        gdk::Key::Up,
        gdk::Key::Down,
        gdk::Key::Left,
        gdk::Key::KP_Right,
        gdk::Key::Page_Down,
        gdk::Key::Home,
        gdk::Key::End,
    ] {
        assert!(offered(key, none, true) && offered(key, none, false), "{key:?}");
    }
    assert!(offered(gdk::Key::space, none, true), "it ends a composition");
    assert!(offered(gdk::Key::Return, gdk::ModifierType::SHIFT_MASK, true));
    test.window.type_text("m");
    assert!(!offered(gdk::Key::space, gdk::ModifierType::CONTROL_MASK, false));

    // Not closed in the middle of the listing.
    test.wait_for_listing("the folder again");
}
