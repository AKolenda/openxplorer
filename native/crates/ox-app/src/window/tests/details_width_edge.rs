// SPDX-License-Identifier: AGPL-3.0-only
//! The details and Preview panes' left edge (PROP-041): the keys move it
//! within its limits and save the width for every window, Home, a
//! double-click and the "Sidebar and column widths" reset return the
//! window's own width, a narrower window shows less of a wide pane,
//! screen readers read it as a separator with a value, and a wider pane
//! shows a picture of the content larger.

use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};
use crate::window::details_pane::{LEAST_PANE_WIDTH, PANE_WIDTH};

/// A window wide enough for a wide pane, showing the Details pane with a
/// file selected, laid out.
fn window_with_pane(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    if !test.window.details_pane().is_visible() {
        test.activate("details-pane", None);
    }
    test.select_named("Notes 2.txt");
    test.window.set_default_size(1400, 900);
    test.window.present();
    wait_for_frames(&test.window, 3);
    test
}

/// The pane width the settings keep.
fn saved(test: &TestWindow) -> Option<u32> {
    test.context.settings_data().preferences.details_pane_width
}

/// parity: PROP-041
#[gtk::test]
fn the_keys_resize_the_pane_and_home_returns_the_windows_width() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    let edge = pane.width_edge();
    assert!(edge.is_visible() && edge.is_focusable());
    assert_eq!(edge.accessible_role(), gtk::AccessibleRole::Separator);
    assert_eq!(edge.tooltip_text(), None, "no tooltip, as Windows' dividers");
    assert!(gtk::test_accessible_has_property(
        &edge,
        gtk::AccessibleProperty::Label
    ));
    assert_eq!(pane.chosen_width(), None, "the window's width at first");
    let least_window = test.window.measure(gtk::Orientation::Horizontal, -1).0;
    assert_eq!(drawn_width(pane), PANE_WIDTH);

    assert!(pane.press_on_width_edge(gdk::Key::Left, false));
    assert_eq!(pane.chosen_width(), Some(PANE_WIDTH + 10), "Left widens it");
    assert!(pane.press_on_width_edge(gdk::Key::Left, true));
    assert_eq!(pane.chosen_width(), Some(PANE_WIDTH + 50));
    assert!(pane.press_on_width_edge(gdk::Key::Right, false));
    assert_eq!(pane.chosen_width(), Some(PANE_WIDTH + 40));
    wait_until("the pane to widen", || drawn_width(pane) == PANE_WIDTH + 40);
    // Screen readers read the width and its limits.
    let widest = test.window.widest_details_pane();
    assert_eq!(
        edge.announced_values(),
        Some((LEAST_PANE_WIDTH, widest, PANE_WIDTH + 40))
    );
    wait_until("the width to be saved", || {
        saved(&test) == u32::try_from(PANE_WIDTH + 40).ok()
    });

    for _ in 0..20 {
        pane.press_on_width_edge(gdk::Key::Right, true);
    }
    assert_eq!(pane.chosen_width(), Some(LEAST_PANE_WIDTH), "never under 180");
    assert!(pane.press_on_width_edge(gdk::Key::End, false));
    assert_eq!(pane.chosen_width(), Some(widest), "End: the most allowed");
    wait_for_frames(&test.window, 3);
    assert!(
        test.window.imp().folder_pane.width() >= 300,
        "the files keep their room"
    );
    assert!(
        test.window.measure(gtk::Orientation::Horizontal, -1).0 <= least_window,
        "a wide pane never keeps the window from narrowing"
    );
    assert!(edge.request_value(400.0), "a screen reader can set it");
    assert_eq!(pane.chosen_width(), Some(400));
    assert!(!pane.press_on_width_edge(gdk::Key::a, false), "a letter goes on");

    assert!(pane.press_on_width_edge(gdk::Key::Home, false));
    assert_eq!(pane.chosen_width(), None, "Home: the window's width");
    wait_until("the pane to narrow", || drawn_width(pane) == PANE_WIDTH);
    wait_until("the width to be cleared", || saved(&test).is_none());
}

/// A double-click on the edge, and Settings' "Sidebar and column widths"
/// reset, return the pane to the width the window gives it.
///
/// parity: PROP-041
#[gtk::test]
fn a_double_click_and_the_layout_reset_return_the_windows_width() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    assert!(pane.press_on_width_edge(gdk::Key::Left, true));
    wait_until("the width to be saved", || saved(&test).is_some());

    pane.double_click_width_edge();
    assert_eq!(pane.chosen_width(), None);
    wait_until("the width to be cleared", || saved(&test).is_none());

    assert!(pane.press_on_width_edge(gdk::Key::Left, true));
    wait_until("the width to be saved", || saved(&test).is_some());
    test.window.reset_layout();
    wait_until("the reset to clear the width", || saved(&test).is_none());
    assert_eq!(pane.chosen_width(), None);
    wait_until("the pane to narrow", || drawn_width(pane) == PANE_WIDTH);
}

/// A width a narrower window cannot hold beside the files is shown as
/// wide as it allows, and comes back when the window grows; a saved width
/// reaches a window opened later.
///
/// parity: PROP-041
#[gtk::test]
fn a_narrower_window_shows_less_of_a_wide_pane() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    assert!(pane.press_on_width_edge(gdk::Key::End, false));
    let wide = pane.chosen_width().expect("a chosen width");
    wait_until("the pane to widen", || drawn_width(pane) == wide);

    test.window.set_default_size(1100, 900);
    wait_until("the pane to give way", || drawn_width(pane) < wide);
    wait_for_frames(&test.window, 3);
    assert!(test.window.imp().folder_pane.width() >= 300);
    assert_eq!(pane.chosen_width(), Some(wide), "the width wanted stays");

    test.window.set_default_size(1400, 900);
    wait_until("the pane to grow back", || drawn_width(pane) == wide);
    wait_until("the width to be saved", || {
        saved(&test) == u32::try_from(wide).ok()
    });

    let other = test.open_beside(&fixture.uri());
    other.window.set_default_size(1400, 900);
    other.window.present();
    wait_for_frames(&other.window, 3);
    assert_eq!(other.window.details_pane().chosen_width(), Some(wide));

    // The tests share their settings: the next one starts without it.
    clear_width(&test);
}

/// A wider pane shows a photo larger: its picture is decoded for the
/// pane's width and given more height.
///
/// parity: PROP-041
#[gtk::test]
fn a_wider_pane_shows_a_larger_picture() {
    let fixture = Fixture::standard();
    let photo = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 1600, 1200)
        .expect("a picture");
    photo.fill(0x3366_99ff);
    photo.savev(fixture.path("Photo.png"), "png", &[]).expect("png");
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    test.select_named("Photo.png");
    wait_until("the photo's picture", || pane.shown_picture_size().is_some());
    let (narrow_width, narrow_height) = pane.shown_picture_size().expect("a picture");

    edge_to(&test, 600);
    wait_until("a larger picture", || {
        pane.shown_picture_size()
            .is_some_and(|(width, height)| width > narrow_width && height > narrow_height)
    });
    let (width, height) = pane.shown_picture_size().expect("a picture");
    assert!(width >= 500, "decoded for the wider pane: {width}");
    // Drawn across the pane, which it asks for no width of.
    wait_until("the picture drawn across the pane", || {
        pane.shown_picture_width().is_some_and(|drawn| drawn >= 590)
    });
    assert!(
        (width * 3 - height * 4).abs() <= 4,
        "its shape: {width} by {height}"
    );

    // The tests share their settings: the next one starts without it.
    clear_width(&test);
}

/// Returns the pane to the window's width and waits for that to be
/// saved.
fn clear_width(test: &TestWindow) {
    let pane = test.window.details_pane();
    assert!(pane.press_on_width_edge(gdk::Key::Home, false));
    wait_until("the width to be cleared", || saved(test).is_none());
}

/// Moves the pane's edge to make it `width` pixels wide, as a screen
/// reader does, and waits for the window to lay it out.
fn edge_to(test: &TestWindow, width: i32) {
    let pane = test.window.details_pane();
    assert!(pane.width_edge().request_value(f64::from(width)));
    wait_until("the pane to widen", || drawn_width(pane) == width);
}

/// How wide the pane is drawn, its border included, as its width is
/// asked for.
fn drawn_width(pane: &crate::window::details_pane::DetailsPane) -> i32 {
    #[expect(clippy::cast_possible_truncation, reason = "pane widths are small")]
    pane.compute_bounds(pane)
        .map_or(0, |bounds| bounds.width().round() as i32)
}
