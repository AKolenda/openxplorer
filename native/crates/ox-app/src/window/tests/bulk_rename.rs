// SPDX-License-Identifier: AGPL-3.0-only
//! Bulk rename in a real window (OPS-053): Ctrl+Shift+F2 and the menus
//! open the dialog for several selected items, its preview follows the
//! controls and refuses conflicts and bad patterns, Rename renames them
//! all with one Undo step, and Pure Windows mode takes it all away.

use gtk::gdk;
use gtk::prelude::*;

use super::command_bar::menu_of;
use super::context_menus::position_of;
use super::file_ops_support::{press_shortcut, select_names};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};

/// The entries of the items selected in `test`, in the order shown.
fn selected_entries(test: &TestWindow) -> Vec<ox_core::entry::Entry> {
    test.window
        .folder_pane()
        .model()
        .selected_items()
        .iter()
        .map(|item| item.entry().clone())
        .collect()
}

/// The new names the preview shows.
fn new_names(dialog: &crate::window::file_ops::BulkRenameDialog) -> Vec<String> {
    dialog
        .preview
        .borrow()
        .rows
        .iter()
        .map(|row| row.new_name.clone())
        .collect()
}

/// parity: OPS-053, OPS-029
#[gtk::test]
fn the_bulk_rename_preview_refuses_conflicts_and_renames_with_one_undo() {
    let fixture = Fixture::empty();
    for name in ["a.txt", "b.txt", "c.txt", "taken.txt"] {
        fixture.write(name);
    }
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder to be listed", || test.names().len() == 4);
    select_names(&test, &["a.txt", "b.txt", "c.txt"]);

    press_shortcut(
        &test,
        gdk::Key::F2,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    wait_until("Ctrl+Shift+F2 to open the dialog", || {
        test.window.dialog_layer().shown().is_some()
    });
    test.window.dialog_layer().shown().expect("shown").close();
    let dialog = test.window.open_bulk_rename(&selected_entries(&test));
    let controls = &dialog.controls;
    // a.txt would take taken.txt, which another item of the folder has:
    // the folder's names are listed off the main thread.
    controls.find.set_text("a");
    controls.replace.set_text("taken");
    wait_until("the taken name to conflict", || {
        dialog.summary.text() == "1 conflict"
    });
    assert!(!dialog.rename.is_sensitive());
    controls.template.set_text("Photo {n:02}");
    controls.find.set_text("(unclosed");
    controls.use_regex.set_active(true);
    assert!(!dialog.rename.is_sensitive(), "a bad pattern waits");
    controls.find.set_text(r"photo (\d+)");
    controls.replace.set_text("Trip $1");
    controls.case.set_selected(2);

    assert_eq!(new_names(&dialog), ["TRIP 01.txt", "TRIP 02.txt", "TRIP 03.txt"]);
    assert_eq!(dialog.summary.text(), "3 items will be renamed");
    assert!(dialog.rename.is_sensitive());
    dialog.rename.emit_clicked();
    wait_until("the items to be renamed", || {
        fixture.path("TRIP 03.txt").is_file() && !fixture.path("a.txt").exists()
    });
    assert!(test.window.dialog_layer().shown().is_none(), "the dialog closed");

    wait_until("Undo to be offered", || {
        test.window
            .lookup_action("undo")
            .is_some_and(|action| action.is_enabled())
    });
    test.activate("undo", None);
    wait_until("one Undo to rename them all back", || {
        ["a.txt", "b.txt", "c.txt"]
            .iter()
            .all(|name| fixture.path(name).is_file())
    });
    assert!(!fixture.path("TRIP 01.txt").exists());
}

/// parity: OPS-053
#[gtk::test]
fn pure_windows_mode_hides_bulk_rename_and_turns_off_its_key() {
    let fixture = Fixture::empty();
    for name in ["a.txt", "b.txt"] {
        fixture.write(name);
    }
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder to be listed", || test.names().len() == 2);
    select_names(&test, &["a.txt", "b.txt"]);
    let more_labels = || menu_of(&test, "See more").row_labels();
    wait_until("… to offer Bulk rename", || {
        more_labels().iter().any(|label| label == "Bulk rename…")
    });
    test.window.right_click(Some(position_of(&test, "a.txt")));
    let menu = test.window.context_menu();
    assert!(menu.row_labels().iter().any(|label| label == "Bulk rename…"));
    menu.popdown();

    let windows = ox_core::settings::turn_on(&test.context.settings_data().preferences);
    test.context
        .update_preferences(windows, |result| result.expect("saved"));
    wait_until("Pure Windows mode to turn Bulk rename off", || {
        !test.context.settings_data().preferences.advanced_bulk_rename
    });
    select_names(&test, &["a.txt", "b.txt"]);

    wait_until("… to leave Bulk rename out", || {
        !more_labels().iter().any(|label| label == "Bulk rename…")
    });
    test.window.right_click(Some(position_of(&test, "a.txt")));
    let menu = test.window.context_menu();
    assert!(!menu
        .row_labels()
        .iter()
        .any(|label| label.starts_with("Bulk rename")));
    menu.popdown();
    press_shortcut(
        &test,
        gdk::Key::F2,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    test.activate("bulk-rename", None);
    assert!(test.window.dialog_layer().shown().is_none());
    let (rows, _) = test.window.shortcut_rows();
    assert!(!rows.iter().any(|row| row.label == "Bulk rename"));
}
