// SPDX-License-Identifier: AGPL-3.0-only
//! Colour tags in the window (`ox_core::tags`), and Pure Windows mode,
//! which turns them off: no dot, column, menu, navigation pane row or
//! search option is left, and no attribute is read.

use gtk::prelude::*;
use ox_core::tags::{self, ColourTags, TagColour};

use super::context_menus::position_of;
use crate::test_support::harness::{settle, wait_until, Fixture, TestWindow};

/// The colours read with the item called `name` in `test`'s view.
fn colours_of(test: &TestWindow, name: &str) -> Option<ColourTags> {
    let model = test.window.folder_model();
    model
        .item(position_of(test, name))
        .and_then(|item| item.entry().meta.colour_tags)
}

/// The rows of the menu a right click on `name` opens.
fn menu_rows(test: &TestWindow, name: &str) -> Vec<String> {
    test.window.right_click(Some(position_of(test, name)));
    let rows = test.window.context_menu().row_labels();
    test.window.context_menu().popdown();
    settle();
    rows
}

/// Off by default, as Windows 11 has none. Turned on, a tagged file's
/// colours are read with the listing and the menus, the navigation pane
/// and Search options offer Tags. Pure Windows mode turns colour tags off
/// again: the listing reads no attribute, and every one of them goes.
#[gtk::test]
fn pure_windows_mode_hides_every_tag_and_reads_no_attribute() {
    let fixture = Fixture::standard();
    let tagged = fixture.path("Notes 2.txt");
    if let Err(error) = tags::set_colour(&tagged, TagColour::Blue, true) {
        eprintln!("skipped: the test folder keeps no colour tags ({error})");
        return;
    }
    let test = TestWindow::open(&fixture.uri());
    // Off by default, as in Windows; Settings › Files & folders turns
    // them on.
    assert!(!test.window.sidebar().labels().contains(&"Tags".to_owned()));
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        colour_tags: Some(true),
        ..ox_core::settings::PreferencesUpdate::default()
    });
    let blue = ColourTags::NONE.with(TagColour::Blue, true);
    wait_until("the folder to be listed again with tags", || {
        colours_of(&test, "Notes 2.txt") == Some(blue)
    });
    assert!(test.window.sidebar().labels().contains(&"Tags".to_owned()));
    assert!(menu_rows(&test, "Notes 2.txt").contains(&"Tags".to_owned()));

    let preferences = test.context.settings_data().preferences;
    test.change_preferences(&ox_core::settings::turn_on(&preferences));
    wait_until("the folder to be listed again without tags", || {
        test.window.folder_model().n_items() > 0 && colours_of(&test, "Notes 2.txt").is_none()
    });

    assert!(!tags::enabled(), "no attribute is read");
    assert!(!test.context.settings_data().preferences.colour_tags);
    let labels = test.window.sidebar().labels();
    assert!(!labels.contains(&"Tags".to_owned()), "{labels:?}");
    assert!(
        !labels.iter().any(|label| label == TagColour::Blue.label()),
        "{labels:?}"
    );
    let rows = menu_rows(&test, "Notes 2.txt");
    assert!(!rows.contains(&"Tags".to_owned()), "{rows:?}");
    assert_eq!(
        ox_core::search::TypedQuery::parse("tag:blue").words,
        "tag:blue",
        "tag: is a word again"
    );
}

/// A colour that no file needs or takes is no change: one of the files has
/// it already, the other may not be written. Redo stays, and Undo has nothing
/// to stop at; once a file takes it, there is one.
///
/// parity: OPS-029, OPS-031
#[gtk::test]
fn a_colour_that_is_written_to_no_file_keeps_redo() {
    use std::os::unix::fs::PermissionsExt;

    use ox_core::ops::{JournalDirection, Operation, UndoRecord};

    use super::file_ops_support::{is_enabled, select_names};

    let fixture = Fixture::standard();
    let (tagged, locked) = (fixture.path("Notes 2.txt"), fixture.path("Notes 10.txt"));
    if tags::set_colour(&tagged, TagColour::Red, true).is_err() {
        eprintln!("skipped: the test folder keeps no colour tags");
        return;
    }
    let set_mode = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).expect("its owner's");
    };
    set_mode(0o444);
    if tags::set_colour(&locked, TagColour::Red, true).is_ok() {
        eprintln!("skipped: this user may write every file");
        return;
    }
    let test = TestWindow::open(&fixture.uri());
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        colour_tags: Some(true),
        ..ox_core::settings::PreferencesUpdate::default()
    });
    wait_until("tags to be read", || {
        colours_of(&test, "Notes 2.txt").is_some_and(|colours| colours.contains(TagColour::Red))
    });
    let undone = UndoRecord::Rename {
        original_uri: fixture.uri_of("Plan.txt"),
        renamed_uri: fixture.uri_of("Notes 2.txt"),
    };
    test.context
        .record_reversal(JournalDirection::Undo, Operation::Rename, Some(undone));

    select_names(&test, &["Notes 2.txt", "Notes 10.txt"]);
    test.window.toggle_colour_tag("red");
    wait_until("the refusal", || !test.window.shown_message().is_empty());
    assert!(
        is_enabled(&test, "redo") && !is_enabled(&test, "undo"),
        "nothing was written"
    );

    set_mode(0o644);
    test.window.toggle_colour_tag("red");
    wait_until("Undo to stand at the change", || {
        is_enabled(&test, "undo") && !is_enabled(&test, "redo")
    });
    tags::set_enabled(false);
}
