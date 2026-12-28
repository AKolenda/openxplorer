// SPDX-License-Identifier: AGPL-3.0-only
//! Item check boxes in a real window, as Windows 11's (SEL-014): each item
//! has a check box that is checked while it is selected and selects or
//! deselects it alone; it shows while its row or tile is hovered or
//! selected; the Details header has one that selects all or none; and
//! View > Item check boxes turns them all on or off, saved for every
//! window. They are off by default, so the tests below turn them on.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::{PreferencesUpdate, Settings};

use super::geometry::laid_out;
use super::icons::pixel_rows;
use super::right_drag::PROBE;
use crate::folder_view::cells::FileCell;
use crate::test_support::harness::{wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Pointer};

/// `test` with item check boxes turned on through View > Item check
/// boxes, once the window has laid them out.
fn with_check_boxes(test: TestWindow) -> TestWindow {
    test.activate("item-check-boxes", None);
    assert_eq!(toggle_is_on(&test), Some(true));
    // The toggle saves its choice off the main thread: a save finishing
    // after a test changed the file itself would write the choice back.
    wait_until("the check boxes to be saved", || {
        test.context.settings_data().preferences.selection_marker
    });
    wait_for_frames(&test.window, 3);
    test
}

/// `test` with item check boxes turned off again.
fn without_check_boxes(test: TestWindow) -> TestWindow {
    test.activate("item-check-boxes", None);
    assert_eq!(toggle_is_on(&test), Some(false));
    wait_until("the choice to be saved", || {
        !test.context.settings_data().preferences.selection_marker
    });
    test
}

/// The selected positions, in order.
fn selected(test: &TestWindow) -> Vec<u32> {
    test.window.folder_model().selected_positions()
}

/// The cell at `position` of the view shown.
fn cell_at(test: &TestWindow, position: u32) -> FileCell {
    let pane = test.window.folder_pane();
    pane.owners()
        .file_cell_at(position, &pane.view_widget())
        .expect("on screen")
}

/// Whether the window's Item check boxes toggle is checked.
fn toggle_is_on(test: &TestWindow) -> Option<bool> {
    test.window
        .lookup_action("item-check-boxes")?
        .state()?
        .get::<bool>()
}

/// The row or tile widget `cell` sits in: the ancestor whose state the
/// stylesheet's `:hover` and `:selected` read.
fn row_of(cell: &FileCell) -> gtk::Widget {
    std::iter::successors(cell.parent(), WidgetExt::parent)
        .find(|widget| matches!(widget.css_name().as_str(), "row" | "child"))
        .expect("a cell sits in a row or a tile")
}

/// How many pixels of `cell`'s check box, as it paints itself with its
/// stylesheet opacity, are covered at least half: none while the box is
/// transparent. (A painting of the whole cell is cropped to what draws,
/// so its pixels cannot be matched to the box's place.)
fn check_ink(cell: &FileCell) -> usize {
    ink_of(&cell.item_check())
}

/// How many pixels of `check`, as it paints itself, are covered at least
/// half.
fn ink_of(check: &gtk::CheckButton) -> usize {
    wait_for_frames(&check.root().expect("on a window"), 3);
    let paintable = gtk::WidgetPaintable::new(Some(check));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(check.width()), f64::from(check.height()));
    let Some(node) = snapshot.to_node() else {
        return 0;
    };
    let renderer = check
        .native()
        .and_then(|native| native.renderer())
        .expect("a drawn window");
    let texture = renderer.render_texture(&node, None::<&gtk::graphene::Rect>);
    pixel_rows(&texture)
        .concat()
        .iter()
        .filter(|pixel| pixel[3] >= 128)
        .count()
}

/// Delivers a primary click on `check` to every click handler it has,
/// GTK's and the app's, presses then releases, as a click reaches them.
/// (Only the pointer itself, which tests cannot move, is left out.)
fn click(check: &gtk::CheckButton) {
    let clicks: Vec<gtk::GestureClick> = check
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
        .collect();
    assert!(clicks.len() >= 2, "GTK's click and the box's own");
    for gesture in &clicks {
        gesture.emit_by_name::<()>("pressed", &[&1_i32, &4.0_f64, &4.0_f64]);
    }
    for gesture in &clicks {
        gesture.emit_by_name::<()>("released", &[&1_i32, &4.0_f64, &4.0_f64]);
    }
}

/// Clicking an item's check box selects it and keeps the rest of the
/// selection, as a Ctrl+click does; clicking again deselects it alone.
/// The box is checked exactly while its item is selected, however it was
/// selected.
///
/// parity: SEL-014
#[gtk::test]
fn an_item_check_box_selects_its_item_alone() {
    let fixture = Fixture::standard();
    let test = with_check_boxes(TestWindow::open(&fixture.uri()));
    let pane = test.window.folder_pane();
    pane.model().select_only(1);
    let check = cell_at(&test, 2).item_check();
    assert!(!check.is_active());
    assert!(
        cell_at(&test, 1).item_check().is_active(),
        "a selected item is checked"
    );

    // A click asks the box for the other state.
    check.set_active(true);
    assert_eq!(selected(&test), [1, 2]);
    assert!(check.is_active());
    check.set_active(false);
    assert_eq!(selected(&test), [1]);
    assert!(!check.is_active());

    // A real click: every click handler on the box hears the press and
    // the release, GTK's own as well as the app's. The box must toggle
    // once, not twice (which selected the item and deselected it again).
    click(&check);
    assert_eq!(selected(&test), [1, 2], "a click keeps the rest of the selection");
    click(&check);
    assert_eq!(selected(&test), [1], "a second click deselects it alone");

    pane.model().select_all();
    assert!(check.is_active(), "Select all checks every box");
    pane.model().select_none();
    assert!(!check.is_active());
}

/// The box keeps its room but shows only while its row is hovered,
/// anywhere on it, with Ctrl held, or its item is selected; on a tile it
/// sits on the icon's corner and shows the same way.
///
/// parity: SEL-014
#[gtk::test]
fn an_item_check_box_shows_on_hover_and_while_selected() {
    let fixture = Fixture::standard();
    let test = with_check_boxes(laid_out(&fixture.uri()));
    test.window.hold_ctrl(true);
    for view in ["details", "large", "tiles"] {
        test.activate("view", Some(view));
        wait_for_frames(&test.window, 3);
        let cell = cell_at(&test, 2);
        let row = row_of(&cell);
        assert!(
            cell.item_check().is_visible(),
            "{view}: on by default, as in Windows 11"
        );
        assert_eq!(
            check_ink(&cell),
            0,
            "{view}: hidden while not hovered or selected"
        );

        // The pointer on the item lights its row or tile and the cell in
        // it; the icon sizes, Tiles and Content follow the cell, which is
        // the item there (cell_owners.rs, highlight_of).
        row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        cell.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        assert!(check_ink(&cell) > 0, "{view}: shown while its row is hovered");
        row.unset_state_flags(gtk::StateFlags::PRELIGHT);
        cell.unset_state_flags(gtk::StateFlags::PRELIGHT);
        assert_eq!(check_ink(&cell), 0, "{view}: hidden again");

        test.window.folder_pane().model().select_only(2);
        assert!(check_ink(&cell) > 0, "{view}: shown, checked, while selected");
        test.window.folder_pane().model().select_none();
    }
    // In Details the box comes first, before the icon.
    test.activate("view", Some("details"));
    wait_for_frames(&test.window, 3);
    let cell = cell_at(&test, 2);
    assert_eq!(cell.first_child(), Some(cell.item_check().upcast()));
}

/// The box before the Name title is clear with nothing selected, mixed
/// (a minus) with some items selected and checked with all. Clicking it
/// with nothing selected selects every item; clicking it with some or all
/// selected selects none.
///
/// parity: SEL-014
#[gtk::test]
fn the_header_check_box_selects_all_or_none() {
    let fixture = Fixture::standard();
    let test = with_check_boxes(TestWindow::open(&fixture.uri()));
    let pane = test.window.folder_pane();
    let model = pane.model();
    let check = pane.details().select_all_check().expect("a select-all box");
    wait_for_frames(&test.window, 3);
    let total = model.selection().n_items();
    assert!(total > 2);
    let name_title = crate::folder_view::column_titles::title_buttons(pane.details().column_view())
        .into_iter()
        .next()
        .expect("a Name title");
    assert!(check.is_ancestor(&name_title), "before the Name title");
    assert!(!check.is_active() && !check.is_inconsistent());
    assert_eq!(ink_of(&check), 0, "hidden with nothing selected");
    let header = name_title.parent().expect("the title row");
    header.set_state_flags(gtk::StateFlags::PRELIGHT, false);
    assert!(ink_of(&check) > 0, "shown while the pointer is on the titles");
    header.unset_state_flags(gtk::StateFlags::PRELIGHT);

    model.select_only(1);
    assert!(check.is_inconsistent() && !check.is_active(), "mixed with some");
    assert!(ink_of(&check) > 0, "shown, mixed, while some are selected");
    // A click on the minus takes the selection away.
    click(&check);
    assert!(selected(&test).is_empty(), "the minus selects none");
    assert!(!check.is_active() && !check.is_inconsistent());
    // A click on the clear box selects every item.
    click(&check);
    assert_eq!(selected(&test).len(), usize::try_from(total).expect("few items"));
    assert!(check.is_active() && !check.is_inconsistent(), "checked with all");
    // A click on the checked box selects none.
    click(&check);
    assert!(selected(&test).is_empty());
}

/// Item check boxes are off by default, as the owner asked: a selected
/// item is only highlighted. View > Item check boxes gives every item its
/// box, and the header its select-all box, and saves the choice; turned
/// off again, they take no room.
///
/// parity: SEL-014
#[gtk::test]
fn view_item_check_boxes_are_off_by_default_and_turn_on_and_off() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    assert_eq!(
        toggle_is_on(&test),
        Some(false),
        "off by default: a selected item is only highlighted"
    );
    let cell = cell_at(&test, 1);
    let header = test
        .window
        .folder_pane()
        .details()
        .select_all_check()
        .expect("a select-all box");
    assert!(!cell.item_check().is_visible() && !header.is_visible());

    test.activate("item-check-boxes", None);
    assert_eq!(toggle_is_on(&test), Some(true));
    assert!(cell.item_check().is_visible() && header.is_visible());
    wait_until("the choice to be saved", || {
        test.context.settings_data().preferences.selection_marker
    });

    test.activate("item-check-boxes", None);
    assert!(!cell.item_check().is_visible() && !header.is_visible());
    wait_until("the choice to be saved", || {
        !test.context.settings_data().preferences.selection_marker
    });
}

/// Whether a press at the middle of `cell`'s check box reaches the box.
fn press_hits_check(cell: &FileCell) -> bool {
    let check = cell.item_check();
    let bounds = check.compute_bounds(cell).expect("laid out");
    let (x, y) = (
        bounds.x() + bounds.width() / 2.0,
        bounds.y() + bounds.height() / 2.0,
    );
    cell.pick(f64::from(x), f64::from(y), gtk::PickFlags::DEFAULT)
        .is_some_and(|picked| picked == check.clone().upcast::<gtk::Widget>() || picked.is_ancestor(&check))
}

/// By default a hovered item's box waits for Ctrl, as the user asked:
/// without it the box stays transparent and a press there reaches the
/// row; with Ctrl held it shows and takes the press; once Ctrl is let go,
/// or the window loses focus, it goes again. A checked box shows either
/// way. With the setting off, hovering shows the box as before.
///
/// parity: SEL-014
#[gtk::test]
fn a_hovered_item_check_box_waits_for_ctrl() {
    let fixture = Fixture::standard();
    let test = with_check_boxes(laid_out(&fixture.uri()));
    assert!(
        test.context.settings_data().preferences.item_checks_on_ctrl,
        "on by default"
    );
    let cell = cell_at(&test, 2);
    let row = row_of(&cell);
    row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
    assert_eq!(check_ink(&cell), 0, "hidden while hovered without Ctrl");
    assert!(!press_hits_check(&cell), "a press reaches the row");

    test.window.hold_ctrl(true);
    assert!(check_ink(&cell) > 0, "shown while Ctrl is held");
    assert!(press_hits_check(&cell), "and takes the press");
    test.window.hold_ctrl(false);
    assert_eq!(check_ink(&cell), 0, "hidden once Ctrl is let go");

    test.window.folder_pane().model().select_only(2);
    assert!(check_ink(&cell) > 0, "a checked box shows without Ctrl");
    assert!(press_hits_check(&cell), "and takes the press that unchecks it");
    test.window.folder_pane().model().select_none();
    assert!(!press_hits_check(&cell), "unchecked, it waits for Ctrl again");

    let off = PreferencesUpdate {
        item_checks_on_ctrl: Some(false),
        ..PreferencesUpdate::default()
    };
    Settings::open(test.settings_directory())
        .update_preferences(&off)
        .expect("the settings file takes the change");
    test.context.reload_settings();
    wait_until("the window to follow", || press_hits_check(&cell));
    assert!(check_ink(&cell) > 0, "shown on hover alone with the setting off");
    row.unset_state_flags(gtk::StateFlags::PRELIGHT);
}

/// Counts how often `widget`'s CSS classes change from now on.
fn class_changes(widget: &impl IsA<gtk::Widget>) -> Rc<Cell<u32>> {
    let changes = Rc::new(Cell::new(0));
    let count = Rc::clone(&changes);
    widget.connect_css_classes_notify(move |_| count.set(count.get() + 1));
    changes
}

/// Ctrl, pressed for every Ctrl shortcut, never changes the window's
/// classes, which would style every row of every tab again. With check
/// boxes off it changes nothing at all, and with them on only the boxes,
/// once for each press and release, however many keys come in between.
///
/// parity: SEL-014
#[gtk::test]
fn ctrl_changes_no_class_of_the_window() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let window = class_changes(&test.window);
    let check = class_changes(&cell_at(&test, 2).item_check());
    for held in [true, false] {
        test.window.hold_ctrl(held);
    }
    assert_eq!((window.get(), check.get()), (0, 0), "with check boxes off");

    let test = with_check_boxes(test);
    window.set(0);
    check.set(0);
    for held in [true, true, true, false, false] {
        test.window.hold_ctrl(held);
    }
    assert_eq!((window.get(), check.get()), (0, 2), "with check boxes on");
}

/// The boxes know whether Ctrl is held however they came to be: turned on
/// while it is down, turned on after it went up unseen, in a tab or a
/// right pane opened while it is down, and in a tab out of sight as it
/// goes up.
///
/// parity: SEL-014
#[gtk::test]
fn item_check_boxes_made_or_turned_on_later_know_about_ctrl() {
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    let shows_on_hover = |test: &TestWindow| {
        let cell = cell_at(test, 2);
        let row = row_of(&cell);
        row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        let shows = check_ink(&cell) > 0;
        assert_eq!(
            press_hits_check(&cell),
            shows,
            "only a box that shows takes a press"
        );
        row.unset_state_flags(gtk::StateFlags::PRELIGHT);
        shows
    };
    test.window.hold_ctrl(true);
    let test = with_check_boxes(test);
    assert!(shows_on_hover(&test), "turned on while Ctrl is held");

    let test = without_check_boxes(test);
    test.window.hold_ctrl(false);
    let test = with_check_boxes(test);
    assert!(!shows_on_hover(&test), "turned on after Ctrl was let go");

    test.window.hold_ctrl(true);
    test.activate("open-tab", Some(&fixture.uri()));
    test.wait_for_listing("the folder in the new tab");
    wait_for_frames(&test.window, 3);
    assert!(shows_on_hover(&test), "a tab opened while Ctrl is held");
    test.activate("split-view", None);
    test.wait_for_listing("the folder in the right pane");
    wait_for_frames(&test.window, 3);
    assert!(shows_on_hover(&test), "a right pane opened while Ctrl is held");

    test.window.hold_ctrl(false);
    assert!(!shows_on_hover(&test), "the right pane, once Ctrl is let go");
    test.activate("previous-tab", None);
    wait_for_frames(&test.window, 3);
    assert!(!shows_on_hover(&test), "the tab that was out of sight");
}

/// The real Ctrl keys show the box of the item under the real pointer,
/// either one, until both are up, or until the window loses the keyboard,
/// as it does not hear the release then.
///
/// parity: SEL-014
#[gtk::test]
fn either_real_ctrl_key_shows_the_box_under_the_pointer() {
    let fixture = Fixture::standard();
    let mut pointer = Pointer::connect();
    let test = with_check_boxes(laid_out(&fixture.uri()));
    test.window.folder_pane().focus_view();
    let cell = cell_at(&test, 2);
    let middle = (f64::from(cell.width()) / 2.0, f64::from(cell.height()) / 2.0);
    let (x, y) = screen_point(&mut pointer, &cell, middle, PROBE);
    pointer.move_to(x, y);
    let shows = || check_ink(&cell) > 0;
    let (left, right) = (gtk::gdk::Key::Control_L, gtk::gdk::Key::Control_R);

    let hovered = || row_of(&cell).state_flags().contains(gtk::StateFlags::PRELIGHT);
    wait_until("the pointer to reach the row", hovered);
    assert!(!shows(), "hidden while hovered without Ctrl");
    pointer.hold_key(left);
    wait_until("the left key to show it", shows);
    pointer.hold_key(right);
    pointer.let_go_key(left);
    wait_for(Duration::from_millis(200));
    assert!(shows(), "the right key still holds it");
    pointer.let_go_key(right);
    wait_until("the box to go with the last key", || !shows());

    pointer.hold_key(left);
    wait_until("the box to show again", shows);
    let other = gtk::Window::new();
    other.present();
    wait_until("the window to lose the keyboard", || !test.window.is_active());
    assert!(!shows(), "a window without the keyboard forgets Ctrl");
    pointer.let_go_key(left);
    other.destroy();
}

/// Item check boxes turned off in Settings, or by another window, reach
/// an open window at once: its toggle clears and its boxes go.
///
/// parity: SEL-014
#[gtk::test]
fn item_check_boxes_turned_off_elsewhere_go_at_once() {
    let fixture = Fixture::standard();
    let test = with_check_boxes(TestWindow::open(&fixture.uri()));
    let cell = cell_at(&test, 1);
    let off = PreferencesUpdate {
        selection_marker: Some(false),
        ..PreferencesUpdate::default()
    };
    Settings::open(test.settings_directory())
        .update_preferences(&off)
        .expect("the settings file takes the change");
    test.context.reload_settings();
    wait_until("the window to follow", || toggle_is_on(&test) == Some(false));
    assert!(!cell.item_check().is_visible());
}

/// A click a little outside the drawn box still hits it: the box reaches
/// 4px beyond what it draws on every side, without taking room from the
/// row, so what follows it sits as before.
///
/// parity: SEL-014
#[gtk::test]
fn a_click_just_outside_the_box_still_hits_it() {
    /// How far the box reaches past what it draws (folder-views.css).
    const REACH: f32 = 4.0;
    let fixture = Fixture::standard();
    let test = with_check_boxes(laid_out(&fixture.uri()));
    test.window.hold_ctrl(true);
    let cell = cell_at(&test, 2);
    let check = cell.item_check();
    let bounds = check.compute_bounds(&cell).expect("laid out");
    let drawn_right = bounds.x() + bounds.width() - REACH;
    assert!(bounds.width() >= 14.0 + 2.0 * REACH, "{}", bounds.width());

    // What follows the box starts the row's usual gap after what it draws:
    // the reach takes no room.
    let next = std::iter::successors(check.next_sibling(), gtk::Widget::next_sibling)
        .find(gtk::Widget::is_visible)
        .expect("the box comes first");
    let next_left = next.compute_bounds(&cell).expect("laid out").x();
    #[expect(clippy::cast_precision_loss, reason = "a small spacing")]
    let gap = cell.spacing() as f32;
    assert!(
        (next_left - drawn_right - gap).abs() < 0.5,
        "next at {next_left}, box drawn to {drawn_right}, gap {gap}"
    );

    // Just right of, and just above, the drawn box.
    let middle = bounds.y() + bounds.height() / 2.0;
    let points = [
        (bounds.x() + bounds.width() - 2.0, middle),
        (bounds.x() + bounds.width() / 2.0, bounds.y() + 2.0),
    ];
    for (x, y) in points {
        let picked = cell
            .pick(f64::from(x), f64::from(y), gtk::PickFlags::DEFAULT)
            .expect("something is there");
        assert!(
            picked == check.clone().upcast::<gtk::Widget>() || picked.is_ancestor(&check),
            "({x}, {y}) hits the box, not {}",
            picked.type_().name()
        );
    }
}

/// A checked box is filled solid with the accent, as Explorer's is, not
/// with the lighter gradient GTK's theme lays over it, which made it look
/// washed out: its most painted colour is the light theme's accent.
///
/// parity: SEL-014
#[gtk::test]
fn a_checked_box_is_filled_solid_with_the_accent() {
    /// `ox_accent` in resources/light.css (C14).
    const ACCENT: [u8; 3] = [0x00, 0x67, 0xc0];
    let fixture = Fixture::standard();
    let test = with_check_boxes(laid_out(&fixture.uri()));
    test.window.folder_pane().model().select_only(2);
    let check = cell_at(&test, 2).item_check();
    wait_for_frames(&test.window, 3);
    let paintable = gtk::WidgetPaintable::new(Some(&check));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(check.width()), f64::from(check.height()));
    let node = snapshot.to_node().expect("a checked box paints");
    let renderer = check
        .native()
        .and_then(|native| native.renderer())
        .expect("a drawn window");
    let texture = renderer.render_texture(&node, None::<&gtk::graphene::Rect>);
    let mut counts = std::collections::HashMap::<[u8; 3], usize>::new();
    for pixel in pixel_rows(&texture).concat() {
        if pixel[3] == 255 {
            let [blue, green, red, _] = pixel;
            *counts.entry([red, green, blue]).or_default() += 1;
        }
    }
    let (most, _) = counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .expect("opaque pixels");
    let close = most.iter().zip(ACCENT).all(|(a, b)| a.abs_diff(b) <= 3);
    assert!(close, "the fill is {most:02x?}, not the accent {ACCENT:02x?}");
}
