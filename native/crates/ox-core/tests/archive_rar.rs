// SPDX-License-Identifier: AGPL-3.0-only
//! RAR archives are browsed, opened and extracted by the rules of a ZIP,
//! as Windows 11 reads RAR in File Explorer, through the system's
//! `bsdtar` or `unar`. The tests that read a RAR need one of them
//! installed and pass without checking anything otherwise, saying so.

mod archive_support;

use std::fs;

use ox_core::archive::{is_supported_archive, ArchiveBrowser, ArchiveEntryKind, ArchiveError};
use ox_core::transfer::Cancellation;

use archive_support::{file_uri, opener, rar_bytes, ExtractionFixture, RarEntry};

/// Whether this computer has a program that reads RAR.
fn has_rar_program() -> bool {
    let found = glib::find_program_in_path("bsdtar").is_some()
        || (glib::find_program_in_path("lsar").is_some() && glib::find_program_in_path("unar").is_some());
    if !found {
        eprintln!("Neither bsdtar nor unar is installed: the RAR is not read");
    }
    found
}

fn sample_entries() -> Vec<RarEntry> {
    vec![
        RarEntry::folder("Docs"),
        RarEntry::file("Docs/Guide.txt", b"hello world"),
        RarEntry::folder("Docs/Deep"),
        RarEntry::file("Docs/Deep/b.txt", b"deep data"),
        RarEntry::file("readme.txt", b"read me first"),
    ]
}

/// A fixture whose archive is `sample.rar` holding `bytes`.
fn fixture_with(bytes: &[u8]) -> ExtractionFixture {
    let mut fixture = ExtractionFixture::new();
    fixture.archive = fixture.root.join("sample.rar");
    fs::write(&fixture.archive, bytes).expect("the RAR");
    fixture
}

fn browser_for(fixture: &ExtractionFixture) -> ArchiveBrowser {
    ArchiveBrowser::new(opener(), fixture.root.join("previews"))
}

/// The names and kinds of the listing of `prefix`.
fn listed(fixture: &ExtractionFixture, prefix: &str) -> Vec<(String, bool)> {
    browser_for(fixture)
        .list(&file_uri(&fixture.archive), prefix, &Cancellation::new())
        .expect("the RAR lists")
        .entries
        .into_iter()
        .map(|entry| (entry.name, entry.kind == ArchiveEntryKind::Folder))
        .collect()
}

/// parity: ARC-022
#[test]
fn a_rar_name_or_type_is_browsed_by_the_app() {
    assert!(is_supported_archive("Photos.rar", None));
    assert!(is_supported_archive("Photos", Some("application/vnd.rar")));
}

/// parity: ARC-022
#[test]
fn a_rar_lists_its_folders_and_files_and_opens_a_member() {
    if !has_rar_program() {
        return;
    }
    let fixture = fixture_with(&rar_bytes(&sample_entries()));

    assert_eq!(
        listed(&fixture, ""),
        [("Docs".to_owned(), true), ("readme.txt".to_owned(), false)]
    );
    assert_eq!(
        listed(&fixture, "Docs/"),
        [("Deep".to_owned(), true), ("Guide.txt".to_owned(), false)]
    );
    let copy = browser_for(&fixture)
        .preview_member(
            &file_uri(&fixture.archive),
            "Docs/Deep/b.txt",
            &Cancellation::new(),
        )
        .expect("a text member opens");
    assert_eq!(fs::read(copy.path).expect("the copy"), b"deep data");
}

/// parity: ARC-024
#[test]
fn a_rar_extracts_into_a_new_folder() {
    if !has_rar_program() {
        return;
    }
    let fixture = fixture_with(&rar_bytes(&sample_entries()));

    fixture.extract("Unpacked").expect("the RAR extracts");

    let folder = fixture.destination.join("Unpacked");
    assert_eq!(
        fs::read(folder.join("readme.txt")).expect("readme"),
        b"read me first"
    );
    assert_eq!(
        fs::read(folder.join("Docs/Guide.txt")).expect("guide"),
        b"hello world"
    );
    assert_eq!(fs::read(folder.join("Docs/Deep/b.txt")).expect("b"), b"deep data");
}

/// Names that would lead out of the archive are left out of the listing
/// and counted, links too, and such a RAR extracts nothing.
///
/// parity: ARC-004
#[test]
fn unsafe_rar_names_are_hidden_and_never_extracted() {
    if !has_rar_program() {
        return;
    }
    let entries = [
        RarEntry::file("safe.txt", b"safe"),
        RarEntry::file("../escape.txt", b"escape"),
        RarEntry::file("/tmp/absolute.txt", b"absolute"),
        RarEntry::Link("link".to_owned(), "../../outside".to_owned()),
    ];
    let fixture = fixture_with(&rar_bytes(&entries));

    let listing = browser_for(&fixture)
        .list(&file_uri(&fixture.archive), "", &Cancellation::new())
        .expect("the RAR lists");
    let names: Vec<&str> = listing.entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["safe.txt"]);
    assert_eq!(listing.hidden_unsafe_count, 3);

    assert!(
        fixture.extract("Unpacked").is_err(),
        "an unsafe RAR extracts nothing"
    );
    assert!(!fixture.destination.join("Unpacked").exists());
    assert!(!fixture.root.join("escape.txt").exists());
}

/// A RAR cut short says it is damaged, or which program to install.
///
/// parity: ARC-022
#[test]
fn a_cut_rar_says_so() {
    let mut bytes = rar_bytes(&sample_entries());
    bytes.truncate(bytes.len() - 30);
    let fixture = fixture_with(&bytes);

    let listed = browser_for(&fixture).list(&file_uri(&fixture.archive), "", &Cancellation::new());

    let expected = if has_rar_program() {
        ArchiveError::DamagedRar
    } else {
        ArchiveError::RarToolMissing
    };
    assert_eq!(listed.map(|_| ()), Err(expected));
}

/// A file named `.rar` that is none is not read as a ZIP.
///
/// parity: ARC-022
#[test]
fn a_file_named_rar_that_is_none_says_so() {
    let fixture = fixture_with(b"PK\x03\x04 not a RAR at all");

    let listed = browser_for(&fixture).list(&file_uri(&fixture.archive), "", &Cancellation::new());

    assert_eq!(listed.map(|_| ()), Err(ArchiveError::DamagedRar));
}
