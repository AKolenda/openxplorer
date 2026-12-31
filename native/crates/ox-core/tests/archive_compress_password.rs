// SPDX-License-Identifier: AGPL-3.0-only
//! Archives that Compress to protects with a password: a ZIP is encrypted
//! with `WinZip` AES-256 (AE-2) and a 7z with 7-Zip's AES-256, so 7-Zip,
//! `WinRAR`, Ark and `HatchZip` open them with the same password. The app
//! reads them back the way it reads any password-protected archive: the
//! names are listed without the password, opening or extracting a file
//! asks for it, a wrong one is told apart from a missing one, and nothing
//! is written until it is right. A TAR cannot hold a password.

mod archive_support;

use std::fs;
use std::path::Path;

use ox_core::archive::{
    ArchiveBrowser, ArchiveError, ArchivePassword, CompressionRequest, ExtractionRequest, ZipCompressor,
};

use archive_support::{file_uri, incompressible_bytes, opener, ExtractionFixture};

/// The password of the test archives.
const PASSWORD: &str = "tidewater lighthouse";

/// `Harbor/` holding a text file, an empty file and an incompressible
/// file larger than one read, in `root/sources`.
fn harbor(root: &Path) -> Vec<String> {
    let harbor = root.join("sources").join("Harbor");
    fs::create_dir_all(harbor.join("Charts")).unwrap();
    fs::write(harbor.join("tides.txt"), b"High water at noon.").unwrap();
    fs::write(harbor.join("empty.txt"), b"").unwrap();
    fs::write(
        harbor.join("Charts").join("chart.bin"),
        incompressible_bytes(200_000),
    )
    .unwrap();
    vec![file_uri(&harbor)]
}

/// Compresses `Harbor` into `name` in the fixture's root, with `password`.
fn compress(fixture: &ExtractionFixture, name: &str, password: &str) -> Result<String, ArchiveError> {
    let request = CompressionRequest {
        uris: harbor(&fixture.root),
        destination_uri: file_uri(&fixture.root),
        archive_name: name.to_owned(),
    };
    ZipCompressor::new()
        .with_password(ArchivePassword::from(password))
        .compress(&request, &fixture.cancel)
        .map(|created| created.uri)
}

/// The request to extract `archive_uri` as `Harbor copy`.
fn extraction(fixture: &ExtractionFixture, archive_uri: &str) -> ExtractionRequest {
    ExtractionRequest {
        archive_uri: archive_uri.to_owned(),
        destination_uri: fixture.destination_uri(),
        folder_name: "Harbor copy".to_owned(),
    }
}

/// The new archive needs its password to extract, a wrong one is told
/// apart from a missing one, nothing is written until it is right, and
/// then every file comes back as it was.
fn extracts_only_with_its_password(name: &str) {
    let fixture = ExtractionFixture::new();
    let uri = compress(&fixture, name, PASSWORD).expect("compresses with a password");
    let request = extraction(&fixture, &uri);

    let missing = fixture.extractor().extract(&request, &fixture.cancel);
    assert_eq!(missing.unwrap_err(), ArchiveError::PasswordRequired);
    fixture.assert_no_output();
    let wrong = fixture
        .extractor()
        .with_password(ArchivePassword::from("tidewater lighthousE"))
        .extract(&request, &fixture.cancel);
    assert_eq!(wrong.unwrap_err(), ArchiveError::WrongPassword);
    fixture.assert_no_output();

    fixture
        .extractor()
        .with_password(ArchivePassword::from(PASSWORD))
        .extract(&request, &fixture.cancel)
        .expect("the right password extracts");
    let copy = fixture.destination.join("Harbor copy").join("Harbor");
    assert_eq!(fs::read(copy.join("tides.txt")).unwrap(), b"High water at noon.");
    assert_eq!(fs::read(copy.join("empty.txt")).unwrap(), b"");
    assert_eq!(
        fs::read(copy.join("Charts").join("chart.bin")).unwrap(),
        incompressible_bytes(200_000)
    );
}

/// The names are listed without the password, each file marked as
/// encrypted, and opening one asks for the password first.
fn lists_without_and_opens_with_its_password(name: &str) {
    let fixture = ExtractionFixture::new();
    let uri = compress(&fixture, name, PASSWORD).expect("compresses with a password");
    let browser = ArchiveBrowser::new(opener(), fixture.root.join("previews"));

    let listing = browser
        .list(&uri, "Harbor/", &fixture.cancel)
        .expect("lists without a password");
    let tides = listing
        .entries
        .iter()
        .find(|entry| entry.name == "tides.txt")
        .expect("the file is listed");
    assert!(tides.is_encrypted && tides.can_open);
    let missing = browser.preview_member(&uri, "Harbor/tides.txt", &fixture.cancel);
    assert_eq!(missing.unwrap_err(), ArchiveError::PasswordRequired);

    let copy = ArchiveBrowser::new(opener(), fixture.root.join("previews"))
        .with_password(ArchivePassword::from(PASSWORD))
        .preview_member(&uri, "Harbor/tides.txt", &fixture.cancel)
        .expect("opens with the password");
    assert_eq!(fs::read(copy.path).unwrap(), b"High water at noon.");
}

/// parity: ARC-023
#[test]
fn a_zip_made_with_a_password_extracts_only_with_it() {
    extracts_only_with_its_password("Harbor.zip");
}

/// parity: ARC-023
#[test]
fn a_7z_made_with_a_password_extracts_only_with_it() {
    extracts_only_with_its_password("Harbor.7z");
}

/// parity: ARC-006
#[test]
fn a_password_protected_zip_lists_its_names_and_asks_to_open_a_file() {
    lists_without_and_opens_with_its_password("Harbor.zip");
}

/// parity: ARC-006
#[test]
fn a_password_protected_7z_lists_its_names_and_asks_to_open_a_file() {
    lists_without_and_opens_with_its_password("Harbor.7z");
}

/// The files of a password-protected ZIP are AES-encrypted: none of their
/// text is in the archive, and each records method 99 with the AES extra
/// field, as 7-Zip writes them.
///
/// parity: ARC-023
#[test]
fn a_password_protected_zip_holds_no_plain_text() {
    let fixture = ExtractionFixture::new();
    let uri = compress(&fixture, "Harbor.zip", PASSWORD).expect("compresses");
    let bytes = fs::read(fixture.root.join("Harbor.zip")).unwrap();
    assert!(uri.ends_with("/Harbor.zip"));
    assert!(!bytes.windows(10).any(|window| window == b"High water"));
    // The names stay readable, as in every ZIP.
    assert!(bytes.windows(9).any(|window| window == b"tides.txt"));
    // The AES extra field: id 0x9901, 7 bytes, AE-2, "AE", AES-256, deflate.
    let field = [0x01, 0x99, 0x07, 0x00, 0x02, 0x00, b'A', b'E', 0x03, 0x08, 0x00];
    assert!(bytes.windows(field.len()).any(|window| window == field));
}

/// Data changed after the archive was made fails its authentication code
/// and nothing is left behind, even though the password is right.
///
/// parity: ARC-016
#[test]
fn a_changed_byte_in_a_password_protected_zip_stops_the_extraction() {
    let fixture = ExtractionFixture::new();
    let uri = compress(&fixture, "Harbor.zip", PASSWORD).expect("compresses");
    let path = fixture.root.join("Harbor.zip");
    let mut bytes = fs::read(&path).unwrap();
    // A byte well inside chart.bin's encrypted data.
    let at = bytes
        .windows(9)
        .position(|window| window == b"chart.bin")
        .expect("the local header")
        + 9
        + 11
        + 18
        + 1000;
    bytes[at] ^= 0x40;
    fs::write(&path, bytes).unwrap();

    let extracted = fixture
        .extractor()
        .with_password(ArchivePassword::from(PASSWORD))
        .extract(&extraction(&fixture, &uri), &fixture.cancel);
    assert!(extracted.is_err());
    fixture.assert_no_output();
}

/// A TAR has no encryption: asking for a password stops before anything
/// is created.
///
/// parity: ARC-023
#[test]
fn a_tar_cannot_be_made_with_a_password() {
    let fixture = ExtractionFixture::new();
    for name in ["Harbor.tar", "Harbor.tar.gz", "Harbor.tar.xz"] {
        let made = compress(&fixture, name, PASSWORD);
        assert_eq!(made.unwrap_err(), ArchiveError::PasswordNotSupported);
        assert!(!fixture.root.join(name).exists());
    }
}

/// An empty password protects nothing: the archive is made without one.
///
/// parity: ARC-023
#[test]
fn an_empty_password_makes_a_plain_archive() {
    let fixture = ExtractionFixture::new();
    let uri = compress(&fixture, "Harbor.zip", "").expect("compresses");
    fixture
        .extractor()
        .extract(&extraction(&fixture, &uri), &fixture.cancel)
        .expect("extracts without a password");
}

/// Cancel while a password-protected 7z writes its solid block stops it
/// and leaves nothing behind.
///
/// parity: ARC-023
#[test]
fn a_password_protected_7z_cancelled_while_it_writes_leaves_nothing_behind() {
    let fixture = ExtractionFixture::new();
    let request = CompressionRequest {
        uris: harbor(&fixture.root),
        destination_uri: file_uri(&fixture.root),
        archive_name: "Harbor.7z".to_owned(),
    };
    let cancel = fixture.cancel.clone();
    let made = ZipCompressor::new()
        .with_password(ArchivePassword::from(PASSWORD))
        .with_progress(move |progress| {
            if progress.label.starts_with("Compressing") {
                cancel.cancel();
            }
        })
        .compress(&request, &fixture.cancel);
    assert!(made.unwrap_err().is_cancelled());
    assert!(!fixture.root.join("Harbor.7z").exists());
}

/// Files large enough to be compressed in parts by several workers, one
/// of whose parts runs across two files of a solid block, come back as
/// they were, and so does one read without the files before it.
///
/// parity: ARC-023
#[test]
fn large_archives_made_with_a_password_come_back_whole() {
    let fixture = ExtractionFixture::new();
    let folder = fixture.root.join("sources").join("Harbor");
    fs::create_dir_all(&folder).unwrap();
    let noise = incompressible_bytes(3_700_001);
    let text = b"High water at noon, low water at six. ".repeat(30_000);
    let files: [(&str, &[u8]); 4] = [
        ("a.bin", &noise[..2_500_001]),
        ("b.txt", &text),
        ("c.txt", b""),
        ("d.jpg", &noise[2_500_001..]),
    ];
    for (name, data) in files {
        fs::write(folder.join(name), data).unwrap();
    }
    for name in ["Harbor.zip", "Harbor.7z"] {
        let request = CompressionRequest {
            uris: vec![file_uri(&folder)],
            destination_uri: file_uri(&fixture.root),
            archive_name: name.to_owned(),
        };
        let uri = ZipCompressor::new()
            .with_level(1)
            .with_password(ArchivePassword::from(PASSWORD))
            .compress(&request, &fixture.cancel)
            .expect("compresses with a password")
            .uri;

        let copy = ArchiveBrowser::new(opener(), fixture.root.join("previews"))
            .with_password(ArchivePassword::from(PASSWORD))
            .preview_member(&uri, "Harbor/d.jpg", &fixture.cancel)
            .expect("opens the last file alone");
        assert!(fs::read(copy.path).unwrap() == files[3].1, "{name}");

        let copy = format!("{name} copy");
        fixture
            .extractor()
            .with_password(ArchivePassword::from(PASSWORD))
            .extract(
                &ExtractionRequest {
                    folder_name: copy.clone(),
                    ..extraction(&fixture, &uri)
                },
                &fixture.cancel,
            )
            .expect("the right password extracts");
        let copy = fixture.destination.join(copy).join("Harbor");
        for (file, data) in files {
            assert!(fs::read(copy.join(file)).unwrap() == data, "{name}: {file}");
        }
    }
}

/// Every file of an archive is checked before anything is written, also one
/// far into it with a password of its own, and with the right password for
/// all, hundreds of files come back as they were.
///
/// parity: ARC-016
#[test]
fn one_file_with_another_password_stops_the_extraction_before_it_writes() {
    let fixture = ExtractionFixture::new();
    let sources = fixture.root.join("sources");
    fs::create_dir(&sources).unwrap();
    let uris = |range: std::ops::Range<usize>| -> Vec<String> {
        range
            .map(|index| {
                let path = sources.join(format!("log {index}.txt"));
                fs::write(&path, format!("the tide at {index}")).unwrap();
                file_uri(&path)
            })
            .collect()
    };
    let compress = |uris: Vec<String>, password: &str| {
        let request = CompressionRequest {
            uris,
            destination_uri: file_uri(&fixture.root),
            archive_name: format!("{password}.zip"),
        };
        let created = ZipCompressor::new()
            .with_password(ArchivePassword::from(password))
            .compress(&request, &fixture.cancel)
            .expect("compresses");
        (created.uri, fixture.root.join(format!("{password}.zip")))
    };
    let (uri, path) = compress(uris(0..300), "tidewater");
    let request = extraction(&fixture, &uri);
    let extract = || {
        fixture
            .extractor()
            .with_password(ArchivePassword::from("tidewater"))
            .extract(&request, &fixture.cancel)
    };

    extract().expect("the right password");
    let copy = fixture.destination.join("Harbor copy");
    for index in 0..300 {
        let data = fs::read_to_string(copy.join(format!("log {index}.txt"))).unwrap();
        assert_eq!(data, format!("the tide at {index}"));
    }
    fs::remove_dir_all(&copy).unwrap();

    // The salt of a file near the end is changed: the password no longer
    // opens it.
    let mut bytes = fs::read(&path).unwrap();
    let name = b"log 280.txt";
    let at = bytes.windows(name.len()).position(|part| part == name).unwrap();
    bytes[at + name.len() + 11] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert_eq!(extract().unwrap_err(), ArchiveError::WrongPassword);
    fixture.assert_no_output();
}
