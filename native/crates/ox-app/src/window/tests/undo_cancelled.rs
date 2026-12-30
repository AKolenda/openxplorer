// SPDX-License-Identifier: AGPL-3.0-only
//! Undo never goes past what it could not do: Cancel leaves the rest of the
//! step as the next one, an item that is gone is said to be gone and never
//! asked about as a permanent delete, and a change nothing can take back
//! stops it, with a message (OPS-029, OPS-031, OPS-016, ARC-030).

use std::fs;
use std::os::unix::fs::PermissionsExt;

use gtk::prelude::*;
use ox_core::ops::JournalDirection;

use super::archives::fixture_with_zip;
use super::file_ops_support::{
    assert_ended_without_a_message, dialog_over, failure_question, is_enabled, is_renaming_in_place,
    name_editor, open_dialog, require_private_trash, select_names, wait_for_no_dialog,
};
use super::name_conflicts::question_window;
use super::zip_folder::{open_bundle, opening_zips_as_folders};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};

/// The labels of Undo and Redo now.
fn labels(test: &TestWindow) -> [String; 2] {
    [JournalDirection::Undo, JournalDirection::Redo].map(|direction| test.window.journal_label(direction))
}

/// Deletes `name` in the folder shown: the older step.
fn delete(test: &TestWindow, name: &str) {
    select_names(test, &[name]);
    test.activate("trash", None);
    wait_until("the item to go", || !test.names().contains(&name.to_owned()));
    assert_ended_without_a_message(test);
}

/// Copies or cuts `name` in the folder shown and pastes it into Documents.
fn paste_into_documents(test: &TestWindow, fixture: &Fixture, action: &str, name: &str) {
    select_names(test, &[name]);
    test.activate(action, None);
    test.activate("go-to", Some(&fixture.uri_of("Documents")));
    test.wait_for_listing("the Documents folder");
    wait_until("Paste to be enabled", || is_enabled(test, "paste"));
    test.activate("paste", None);
    let pasted = fixture.path("Documents").join(name);
    wait_until("the pasted item", || pasted.is_file());
    assert_ended_without_a_message(test);
}

/// Undo of a copy or a move whose folder was renamed meanwhile only says
/// that the item could not be found, and never asks about deleting it
/// permanently. Cancel keeps the step, so the next Undo does it once the
/// folder has its name back, and does not touch the older delete.
///
/// parity: OPS-029, OPS-016
#[gtk::test]
fn cancel_at_an_item_not_found_keeps_the_undo_step() {
    require_private_trash();
    for (action, label) in [("copy", "Undo Copy"), ("cut", "Undo Move")] {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        delete(&test, "Notes 10.txt");
        paste_into_documents(&test, &fixture, action, "Notes 2.txt");
        let aside = fixture.path("Documents aside");
        fs::rename(fixture.path("Documents"), &aside).expect("the folder gets another name");

        test.activate("undo", None);
        let failed = failure_question(&test);
        assert!(
            dialog_over(&test).is_none(),
            "{action}: no question about deleting"
        );
        assert_eq!(failed.caption_shown(), "Item Not Found", "{action}");
        failed.press_failure("Cancel");
        wait_until("the Undo to end", || !test.window.is_writing_files());
        assert_eq!(
            labels(&test),
            [label, "Redo"],
            "{action}: the step is still there"
        );
        assert!(aside.join("Notes 2.txt").is_file(), "{action}");
        assert!(
            !fixture.path("Notes 10.txt").exists(),
            "{action}: the older step waits"
        );

        fs::rename(&aside, fixture.path("Documents")).expect("the folder gets its name back");
        test.activate("undo", None);
        wait_until("the step to be undone", || {
            !fixture.path("Documents/Notes 2.txt").exists() && !test.window.is_writing_files()
        });
        assert!(fixture.path("Notes 2.txt").is_file(), "{action}");
        assert_eq!(labels(&test)[0], "Undo Delete", "{action}");
        assert!(
            !fixture.path("Notes 10.txt").exists(),
            "{action}: the older step waits"
        );
    }
}

/// Undo of a delete, one of whose names is taken: the other comes back, and
/// Cancel at "Replace or Skip Files" keeps the rest to undo, and what came
/// back to redo.
///
/// parity: OPS-029, OPS-031, OPS-041
#[gtk::test]
fn cancel_at_a_taken_name_keeps_the_rest_of_a_delete() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    delete(&test, "Résumé.txt");
    select_names(&test, &["Notes 10.txt", "Notes 2.txt"]);
    test.activate("trash", None);
    wait_until("the items to go", || !fixture.path("Notes 2.txt").exists());
    assert_ended_without_a_message(&test);
    fs::write(fixture.path("Notes 2.txt"), "in the way").expect("another file takes the name");

    test.activate("undo", None);
    question_window(&test).actions()[0].cancel();
    wait_until("the Undo to end", || !test.window.is_writing_files());

    assert!(fixture.path("Notes 10.txt").is_file(), "the free name is back");
    assert_eq!(
        fs::read_to_string(fixture.path("Notes 2.txt")).unwrap(),
        "in the way"
    );
    assert_eq!(labels(&test), ["Undo Delete", "Redo Delete"]);
    fs::remove_file(fixture.path("Notes 2.txt")).unwrap();
    test.activate("undo", None);
    wait_until("the rest to come back", || {
        fixture.path("Notes 2.txt").is_file() && !test.window.is_writing_files()
    });
    assert!(!fixture.path("Résumé.txt").exists(), "the older delete waits");
    // Both parts again.
    for _ in 0..2 {
        wait_until("Redo", || is_enabled(&test, "redo"));
        test.activate("redo", None);
        assert_ended_without_a_message(&test);
    }
    assert!(!fixture.path("Notes 2.txt").exists() && !fixture.path("Notes 10.txt").exists());
}

/// Undo after any change inside a ZIP says that it cannot take it back,
/// names the step before it, and does nothing else; only the next Undo
/// goes on with that one. Undo reads plainly "Undo", and Redo has nothing
/// to do.
///
/// parity: OPS-029, OPS-031, ARC-030
#[gtk::test]
fn undo_stops_at_a_change_inside_a_zip_and_says_so() {
    require_private_trash();
    let fixture = fixture_with_zip();
    fs::set_permissions(fixture.path("Bundle.zip"), fs::Permissions::from_mode(0o644))
        .expect("a ZIP that can be changed");
    let test = opening_zips_as_folders(&fixture);
    delete(&test, "Notes 10.txt");
    delete(&test, "Notes 2.txt");
    test.activate("undo", None);
    wait_until("the second delete undone", || {
        test.names().contains(&"Notes 2.txt".to_owned())
    });
    assert_ended_without_a_message(&test);
    assert_eq!(labels(&test), ["Undo Delete", "Redo Delete"]);
    let root = open_bundle(&test, &fixture);

    // A rename, a new folder, an added file, a deleted one.
    select_names(&test, &["readme.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("read me first");
    field.emit_activate();
    wait_until("the rename", || {
        test.names().contains(&"read me first.txt".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);
    test.activate("new-folder", None);
    wait_until("the new folder", || {
        test.names().contains(&"New folder".to_owned())
    });
    // Its name is being edited; the same name ends that.
    name_editor(&test).emit_activate();
    wait_until("the name to be left as it is", || !is_renaming_in_place(&test));
    said_and_older_step_kept(&test, &fixture);
    let (window, file) = (test.window.clone(), fixture.uri_of("Notes 2.txt"));
    gtk::glib::spawn_future_local(async move { window.add_to_archive(vec![file], &root.uri()).await });
    wait_until("the added file", || {
        test.names().contains(&"Notes 2.txt".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);
    select_names(&test, &["Docs"]);
    test.activate("trash", None);
    open_dialog(&test).press("Yes");
    wait_until("the deleted folder", || {
        !test.names().contains(&"Docs".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);

    test.activate("undo", None);
    wait_until("the older step", || fixture.path("Notes 10.txt").is_file());
}

/// Undo says that the ZIP's changes stay, and touches nothing else.
fn said_and_older_step_kept(test: &TestWindow, fixture: &Fixture) {
    wait_until("the change to end", || !test.window.is_writing_files());
    let zip = fs::read(fixture.path("Bundle.zip")).unwrap();
    assert_eq!(labels(test), ["Undo", "Redo"]);
    assert!(is_enabled(test, "undo") && !is_enabled(test, "redo"));

    test.activate("undo", None);
    let dialog = open_dialog(test);
    assert_eq!(dialog.title_text(), "Undo");
    assert_eq!(
        dialog.message_text(),
        "Undo can't take back the changes inside “Bundle.zip”. \
         Use Undo again to go on with the step before that: “Undo Delete”."
    );
    assert_eq!(dialog.button_labels(), ["OK"]);
    dialog.press("OK");
    wait_for_no_dialog(test);

    assert_eq!(labels(test), ["Undo Delete", "Redo"]);
    assert!(!fixture.path("Notes 10.txt").exists(), "the older delete stays");
    assert_eq!(fs::read(fixture.path("Bundle.zip")).unwrap(), zip);
}

/// What Undo says at a permanent delete.
pub(super) const DELETED: &str = "Permanently deleted items are gone for good, so they can't come back.";
/// What it says at changed properties.
pub(super) const PROPERTIES: &str =
    "The old properties were not saved, so Undo can't bring them back. You can change \
                     them again in Properties.";
/// What it says at rotated pictures.
pub(super) const ROTATED: &str =
    "Undo doesn't work for rotated pictures, because the files were saved again. Rotate them \
                     the other way instead.";

/// Undo stops at the last change, says `said`, naming the step before it by
/// its label `before`, and does nothing else.
pub(super) fn undo_stops_and_says(test: &TestWindow, said: &str, before: Option<&str>) {
    wait_until("the change to end", || !test.window.is_writing_files());
    wait_until("Undo to stand at the change", || {
        labels(test)[0] == "Undo" && is_enabled(test, "undo")
    });
    test.activate("undo", None);
    let dialog = open_dialog(test);
    let expected = before.map_or_else(
        || said.to_owned(),
        |step| format!("{said} Use Undo again to go on with the step before that: “{step}”."),
    );
    assert_eq!(dialog.message_text(), expected);
    assert_eq!(dialog.button_labels(), ["OK"]);
    dialog.press("OK");
    wait_for_no_dialog(test);
    assert_eq!(labels(test), [before.unwrap_or("Undo"), "Redo"]);
    assert_eq!(is_enabled(test, "undo"), before.is_some());
}

/// Undo after a permanent delete, by Shift+Delete, where there is no Recycle
/// Bin, in the Recycle Bin or by emptying it, says that it cannot bring the
/// items back and leaves the older step alone. Several in a row are said
/// once.
///
/// parity: OPS-029, OPS-016, OPS-042, OPS-043
#[gtk::test]
fn undo_stops_at_a_permanent_delete_and_says_so() {
    require_private_trash();
    let fixture = Fixture::standard();
    for name in ["One.txt", "Two.txt", "Three.txt", "Four.txt"] {
        fixture.write(name);
    }
    let test = TestWindow::open(&fixture.uri());
    delete(&test, "Notes 10.txt");
    let delete_for_good = |action: &str, name: &str| {
        select_names(&test, &[name]);
        test.activate(action, None);
        open_dialog(&test).press("Yes");
        wait_until("the item to go", || !test.names().contains(&name.to_owned()));
        assert_ended_without_a_message(&test);
    };

    delete_for_good("delete-permanently", "One.txt");
    delete_for_good("delete-permanently", "Two.txt");
    undo_stops_and_says(&test, DELETED, Some("Undo Delete"));
    crate::window::file_ops::report_no_recycle_bin(&fixture.uri_of("Three.txt"));
    // Dropped on the Recycle Bin.
    let (window, dropped) = (test.window.clone(), fixture.uri_of("Three.txt"));
    gtk::glib::spawn_future_local(async move { window.trash_dropped(vec![dropped]).await });
    open_dialog(&test).press("Yes");
    wait_until("the item to go", || !fixture.path("Three.txt").exists());
    undo_stops_and_says(&test, DELETED, Some("Undo Delete"));
    assert!(!fixture.path("Notes 10.txt").exists(), "the older step waits");

    // No keeps the item, and there is nothing to say.
    select_names(&test, &["Notes 2.txt"]);
    test.activate("delete-permanently", None);
    open_dialog(&test).press("No");
    wait_for_no_dialog(&test);
    assert_eq!(labels(&test)[0], "Undo Delete");

    delete(&test, "Four.txt");
    test.activate("go-to", Some(ox_core::location::TRASH_URI));
    wait_until("the Recycle Bin", || {
        test.names().contains(&"Four.txt".to_owned())
    });
    delete_for_good("trash", "Four.txt");
    undo_stops_and_says(&test, DELETED, Some("Undo Delete"));
    test.activate("empty-recycle-bin", None);
    open_dialog(&test).press("Yes");
    wait_until("the empty Recycle Bin", || test.names().is_empty());
    undo_stops_and_says(&test, DELETED, Some("Undo Delete"));
}

/// A colour tag is a property Undo cannot take back; a restored previous
/// version is a copy it takes away.
///
/// parity: OPS-029
#[gtk::test]
fn undo_stops_at_a_colour_tag_and_takes_a_restored_version_away() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window
        .restore_copy(fixture.uri_of("Notes 2.txt"), fixture.uri_of("Documents"));
    let copy = fixture.path("Documents/Notes 2.txt");
    wait_until("the copy", || copy.is_file() && !test.window.is_writing_files());
    assert_eq!(labels(&test)[0], "Undo Copy");

    let probe = fixture.path("Notes 10.txt");
    if ox_core::tags::set_colour(&probe, ox_core::tags::TagColour::Blue, true).is_ok() {
        test.change_preferences(&ox_core::settings::PreferencesUpdate {
            colour_tags: Some(true),
            ..ox_core::settings::PreferencesUpdate::default()
        });
        wait_until("tags to be on", ox_core::tags::enabled);
        select_names(&test, &["Notes 2.txt"]);
        test.window.toggle_colour_tag("red");
        undo_stops_and_says(&test, PROPERTIES, Some("Undo Copy"));
        ox_core::tags::set_enabled(false);
    }
    test.activate("undo", None);
    wait_until("the copy to go", || !copy.exists());
}
