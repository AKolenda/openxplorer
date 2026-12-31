// SPDX-License-Identifier: AGPL-3.0-only
//! Private items stay private on every way into a ZIP and out again in a
//! real window (ARC-018, ARC-030): Compress to, and items pasted into a ZIP.
//! The ZIP that holds them is private too.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use ox_core::clipboard::ClipboardMode;
use ox_core::location::ArchiveLocation;

use super::file_ops_support::{is_enabled, select_names};
use super::private_items::members_of;
use crate::test_support::harness::{wait_until, Fixture, TestWindow};

/// The items to pack, `Documents` with what is in it, by their modes.
const ITEMS: [(&str, u32); 6] = [
    ("Documents", 0o700),
    ("Documents/plan.txt", 0o600),
    ("Documents/shared.txt", 0o644),
    ("Documents/Open", 0o755),
    ("Notes 2.txt", 0o600),
    ("Résumé.txt", 0o644),
];

/// The standard folder with [`ITEMS`].
fn fixture_with_private_items() -> Fixture {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Documents/Open")).expect("a folder");
    for name in ["Documents/plan.txt", "Documents/shared.txt"] {
        fs::write(fixture.path(name), name).expect("a file");
    }
    for (name, mode) in ITEMS {
        fs::set_permissions(fixture.path(name), fs::Permissions::from_mode(mode)).expect("its mode");
    }
    fixture
}

/// Unpacks the ZIP `name` with Extract here; the folder that holds its
/// items.
fn unpack(test: &TestWindow, fixture: &Fixture, name: &str) -> PathBuf {
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the ZIP in the list", || test.names().contains(&name.to_owned()));
    test.select_named(name);
    test.activate("extract-here", None);
    let folder = fixture.path(name.trim_end_matches(".zip"));
    wait_until("the extraction", || {
        folder.exists() && !test.window.is_writing_files()
    });
    folder
}

/// The mode of the item `name` of the fixture.
fn mode_of(fixture: &Fixture, name: &str) -> u32 {
    let metadata = fs::metadata(fixture.path(name)).expect(name);
    metadata.permissions().mode() & 0o7777
}

/// Checks that the items `names`, and those in them, are in `folder` with
/// the modes of [`ITEMS`].
fn assert_modes(folder: &Path, names: &[&str]) {
    for (item, mode) in ITEMS {
        if names.iter().any(|name| Path::new(item).starts_with(name)) {
            let metadata = fs::metadata(folder.join(item)).expect(item);
            assert_eq!(metadata.permissions().mode() & 0o7777, mode, "{item}");
        }
    }
}

/// parity: ARC-018, ARC-023
#[gtk::test]
fn compress_to_zip_keeps_private_items_private() {
    let fixture = fixture_with_private_items();
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Documents");
    test.activate("compress-to-zip", None);
    wait_until("the new ZIP", || {
        fixture.path("Documents.zip").exists() && !test.window.is_writing_files()
    });
    assert_eq!(mode_of(&fixture, "Documents.zip"), 0o600, "the ZIP itself");
    // The ZIP's one folder comes out under its own name.
    fs::remove_dir_all(fixture.path("Documents")).expect("only the ZIP is left");

    let folder = unpack(&test, &fixture, "Documents.zip");

    assert_modes(folder.parent().expect("the folder"), &["Documents"]);
}

/// parity: ARC-018, ARC-030
#[gtk::test]
fn items_pasted_into_a_zip_stay_private() {
    let fixture = fixture_with_private_items();
    let zip = fixture.path("Box.zip");
    // An empty ZIP: only its end record.
    fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0; 18]].concat()).expect("an empty ZIP");
    fs::set_permissions(&zip, fs::Permissions::from_mode(0o644)).expect("its mode");
    let test = TestWindow::open(&fixture.uri());
    let names = ["Documents", "Notes 2.txt", "Résumé.txt"];
    select_names(&test, &names);
    test.window.copy_selection(ClipboardMode::Copy);
    wait_until("the copy on the clipboard", || is_enabled(&test, "paste"));
    let root = ArchiveLocation::root(&fixture.uri_of("Box.zip"));
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP");
    test.activate("paste", None);
    wait_until("the items in the ZIP", || {
        !test.window.is_writing_files() && members_of(&zip).len() == ITEMS.len()
    });
    assert_eq!(mode_of(&fixture, "Box.zip"), 0o600, "the ZIP itself");

    let folder = unpack(&test, &fixture, "Box.zip");

    assert_modes(&folder, &names);
}
