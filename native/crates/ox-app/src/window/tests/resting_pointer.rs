// SPDX-License-Identifier: AGPL-3.0-only
//! Clicks with a pointer that rests on the list while the keyboard opens a
//! folder, goes back, changes tab or scrolls: the press goes to the item
//! under the pointer now (`window/resting_pointer.rs`). A real pointer
//! on check.py's private display, as GTK itself loses track of it.

use std::fs;

use gtk::gdk;
use gtk::prelude::*;
use ox_core::settings::PreferencesUpdate;

use super::right_drag::item_on_screen;
use super::single_click::{pause, single_click};
use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{Button, Pointer};

/// Goes to `uri` as Enter on a folder does, and waits until it is drawn.
fn go(test: &TestWindow, uri: &str) {
    test.window.navigate_or_report(uri);
    wait_until("the folder to open", || {
        test.window.current_uri().as_deref() == Some(uri) && !test.window.is_loading()
    });
    wait_for_frames(&test.window, 6);
}

/// In Details, List and icons, after a folder opened under a resting
/// pointer: a click selects the item there, a right-click opens that
/// item's menu and a double-click opens it. So does a click after the
/// list scrolled under the pointer.
///
/// parity: SEL-001
#[gtk::test]
fn a_click_reaches_the_item_that_came_under_a_resting_pointer() {
    let fixture = Fixture::standard();
    let folder = fixture.path("Many");
    fs::create_dir(&folder).expect("fixture subfolder");
    for number in 0..300 {
        fs::write(folder.join(format!("File {number:03}.txt")), b"text").expect("a file");
    }
    let many = fixture.uri_of("Many");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&many);
    for view in ["details", "compact", "large"] {
        test.activate("view", Some(view));
        wait_for_frames(&test.window, 6);
        let (x, y) = item_on_screen(&mut pointer, &test, "File 001.txt");
        // The item in the next row, below or, in the sideways List view,
        // none.
        let below = (2..12)
            .map(|number| format!("File {number:03}.txt"))
            .map(|name| (item_on_screen(&mut pointer, &test, &name), name))
            .find(|(point, _)| view != "compact" && point.0 == x && point.1 > y);
        // Rests on the item, then opens the folder from the keyboard.
        let reopen = |pointer: &mut Pointer| {
            pointer.move_to(x - 4, y);
            pointer.move_to(x, y);
            go(&test, &fixture.uri());
            go(&test, &many);
            test.window.folder_model().select_none();
        };

        reopen(&mut pointer);
        pointer.tap(Button::Primary);
        wait_until(&format!("{view}: the click selects"), || {
            test.selected_names() == ["File 001.txt"]
        });
        pause();

        reopen(&mut pointer);
        let opened = test.context.recorded_launches().len();
        pointer.double_tap(Button::Primary);
        wait_until(&format!("{view}: the double-click opens"), || {
            test.context.recorded_launches().len() == opened + 1
        });
        pause();

        reopen(&mut pointer);
        pointer.tap(Button::Secondary);
        wait_until(&format!("{view}: the right-click selects"), || {
            test.selected_names() == ["File 001.txt"] && test.window.context_menu().is_visible()
        });
        pointer.tap_key(gdk::Key::Escape);
        wait_until("the menu to close", || !test.window.context_menu().is_visible());
        pause();

        let Some(((_, below_y), below)) = below else {
            continue;
        };
        reopen(&mut pointer);
        let pane = test.window.folder_pane();
        let adjustment = if view == "details" {
            pane.details().vadjustment()
        } else {
            pane.icon_view().scroll_adjustment()
        };
        adjustment.set_value(f64::from(below_y - y));
        wait_for_frames(&test.window, 6);
        pointer.tap(Button::Primary);
        wait_until(&format!("{view}: the click after scrolling selects"), || {
            test.selected_names() == [below.as_str()]
        });
        pause();
    }
}

/// With single-click on, the folder opened under a resting pointer does
/// not have the item there selected: only the pointer's own movement
/// points at one.
///
/// parity: SEL-018
#[gtk::test]
fn a_folder_opened_under_a_resting_pointer_selects_nothing_by_pointing() {
    let fixture = Fixture::standard();
    let folder = fixture.path("Letters");
    fs::create_dir(&folder).expect("fixture subfolder");
    for number in 0..5 {
        fs::write(folder.join(format!("File {number}.txt")), b"text").expect("a file");
    }
    let letters = fixture.uri_of("Letters");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&letters);
    single_click(&test, PreferencesUpdate::default());
    let (x, y) = item_on_screen(&mut pointer, &test, "File 1.txt");
    pointer.move_to(x, y);
    pause();

    go(&test, &fixture.uri());
    go(&test, &letters);
    test.window.folder_model().select_none();
    pause();
    assert!(test.selected_names().is_empty(), "{:?}", test.selected_names());

    pointer.move_to(x + 5, y);
    wait_until("pointing to select", || test.selected_names() == ["File 1.txt"]);
}

/// With "Show the item under the pointer" on, the details pane drops the
/// item the pointer rested on once the list scrolls it away, over blank
/// space or over another item, which only the pointer's own movement
/// follows. A selection made from the keyboard then shows at once.
///
/// parity: PROP-010
#[gtk::test]
fn the_details_pane_drops_an_item_scrolled_away_from_a_resting_pointer() {
    let fixture = Fixture::standard();
    let folder = fixture.path("Many");
    fs::create_dir(&folder).expect("fixture subfolder");
    for number in 0..200 {
        fs::write(folder.join(format!("File {number:03}.txt")), b"text").expect("a file");
    }
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri_of("Many"));
    super::support::show_file_name_extensions(&test);
    test.open_details_pane();
    test.activate("view", Some("large"));
    wait_for_frames(&test.window, 6);
    let pane = test.window.details_pane();
    pane.toggle_option("follow-hover");
    let view = test.window.folder_pane().input_widget();
    let adjustment = test.window.folder_pane().icon_view().scroll_adjustment();
    let (x, y) = item_on_screen(&mut pointer, &test, "File 001.txt");
    let rest = |pointer: &mut Pointer| {
        adjustment.set_value(0.0);
        test.window.folder_model().select_none();
        wait_for_frames(&test.window, 6);
        pointer.move_to(x - 4, y);
        pointer.move_to(x, y);
        wait_until("the pane to follow the pointer", || {
            pane.shown_name() == "File 001.txt"
        });
    };
    rest(&mut pointer);
    let item = test.window.folder_pane().owners();
    let bounds = item
        .file_cell_at(test.position_of("File 001.txt"), &view)
        .and_then(|cell| cell.compute_bounds(&view))
        .expect("the item is laid out");
    let at = (
        f64::from(bounds.x()) + 30.0,
        f64::from(bounds.y() + bounds.height() / 2.0),
    );
    // The first offsets that bring blank space and another item there.
    let mut offsets = [None, None];
    for step in 1..60 {
        let offset = f64::from(step) * 5.0;
        adjustment.set_value(offset);
        wait_for_frames(&test.window, 2);
        match item.position_at(&view, at.0, at.1) {
            None => offsets[0] = offsets[0].or(Some(offset)),
            Some(position) if position != test.position_of("File 001.txt") => {
                offsets[1] = offsets[1].or(Some(offset + 20.0));
            }
            Some(_) => {}
        }
    }

    for (what, offset) in ["blank space", "another item"].into_iter().zip(offsets) {
        rest(&mut pointer);
        adjustment.set_value(offset.unwrap_or_else(|| panic!("{what} comes under the pointer")));
        wait_until(&format!("{what}: the item to be dropped"), || {
            pane.shown_name().ends_with(" items)")
        });
        wait_for_frames(&test.window, 6);
        assert!(pane.shown_name().ends_with(" items)"), "{what} is not followed");
        test.select_named("File 007.txt");
        wait_until(&format!("{what}: the selection to show"), || {
            pane.shown_name() == "File 007.txt"
        });
    }
}

/// The scroll bar shows for the pointer's own movement, not once a file
/// changed or a folder opened under a resting pointer: fading it in and
/// out kept the window drawing for two seconds each time.
///
/// parity: SEL-001
#[gtk::test]
fn the_scroll_bar_stays_away_while_the_pointer_rests() {
    let fixture = Fixture::standard();
    let folder = fixture.path("Many");
    fs::create_dir(&folder).expect("fixture subfolder");
    for number in 0..200 {
        fs::write(folder.join(format!("File {number:03}.txt")), b"text").expect("a file");
    }
    let many = fixture.uri_of("Many");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&many);
    for view in ["details", "large"] {
        test.activate("view", Some(view));
        wait_for_frames(&test.window, 6);
        let bar = || {
            let view = test.window.folder_pane().input_widget();
            let scroller = view
                .ancestor(gtk::ScrolledWindow::static_type())
                .and_downcast::<gtk::ScrolledWindow>()
                .expect("the view scrolls");
            scroller.vscrollbar().opacity()
        };
        let (x, y) = item_on_screen(&mut pointer, &test, "File 001.txt");
        pointer.move_to(x - 4, y);
        pointer.move_to(x, y);
        wait_until(&format!("{view}: the bar for a movement"), || bar() > 0.0);
        wait_until(&format!("{view}: the bar to fade out"), || bar() == 0.0);

        let added = format!("File 001 {view}.txt");
        fs::write(folder.join(&added), b"text").expect("a file");
        wait_until("the new file", || test.names().contains(&added));
        wait_for_frames(&test.window, 10);
        assert!(bar() == 0.0, "{view}: a new file shows no bar");
        go(&test, &fixture.uri());
        go(&test, &many);
        wait_for_frames(&test.window, 10);
        assert!(bar() == 0.0, "{view}: an opened folder shows no bar");

        pointer.move_to(x - 4, y);
        wait_until(&format!("{view}: the bar for the next movement"), || bar() > 0.0);
    }
}
