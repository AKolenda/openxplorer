// SPDX-License-Identifier: AGPL-3.0-only
//! What an archive records as private stays private on every way out of it
//! in a real window (ARC-018): Extract here, Extract all, copy and drag, with
//! Undo and Redo, and on into another archive.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use gtk::prelude::*;
use ox_core::clipboard::ClipboardMode;
use ox_core::location::ArchiveLocation;

use super::archives::fixture_with_zip;
use super::file_ops_support::{is_enabled, require_private_trash, select_names};
use super::item_dialogs::{press, texts};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::widget_tree::descendants;

/// Has every file of the ZIP at `path` recorded as 0600 and every folder as
/// 0700, as a ZIP of private files made on Unix.
fn record_as_private(path: &Path) {
    let mut bytes = fs::read(path).expect("the ZIP");
    let headers: Vec<usize> = (0..bytes.len() - 46)
        .filter(|&at| bytes[at..].starts_with(b"PK\x01\x02"))
        .collect();
    for at in headers {
        let is_folder = bytes[at + 41] >> 4 == 0o04;
        let mode: u16 = if is_folder { 0o040_700 } else { 0o100_600 };
        bytes[at + 40..at + 42].copy_from_slice(&mode.to_le_bytes());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("writable");
    fs::write(path, bytes).expect("recorded");
}

/// The permissions the ZIP at `path` records, in its order.
fn recorded(path: &Path) -> Vec<u16> {
    let bytes = fs::read(path).expect("the ZIP");
    (0..bytes.len() - 46)
        .filter(|&at| bytes[at..].starts_with(b"PK\x01\x02"))
        .map(|at| u16::from_le_bytes([bytes[at + 40], bytes[at + 41]]) & 0o777)
        .collect()
}

/// The standard folder with a `Bundle.zip` of private items.
fn fixture_with_private_zip() -> Fixture {
    require_private_trash();
    let fixture = fixture_with_zip();
    record_as_private(&fixture.path("Bundle.zip"));
    fixture
}

/// A window that shows the root of `fixture`'s `Bundle.zip`, which may be
/// changed.
fn inside_a_writable_zip(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("the ZIP's items", || test.names() == ["Docs", "readme.txt"]);
    test
}

/// The names of everything in the ZIP at `path`, sorted.
pub(super) fn members_of(path: &Path) -> Vec<String> {
    let copies = tempfile::tempdir().expect("a folder");
    let browser = ox_core::archive::ArchiveBrowser::new(
        std::sync::Arc::new(ox_core::archive::GioArchiveOpener),
        copies.path().to_path_buf(),
    );
    let uri = ox_core::location::file_uri(path);
    let mut folders = vec![String::new()];
    let mut names = Vec::new();
    while let Some(folder) = folders.pop() {
        let listed = browser
            .list(&uri, &folder, &ox_core::transfer::Cancellation::new())
            .expect("the ZIP lists");
        for entry in listed.entries {
            if entry.member.ends_with('/') {
                folders.push(entry.member.clone());
            }
            names.push(entry.member);
        }
    }
    names.sort();
    names
}

/// The permissions of the item at `path`.
fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("the item").permissions().mode() & 0o7777
}

/// Checks that `Docs` and `readme.txt` in `folder` are the user's alone.
fn assert_private(folder: &Path) {
    assert_eq!(mode(&folder.join("Docs")), 0o700);
    assert_eq!(mode(&folder.join("Docs/a.txt")), 0o600);
    assert_eq!(mode(&folder.join("readme.txt")), 0o600);
}

/// Runs Undo and Redo of what made `item`, which goes and comes back.
fn undo_and_redo(test: &TestWindow, item: &Path) {
    for (command, is_there) in [("undo", false), ("redo", true)] {
        wait_until("the command to be enabled", || is_enabled(test, command));
        test.activate(command, None);
        wait_until(command, || {
            item.exists() == is_there && !test.window.is_writing_files()
        });
    }
}

/// parity: ARC-018, ARC-025
#[gtk::test]
fn extract_here_keeps_private_items_private_through_undo_and_redo() {
    let fixture = fixture_with_private_zip();
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Bundle.zip");
    test.activate("extract-here", None);
    let extracted = fixture.path("Bundle");
    wait_until("the extraction", || {
        extracted.join("readme.txt").exists() && !test.window.is_writing_files()
    });
    assert_private(&extracted);

    undo_and_redo(&test, &extracted.join("Docs/a.txt"));

    assert_private(&extracted);
}

/// Into a folder that exists the items are moved in out of a private one.
///
/// parity: ARC-009, ARC-018
#[gtk::test]
fn extract_all_into_an_existing_folder_keeps_private_items_private() {
    let fixture = fixture_with_private_zip();
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Bundle.zip");
    test.activate("extract-all", None);
    let frame = test.wait_for_dialog("the Extract dialog");
    wait_until("the check", || {
        texts(&frame).iter().any(|text| text.ends_with("unpacked"))
    });
    let documents = fixture.path("Documents");
    descendants::<gtk::Entry>(&frame)[0].set_text(&documents.display().to_string());
    press(&frame, "Extract");
    wait_until("the extraction", || {
        documents.join("readme.txt").exists()
            && documents.join("Docs/a.txt").exists()
            && !test.window.is_writing_files()
    });

    assert_private(&documents);
}

/// parity: ARC-018, ARC-026
#[gtk::test]
fn items_copied_out_stay_private_through_undo_and_redo() {
    let fixture = fixture_with_private_zip();
    let test = inside_a_writable_zip(&fixture);
    select_names(&test, &["Docs", "readme.txt"]);
    test.window.copy_selection(ClipboardMode::Copy);
    wait_until("the copy on the clipboard", || is_enabled(&test, "paste"));
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    let documents = fixture.path("Documents");
    wait_until("the pasted items", || {
        documents.join("readme.txt").exists()
            && documents.join("Docs/a.txt").exists()
            && !test.window.is_writing_files()
    });
    assert_private(&documents);

    undo_and_redo(&test, &documents.join("Docs/a.txt"));

    assert_private(&documents);
}

/// From one archive into another the record goes along, which the copies in
/// between have only some of.
///
/// parity: ARC-018, ARC-030
#[gtk::test]
fn items_copied_into_another_zip_keep_their_record() {
    let fixture = fixture_with_private_zip();
    let other = fixture.path("Other.zip");
    let test = inside_a_writable_zip(&fixture);
    // An empty ZIP: only its end record.
    fs::write(&other, [b"PK\x05\x06".as_slice(), &[0; 18]].concat()).expect("another ZIP");
    let other_root = ArchiveLocation::root(&fixture.uri_of("Other.zip"));
    test.select_named("Docs");
    test.window.copy_selection(ClipboardMode::Copy);
    wait_until("the copy on the clipboard", || is_enabled(&test, "paste"));
    test.window.navigate(&other_root.uri()).expect("the other ZIP");
    test.wait_for_listing("the other ZIP");
    test.activate("paste", None);

    wait_until("the copy", || {
        members_of(&other) == ["Docs/", "Docs/a.txt"] && !test.window.is_writing_files()
    });

    assert_eq!(recorded(&other), [0o700, 0o600]);
}

/// parity: ARC-018, ARC-026
#[gtk::test]
fn items_dragged_out_stay_private() {
    let fixture = fixture_with_private_zip();
    let test = inside_a_writable_zip(&fixture);
    let content = test
        .window
        .drag_content_for(test.position_of("readme.txt"))
        .expect("a drag")
        .downcast::<crate::window::zip_copies::ZipDragContent>()
        .expect("the drag of items inside a ZIP");
    let copies = std::rc::Rc::new(std::cell::RefCell::new(None));
    let made = std::rc::Rc::clone(&copies);
    gtk::glib::spawn_future_local(async move {
        made.replace(Some(content.copies().await));
    });
    wait_until("the copies", || copies.borrow().is_some());
    let copies = copies.take().expect("made").expect("the copies");
    test.window.end_file_drag();
    // What another application is handed.
    let copy = gtk::gio::File::for_uri(&copies[0]).path().expect("a local copy");
    assert_eq!(mode(&copy), 0o600);
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");

    assert!(test
        .window
        .drop_files(&copies, None, crate::window::file_drop::DropAction::Copy));

    let dropped = fixture.path("Documents/readme.txt");
    wait_until("the dropped file", || {
        dropped.exists() && !test.window.is_writing_files()
    });
    assert_eq!(mode(&dropped), 0o600);
}
