// SPDX-License-Identifier: AGPL-3.0-only
//! ISO 9660 disc images are browsed, opened and extracted by the rules of
//! a ZIP, as Windows 11 File Explorer shows the files of an `.iso`:
//! Rock Ridge, Joliet and plain names, files in several extents, and
//! names that would lead out of the archive (ARC-004).

mod archive_support;

use std::fs;

use ox_core::archive::{
    is_supported_archive, suggested_folder_name, ArchiveBrowser, ArchiveEntryKind, ArchiveError,
};
use ox_core::transfer::Cancellation;

use archive_support::{iso_image, memory_opener, ExtractionFixture, IsoEntry, IsoNaming, ISO_RECORDED};

const URI: &str = "file:///fixture/Disc.iso";

const ROCK_RIDGE: IsoNaming = IsoNaming {
    rock_ridge: true,
    joliet: true,
};
const JOLIET: IsoNaming = IsoNaming {
    rock_ridge: false,
    joliet: true,
};
const PLAIN: IsoNaming = IsoNaming {
    rock_ridge: false,
    joliet: false,
};

/// A folder, a file in it, a folder in that, and a file at the top.
fn sample_entries() -> Vec<IsoEntry> {
    vec![
        IsoEntry::folder("Docs"),
        IsoEntry::file("Docs/Guide.txt", b"hello world"),
        IsoEntry::folder("Docs/Deep"),
        IsoEntry::file("Docs/Deep/b.txt", b"deep data"),
        IsoEntry::file("Docs/Empty.txt", b""),
        IsoEntry::file("readme.txt", b"read me first"),
    ]
}

fn browser_of(bytes: Vec<u8>, root: &std::path::Path) -> ArchiveBrowser {
    ArchiveBrowser::new(memory_opener(bytes), root.to_path_buf())
}

/// The names and kinds of the listing of `prefix`.
fn listed(browser: &ArchiveBrowser, prefix: &str) -> Vec<(String, bool)> {
    browser
        .list(URI, prefix, &Cancellation::new())
        .expect("the image lists")
        .entries
        .into_iter()
        .map(|entry| (entry.name, entry.kind == ArchiveEntryKind::Folder))
        .collect()
}

fn names(entries: &[(&str, bool)]) -> Vec<(String, bool)> {
    entries
        .iter()
        .map(|(name, folder)| ((*name).to_owned(), *folder))
        .collect()
}

/// A fixture whose archive is `sample.iso` holding `bytes`.
fn fixture_with(bytes: &[u8]) -> ExtractionFixture {
    let mut fixture = ExtractionFixture::new();
    fixture.archive = fixture.root.join("sample.iso");
    fs::write(&fixture.archive, bytes).expect("the image");
    fixture
}

/// parity: ARC-022
#[test]
fn an_iso_name_or_type_is_browsed_by_the_app_and_its_folder_drops_the_ending() {
    assert!(is_supported_archive("Ubuntu.ISO", None));
    assert!(is_supported_archive("Disc", Some("application/x-cd-image")));
    assert_eq!(suggested_folder_name("Disc.iso").expect("a name"), "Disc");
}

/// Rock Ridge's names win over Joliet's, Joliet's over the plain ones,
/// and each lists the same tree.
///
/// parity: ARC-022
#[test]
fn an_iso_lists_its_folders_and_files_by_rock_ridge_joliet_or_plain_names() {
    for (naming, readme, guide) in [
        (ROCK_RIDGE, "readme.txt", "Guide.txt"),
        (JOLIET, "readme.txt", "Guide.txt"),
        (PLAIN, "README.TXT", "GUIDE.TXT"),
    ] {
        let root = tempfile::tempdir().expect("a folder");
        let browser = browser_of(iso_image(&sample_entries(), naming), root.path());
        let docs = if naming == PLAIN { "DOCS" } else { "Docs" };

        let top = browser
            .list(URI, "", &Cancellation::new())
            .expect("the image lists");
        assert_eq!(
            listed(&browser, ""),
            names(&[(docs, true), (readme, false)]),
            "{naming:?}"
        );
        let file = &top.entries[1];
        assert!(matches!(
            file.kind,
            ArchiveEntryKind::File {
                size: 13,
                compressed_size: 13
            }
        ));
        assert_eq!(file.modified, Some(ISO_RECORDED));
        assert!(file.can_open && !file.is_encrypted);
        assert_eq!(top.hidden_unsafe_count, 0);
        let deep = if naming == PLAIN { "DEEP" } else { "Deep" };
        let empty = if naming == PLAIN { "EMPTY.TXT" } else { "Empty.txt" };
        assert_eq!(
            listed(&browser, &format!("{docs}/")),
            names(&[(deep, true), (empty, false), (guide, false)]),
            "{naming:?}"
        );
    }
}

/// A member opens as a private copy of its data alone.
///
/// parity: ARC-006
#[test]
fn an_iso_member_opens_as_a_private_copy() {
    let root = tempfile::tempdir().expect("a folder");
    let browser = browser_of(iso_image(&sample_entries(), ROCK_RIDGE), root.path());

    let copy = browser
        .preview_member(URI, "Docs/Deep/b.txt", &Cancellation::new())
        .expect("a text member opens");

    assert_eq!(fs::read(&copy.path).expect("the copy"), b"deep data");
}

/// parity: ARC-024
#[test]
fn an_iso_extracts_into_a_new_folder() {
    for naming in [ROCK_RIDGE, JOLIET] {
        let fixture = fixture_with(&iso_image(&sample_entries(), naming));

        fixture.extract("Unpacked").expect("the image extracts");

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
        assert_eq!(fs::read(folder.join("Docs/Empty.txt")).expect("empty"), b"");
    }
}

/// A file stored in two extents reads as one.
///
/// parity: ARC-024
#[test]
fn a_file_in_two_extents_reads_whole() {
    let data: Vec<u8> = (0..5000u32).map(|value| (value % 251) as u8).collect();
    let entries = [IsoEntry::Split("big.bin".to_owned(), data.clone())];
    let fixture = fixture_with(&iso_image(&entries, ROCK_RIDGE));

    let root = tempfile::tempdir().expect("a folder");
    let browser = browser_of(iso_image(&entries, ROCK_RIDGE), root.path());
    let top = browser.list(URI, "", &Cancellation::new()).expect("lists");
    assert_eq!(top.entries.len(), 1, "the extents are one file");
    assert!(matches!(
        top.entries[0].kind,
        ArchiveEntryKind::File { size: 5000, .. }
    ));

    fixture.extract("Unpacked").expect("the image extracts");
    assert_eq!(
        fs::read(fixture.destination.join("Unpacked/big.bin")).expect("big"),
        data
    );
}

/// Rock Ridge names that would lead out of the archive or name another
/// path, and links that would, are left out of the listing and counted,
/// and extraction of such an image writes nothing.
///
/// parity: ARC-004
#[test]
fn unsafe_rock_ridge_names_and_links_are_hidden_and_never_extracted() {
    let entries = [
        IsoEntry::file("safe.txt", b"safe"),
        IsoEntry::RawName(String::new(), b"..".to_vec(), b"up".to_vec()),
        IsoEntry::RawName(String::new(), b"a/../../escape.txt".to_vec(), b"escape".to_vec()),
        IsoEntry::RawName(String::new(), b"caf\xe9.txt".to_vec(), b"latin-1".to_vec()),
        IsoEntry::Link("link".to_owned(), "../../outside".to_owned()),
    ];
    let image = iso_image(&entries, ROCK_RIDGE);
    let root = tempfile::tempdir().expect("a folder");
    let browser = browser_of(image.clone(), root.path());

    let top = browser.list(URI, "", &Cancellation::new()).expect("lists");
    assert_eq!(listed(&browser, ""), names(&[("safe.txt", false)]));
    assert_eq!(top.hidden_unsafe_count, 4);
    assert_eq!(
        browser
            .preview_member(URI, "a/../../escape.txt", &Cancellation::new())
            .map(|_| ()),
        Err(ArchiveError::NotARegularMember)
    );

    let fixture = fixture_with(&image);
    assert!(
        fixture.extract("Unpacked").is_err(),
        "an unsafe image extracts nothing"
    );
    assert!(!fixture.destination.join("Unpacked").exists());
    assert!(!fixture.root.join("escape.txt").exists());
}

/// A Rock Ridge link that stays inside the image extracts as a link, as
/// a TAR's does, so a Linux installer's image (`ubuntu -> .`) extracts.
///
/// parity: ARC-016
#[test]
fn a_link_inside_the_image_extracts_as_a_link() {
    let entries = [
        IsoEntry::file("Docs/Guide.txt", b"hello world"),
        IsoEntry::Link("guide".to_owned(), "Docs/Guide.txt".to_owned()),
        IsoEntry::Link("Docs/here".to_owned(), ".".to_owned()),
    ];
    let fixture = fixture_with(&iso_image(&entries, ROCK_RIDGE));

    fixture.extract("Unpacked").expect("the image extracts");

    let folder = fixture.destination.join("Unpacked");
    assert_eq!(
        fs::read_link(folder.join("guide")).expect("a link"),
        std::path::Path::new("Docs/Guide.txt")
    );
    assert_eq!(
        fs::read_link(folder.join("Docs/here")).expect("a link"),
        std::path::Path::new(".")
    );
    assert_eq!(
        fs::read(folder.join("guide")).expect("through the link"),
        b"hello world"
    );
}

/// A folder record that points back at the root is listed once and
/// never read again, so the reader cannot loop.
///
/// parity: ARC-005
#[test]
fn a_folder_pointing_back_up_the_tree_is_read_once() {
    let entries = [IsoEntry::file("a.txt", b"a"), IsoEntry::Loop("Again".to_owned())];
    let root = tempfile::tempdir().expect("a folder");
    let browser = browser_of(iso_image(&entries, ROCK_RIDGE), root.path());

    assert_eq!(listed(&browser, ""), names(&[("Again", true), ("a.txt", false)]));
    assert_eq!(listed(&browser, "Again/"), Vec::new());
}

/// A small image of deeply nested folders with long names, whose members'
/// whole paths add up to more than 32 MiB, is refused before they are all
/// kept, as a TAR with that much in names is (ARC-005).
///
/// parity: ARC-005
#[test]
fn an_image_whose_paths_add_up_to_too_much_is_refused() {
    let deep = (0..100).fold(String::new(), |mut path, level| {
        path.push_str(&level.to_string());
        path.push_str(&"n".repeat(99));
        path.push('/');
        path
    });
    let entries: Vec<IsoEntry> = (0..1700)
        .map(|leaf| IsoEntry::file(&format!("{deep}f{leaf}"), b""))
        .collect();
    let image = iso_image(&entries, JOLIET);
    assert!(
        image.len() < 1024 * 1024,
        "the image is small: {} bytes",
        image.len()
    );
    let root = tempfile::tempdir().expect("a folder");

    let listed = browser_of(image, root.path()).list(URI, "", &Cancellation::new());

    assert_eq!(listed.map(|_| ()), Err(ArchiveError::TarNamesTooLarge));
}

/// A file named `.iso` that holds no ISO 9660 volume, or one cut short,
/// says so, and is not read as a ZIP.
///
/// parity: ARC-022
#[test]
fn a_damaged_or_cut_image_says_so() {
    let root = tempfile::tempdir().expect("a folder");
    let not_an_image = browser_of(vec![0u8; 40_000], root.path());
    assert_eq!(
        not_an_image.list(URI, "", &Cancellation::new()).map(|_| ()),
        Err(ArchiveError::DamagedIso)
    );

    let mut image = iso_image(&sample_entries(), ROCK_RIDGE);
    image.truncate(17 * 2048 + 100);
    let cut = browser_of(image, root.path());
    assert_eq!(
        cut.list(URI, "", &Cancellation::new()).map(|_| ()),
        Err(ArchiveError::DamagedIso)
    );
}
