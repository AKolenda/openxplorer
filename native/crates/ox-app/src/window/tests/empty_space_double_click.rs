// SPDX-License-Identifier: AGPL-3.0-only
//! A double-click on the empty space of the file view, as Settings › Files
//! & folders › "Double-click on empty space" chooses: nothing, as in
//! Windows 11, Go up one folder or Select all. The clicks come from a real
//! pointer on check.py's private display, so GTK's own click gesture counts
//! them with the desktop's double-click time and distance, and the views'
//! other gestures (the click that clears the selection, the rubber band)
//! take their part as they do for the user.

use std::time::Duration;

use gtk::prelude::*;
use ox_core::location::{file_uri, same_location};
use ox_core::settings::{EmptySpaceDoubleClick, PreferencesUpdate};

use super::pointer_feedback::points_round_an_icon;
use super::right_drag::{blank_on_screen, PROBE};
use super::selection::show_view;
use crate::test_support::harness::{wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};
use crate::window::folder_pane::PanePage;
use crate::window::widget_tree::children;

/// Longer than the double-click time, so the next press starts a new
/// click.
const APART: Duration = Duration::from_millis(700);

/// The views tried: Details and an icon size that leaves blank space
/// below the standard folder's items.
const VIEWS: [&str; 2] = ["details", "medium"];

/// Saves `choice` for a double-click on empty space.
fn choose(test: &TestWindow, choice: EmptySpaceDoubleClick) {
    test.change_preferences(&PreferencesUpdate {
        empty_space_double_click: Some(choice),
        ..PreferencesUpdate::default()
    });
}

/// Double-clicks the primary button at `at` on the screen, apart from any
/// earlier click.
fn double_click_at(pointer: &mut Pointer, at: (i32, i32)) {
    wait_for(APART);
    pointer.move_to(at.0, at.1);
    pointer.double_tap(Button::Primary);
}

/// Gives the window time to run whatever the double-click started.
fn settle() {
    wait_for(Duration::from_millis(300));
}

/// Whether the window shows the folder `uri`.
fn shows(test: &TestWindow, uri: &str) -> bool {
    test.window
        .current_uri()
        .is_some_and(|current| same_location(&current, uri))
}

/// Opens the fixture's folder again in `view`, after Up left it.
fn back_in(test: &TestWindow, fixture: &Fixture, view: &str) {
    test.activate("back", None);
    wait_until("the folder again", || shows(test, &fixture.uri()));
    test.wait_for_listing("the folder's items");
    show_view(test, view);
}

/// With the default choice a double-click on empty space does nothing
/// more than its clicks: the selection is cleared, as a click there does,
/// and the folder stays, as in Windows 11 File Explorer.
#[gtk::test]
fn a_double_click_on_empty_space_does_nothing_by_default() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    let preferences = test.window.context().settings_data().preferences;
    assert_eq!(
        preferences.empty_space_double_click,
        EmptySpaceDoubleClick::Nothing
    );
    for view in VIEWS {
        show_view(&test, view);
        test.window.folder_model().select_only(1);
        let blank = blank_on_screen(&mut pointer, &test);
        double_click_at(&mut pointer, blank);
        settle();
        assert!(shows(&test, &fixture.uri()), "{view}: the folder stays");
        assert!(
            test.selected_names().is_empty(),
            "{view}: the click clears the selection and nothing selects all"
        );
    }
}

/// "Select all" selects every item, as Ctrl+A does, in Details and the
/// icon views, and in search results; a single click on empty space still
/// clears the selection.
#[gtk::test]
fn select_all_selects_every_item_in_folders_and_search_results() {
    let fixture = Fixture::standard();
    std::fs::write(fixture.path("Documents/notes inside.txt"), b"x").expect("fixture file");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    choose(&test, EmptySpaceDoubleClick::SelectAll);
    let all_selected = || {
        let mut names = test.names();
        let mut selected = test.selected_names();
        names.sort();
        selected.sort();
        !names.is_empty() && selected == names
    };
    for view in VIEWS {
        show_view(&test, view);
        let blank = blank_on_screen(&mut pointer, &test);
        double_click_at(&mut pointer, blank);
        wait_until("every item to be selected", all_selected);
        assert!(shows(&test, &fixture.uri()), "{view}: the folder stays");

        wait_for(APART);
        pointer.move_to(blank.0, blank.1);
        pointer.tap(Button::Primary);
        settle();
        assert!(
            test.selected_names().is_empty(),
            "{view}: a single click on empty space still clears the selection"
        );
    }

    test.search_for("notes");
    wait_until("the result inside Documents", || {
        test.names().contains(&"notes inside.txt".to_owned())
    });
    show_view(&test, "details");
    let blank = blank_on_screen(&mut pointer, &test);
    double_click_at(&mut pointer, blank);
    wait_until("every result to be selected", all_selected);
}

/// "Go up one folder" opens the folder that contains this one, as Up
/// (Alt+Up) does, in Details and the icon views.
#[gtk::test]
fn go_up_opens_the_folder_above_as_up_does() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    choose(&test, EmptySpaceDoubleClick::GoUp);
    let above = file_uri(fixture.root().parent().expect("the fixture has a parent"));
    for view in VIEWS {
        show_view(&test, view);
        let blank = blank_on_screen(&mut pointer, &test);
        double_click_at(&mut pointer, blank);
        wait_until("the folder above", || shows(&test, &above));
        back_in(&test, &fixture, view);
    }

    // A second press held past the double-click time still goes up once
    // it is released.
    let blank = blank_on_screen(&mut pointer, &test);
    wait_for(APART);
    pointer.move_to(blank.0, blank.1);
    pointer.tap(Button::Primary);
    pointer.press(Button::Primary);
    wait_for(APART);
    pointer.release(Button::Primary);
    wait_until("the folder above after a held second press", || {
        shows(&test, &above)
    });
}

/// Only a double-click wholly on empty space counts: not one whose first
/// press was on an item, not one on the column titles, and not a rubber
/// band dragged from its second press.
#[gtk::test]
fn only_a_double_click_wholly_on_empty_space_goes_up() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    choose(&test, EmptySpaceDoubleClick::GoUp);
    show_view(&test, "details");
    let pane = test.window.folder_pane();
    let view = pane.view_widget();

    // The first press on the last row, the second just below it, within
    // the double-click distance.
    let last = pane.model().n_items() - 1;
    let cell = pane
        .owners()
        .file_cell_at(last, &view)
        .expect("the last row is shown");
    let name = cell.compute_bounds(&view).expect("the name is laid out");
    let row = pane.owners().widget_at(last).expect("the last row is shown");
    let row = row.compute_bounds(&view).expect("the row is laid out");
    let x = f64::from(name.x()) + 30.0;
    let bottom = f64::from(row.y() + row.height());
    let (on_item, below) = ((x, bottom - 2.0), (x, bottom + 2.0));
    assert!(
        !test.window.is_blank_space(&view, on_item.0, on_item.1),
        "on the row"
    );
    assert!(
        test.window.is_blank_space(&view, below.0, below.1),
        "below the rows"
    );
    let on_item = screen_point(&mut pointer, &view, on_item, PROBE);
    let below = screen_point(&mut pointer, &view, below, PROBE);
    wait_for(APART);
    pointer.move_to(on_item.0, on_item.1);
    pointer.press(Button::Primary);
    pointer.release(Button::Primary);
    pointer.move_to(below.0, below.1);
    pointer.press(Button::Primary);
    pointer.release(Button::Primary);
    settle();
    assert!(
        shows(&test, &fixture.uri()),
        "a double-click begun on an item does not go up"
    );

    // The column titles.
    let details = pane.details().column_view();
    let header = children(details)
        .find(|child| child.css_name() == "header")
        .expect("the details view has a header");
    let titles = header.compute_bounds(&view).expect("the header is laid out");
    let on_titles = (
        f64::from(titles.x() + titles.width()) - 20.0,
        f64::from(titles.y() + titles.height() / 2.0),
    );
    let on_titles = screen_point(&mut pointer, &view, on_titles, PROBE);
    double_click_at(&mut pointer, on_titles);
    settle();
    assert!(
        shows(&test, &fixture.uri()),
        "a double-click on the column titles does not go up"
    );

    // A band dragged from the second press.
    let blank = blank_on_screen(&mut pointer, &test);
    wait_for(APART);
    pointer.move_to(blank.0, blank.1);
    pointer.tap(Button::Primary);
    pointer.press(Button::Primary);
    pointer.glide(blank, (blank.0 + 40, blank.1 - 40), 8);
    pointer.release(Button::Primary);
    settle();
    assert!(
        shows(&test, &fixture.uri()),
        "a band dragged from the second press does not go up"
    );

    // And a double-click there still does.
    double_click_at(&mut pointer, blank);
    wait_until("the folder above", || {
        shows(&test, &file_uri(fixture.root().parent().expect("a parent")))
    });
}

/// A click right after a short rubber band, both within the double-click
/// time and distance, is no double-click on empty space: GTK counts the
/// band's press as the first click, but the band took it.
#[gtk::test]
fn a_click_after_a_short_band_does_not_go_up() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    choose(&test, EmptySpaceDoubleClick::GoUp);
    for view in VIEWS {
        show_view(&test, view);
        let blank = blank_on_screen(&mut pointer, &test);
        let moved = (blank.0 + 3, blank.1 - 3);
        wait_for(APART);
        pointer.move_to(blank.0, blank.1);
        pointer.press(Button::Primary);
        pointer.glide(blank, moved, 3);
        pointer.release(Button::Primary);
        pointer.tap(Button::Primary);
        settle();
        assert!(
            shows(&test, &fixture.uri()),
            "{view}: a band and a click do not go up"
        );
    }
}

/// Between two icons, where a press is the rubber band's at once, a
/// double-click is on empty space too.
#[gtk::test]
fn a_double_click_between_two_icons_selects_all() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    choose(&test, EmptySpaceDoubleClick::SelectAll);
    show_view(&test, "large");
    wait_for_frames(&test.window, 3);
    let view = test.window.folder_pane().input_widget();
    let [_, between, _] = points_round_an_icon(&test, &view);
    assert!(test.window.is_blank_space(&view, between.0, between.1));
    let between = screen_point(&mut pointer, &view, between, PROBE);
    double_click_at(&mut pointer, between);
    wait_until("every item to be selected", || {
        test.selected_names().len() == test.names().len()
    });
}

/// A double-click goes up from an empty folder, whose list shows a note,
/// and from a search without matches, which shows a page with its message
/// instead of the list, as Up does from both.
#[gtk::test]
fn go_up_works_in_an_empty_folder_and_a_search_without_matches() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Empty")).expect("an empty fixture folder");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri_of("Empty"));
    choose(&test, EmptySpaceDoubleClick::GoUp);
    test.wait_for_listing("the empty folder");
    wait_for_frames(&test.window, 3);
    let blank = blank_on_screen(&mut pointer, &test);
    double_click_at(&mut pointer, blank);
    wait_until("the folder above the empty one", || shows(&test, &fixture.uri()));

    test.wait_for_listing("the folder");
    test.window.search_box().entry().set_text("zzz-no-such-item");
    wait_until("the no-matches page", || {
        !test.window.is_loading() && test.window.folder_pane().page() == Some(PanePage::Empty)
    });
    wait_for_frames(&test.window, 3);
    let blank = blank_on_screen(&mut pointer, &test);
    double_click_at(&mut pointer, blank);
    let above = file_uri(fixture.root().parent().expect("the fixture has a parent"));
    wait_until("the folder above the search", || shows(&test, &above));
}
