// SPDX-License-Identifier: AGPL-3.0-only
//! The divider under the details pane's preview (PROP-040): the keys
//! move it within its limits and save the height for every window, Home,
//! a double-click and the "Sidebar and column widths" reset return the
//! automatic height, screen readers read it as a separator with a value,
//! and the Preview pane has none.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};
use crate::window::details_pane::{DetailsPane, PaneMode};

/// The least height the divider gives the preview.
const LEAST: i32 = 96;

/// A window showing the Details pane with a file selected, laid out.
fn window_with_pane(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    if !test.window.details_pane().is_visible() {
        test.activate("details-pane", None);
    }
    test.select_named("Notes 2.txt");
    test.window.present();
    wait_for_frames(&test.window, 3);
    test
}

/// The preview height the settings keep.
fn saved(test: &TestWindow) -> Option<u32> {
    test.context.settings_data().preferences.details_preview_height
}

/// parity: PROP-040
#[gtk::test]
fn the_keys_resize_the_preview_and_home_returns_its_own_height() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    let divider = pane.preview_divider();
    assert!(divider.is_visible() && divider.is_focusable());
    assert_eq!(divider.accessible_role(), gtk::AccessibleRole::Separator);
    assert_eq!(divider.tooltip_text(), None, "no tooltip, as Windows' dividers");
    assert!(gtk::test_accessible_has_property(
        &divider,
        gtk::AccessibleProperty::Label
    ));
    assert_eq!(pane.preview_height(), None, "the content's height at first");
    let automatic = pane.shown_preview_height_for_tests();
    let tallest = pane.tallest_preview_for_tests();
    assert!(
        automatic + 40 <= tallest,
        "room to move: {automatic} of {tallest}"
    );

    assert!(pane.press_on_divider(gdk::Key::Down, false));
    assert_eq!(pane.preview_height(), Some(automatic + 10));
    assert!(pane.press_on_divider(gdk::Key::Down, true));
    assert_eq!(pane.preview_height(), Some(automatic + 50));
    assert!(pane.press_on_divider(gdk::Key::Up, false));
    assert_eq!(pane.preview_height(), Some(automatic + 40));
    assert!(pane.press_on_divider(gdk::Key::Up, true));
    assert_eq!(pane.preview_height(), Some(automatic));
    // Screen readers read the height and its limits.
    assert_eq!(divider.announced_values(), Some((LEAST, tallest, automatic)));
    for property in [
        gtk::AccessibleProperty::ValueMin,
        gtk::AccessibleProperty::ValueMax,
        gtk::AccessibleProperty::ValueNow,
    ] {
        assert!(
            gtk::test_accessible_has_property(&divider, property),
            "{property:?}"
        );
    }
    wait_until("the height to be saved", || {
        saved(&test) == u32::try_from(automatic).ok()
    });

    for _ in 0..20 {
        pane.press_on_divider(gdk::Key::Up, true);
    }
    assert_eq!(pane.preview_height(), Some(LEAST), "never under 96");
    assert!(pane.press_on_divider(gdk::Key::End, false));
    assert_eq!(pane.preview_height(), Some(tallest), "End: the most allowed");
    assert!(divider.request_value(200.0), "a screen reader can set it");
    assert_eq!(pane.preview_height(), Some(200));
    assert!(!pane.press_on_divider(gdk::Key::a, false), "a letter goes on");

    assert!(pane.press_on_divider(gdk::Key::Home, false));
    assert_eq!(pane.preview_height(), None, "Home: the content's height");
    wait_until("the height to be cleared", || saved(&test).is_none());
}

/// A double-click on the divider, and Settings' "Sidebar and column
/// widths" reset, return the preview to the height its content needs, in
/// every window.
///
/// parity: PROP-040
#[gtk::test]
fn a_double_click_and_the_layout_reset_return_the_contents_height() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    assert!(pane.press_on_divider(gdk::Key::Down, true));
    let chosen = pane.preview_height().expect("a chosen height");
    wait_until("the height to be saved", || {
        saved(&test) == u32::try_from(chosen).ok()
    });

    pane.double_click_divider();
    assert_eq!(pane.preview_height(), None);
    wait_until("the height to be cleared", || saved(&test).is_none());

    assert!(pane.press_on_divider(gdk::Key::Down, true));
    wait_until("the height to be saved", || saved(&test).is_some());
    test.window.reset_layout();
    wait_until("the reset to clear the height", || saved(&test).is_none());
    wait_until("the pane to follow the reset", || pane.preview_height().is_none());
}

/// The preview never takes more than leaves the name and Details 180
/// pixels: a saved height a shorter window cannot hold is shown as tall
/// as it allows, and comes back when the window grows.
///
/// parity: PROP-040
#[gtk::test]
fn the_preview_leaves_the_details_180_pixels_of_the_pane() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    test.window.set_default_size(1200, 900);
    wait_for_frames(&test.window, 3);
    assert!(pane.press_on_divider(gdk::Key::End, false));
    let tall = pane.preview_height().expect("a chosen height");
    assert_eq!(tall, (pane.height() - 180).clamp(LEAST, 640));

    test.window.set_default_size(1200, 620);
    wait_until("the window to shrink", || pane.height() < tall + 180);
    wait_until("the preview to fit", || {
        pane.preview_height() == Some((pane.height() - 180).clamp(LEAST, 640))
    });
    let (least, most, now) = pane.preview_divider().announced_values().expect("values");
    assert_eq!((least, now), (LEAST, most), "the value stays within its limits");

    test.window.set_default_size(1200, 900);
    wait_until("the preview to grow back", || pane.preview_height() == Some(tall));
}

/// The Preview pane shows its preview at the content's height, without
/// the divider.
///
/// parity: PROP-040
#[gtk::test]
fn the_preview_pane_has_no_divider() {
    let fixture = Fixture::standard();
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    assert!(pane.press_on_divider(gdk::Key::Down, true));
    assert!(pane.preview_height().is_some());

    pane.set_mode(PaneMode::Preview);
    assert!(!pane.preview_divider().is_visible());
    assert_eq!(pane.preview_height(), None, "the Preview pane's own height");
    pane.set_mode(PaneMode::Details);
    assert!(pane.preview_divider().is_visible());
    assert!(pane.preview_height().is_some(), "the Details pane's again");
}

/// A pane outside a window has nowhere to save a height: it does not
/// wait for the settings to answer, so the next saved height is taken.
///
/// parity: PROP-040
#[gtk::test]
fn a_pane_that_cannot_save_still_follows_the_settings() {
    let pane = glib::Object::new::<DetailsPane>();
    assert!(pane.press_on_divider(gdk::Key::End, false));
    wait_until("the keys' save", || pane.preview_height().is_some());
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    wait_until("the save delay to pass", || std::time::Instant::now() >= deadline);
    assert!(!pane.awaits_saved_preview_height());

    pane.follow_preview_height(Some(150));
    assert_eq!(pane.preview_height(), Some(150));
    pane.follow_preview_height(None);
    assert_eq!(pane.preview_height(), None);
}
