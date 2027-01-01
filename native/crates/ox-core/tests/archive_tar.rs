// SPDX-License-Identifier: AGPL-3.0-only
//! TAR archives, written by Python's `tarfile` as `tar` writes them, are
//! browsed and extracted by the ZIP rules (ARC-022, ARC-024).

mod archive_support;

use std::fs;
use std::path::Path;
use std::process::Command;

use ox_core::archive::{
    ArchiveBrowser, ArchiveEdit, ArchiveEditor, ArchiveError, CompressionRequest, ExtractionLimits,
    ZipCompressor,
};

use archive_support::{file_uri, incompressible_bytes, opener, ExtractionFixture};

/// Writes `path` with Python's `tarfile` in `mode` (`w:gz`, `w:xz`,
/// `w:bz2`, `w`): a folder `Docs` with `Guide.txt`, and with `link` a
/// symbolic link.
fn write_tar(path: &Path, mode: &str, link: bool) {
    let script = "import io, sys, tarfile\n\
                  with tarfile.open(sys.argv[1], sys.argv[2]) as archive:\n\
                  \x20   folder = tarfile.TarInfo('./Docs'); folder.type = tarfile.DIRTYPE; archive.addfile(folder)\n\
                  \x20   data = b'hello world'\n\
                  \x20   member = tarfile.TarInfo('./Docs/Guide.txt'); member.size = len(data)\n\
                  \x20   archive.addfile(member, io.BytesIO(data))\n\
                  \x20   if sys.argv[3] == 'link':\n\
                  \x20       link = tarfile.TarInfo('Docs/escape'); link.type = tarfile.SYMTYPE\n\
                  \x20       link.linkname = '/etc/passwd'; archive.addfile(link)\n";
    let output = Command::new("python3")
        .args(["-c", script])
        .arg(path)
        .args([mode, if link { "link" } else { "plain" }])
        .output()
        .expect("Python 3 is required to write reference archives");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// parity: ARC-024
#[test]
fn compressed_tars_extract_into_a_new_folder() {
    for mode in ["w", "w:gz", "w:bz2", "w:xz"] {
        let fixture = ExtractionFixture::new();
        write_tar(&fixture.archive, mode, false);

        let extracted = fixture.extract("Unpacked").expect("the TAR extracts");

        let guide = fixture.destination.join("Unpacked/Docs/Guide.txt");
        assert_eq!(fs::read(guide).expect("extracted"), b"hello world", "{mode}");
        assert_eq!(
            (extracted.summary.file_count, extracted.summary.folder_count),
            (1, 1)
        );
    }
}

/// parity: ARC-024
#[test]
fn a_tar_with_a_link_extracts_nothing() {
    let fixture = ExtractionFixture::new();
    write_tar(&fixture.archive, "w:gz", true);

    let refused = fixture.extract("Unpacked");

    // An absolute link is refused by name (ARC-016).
    assert_eq!(
        refused.unwrap_err(),
        ArchiveError::UnsafeLink("Docs/escape".to_owned())
    );
    assert!(!fixture.destination.join("Unpacked").exists());
}

/// parity: ARC-022
#[test]
fn a_tar_is_browsed_like_a_zip() {
    let temporary = tempfile::tempdir().expect("a temporary folder");
    let archive = temporary.path().join("docs.tar.xz");
    write_tar(&archive, "w:xz", true);
    let browser = ArchiveBrowser::new(opener(), temporary.path().join("previews"));
    let cancel = ox_core::transfer::Cancellation::new();

    let listing = browser
        .list(&file_uri(&archive), "Docs/", &cancel)
        .expect("lists");
    let names: Vec<&str> = listing.entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["Guide.txt"], "the link is hidden");
    let copy = browser
        .preview_member(&file_uri(&archive), "Docs/Guide.txt", &cancel)
        .expect("a text member previews");
    assert_eq!(fs::read(copy.path).expect("the private copy"), b"hello world");
}

/// A compressed TAR that unpacks to far more than it takes, a TAR bomb, is
/// refused before anything is written, as such a ZIP is; one that
/// compresses ordinarily extracts.
///
/// parity: ARC-017
#[test]
fn a_tar_bomb_is_refused_before_anything_is_written() {
    let script = "import io, sys, tarfile\n\
                  with tarfile.open(sys.argv[1], 'w:xz') as archive:\n\
                  \x20   data = bytes(int(sys.argv[2]))\n\
                  \x20   member = tarfile.TarInfo('zeros.bin'); member.size = len(data)\n\
                  \x20   archive.addfile(member, io.BytesIO(data))\n";
    let write = |path: &Path, size: usize| {
        let output = Command::new("python3")
            .args(["-c", script])
            .arg(path)
            .arg(size.to_string())
            .output()
            .expect("Python 3 is required to write reference archives");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let fixture = ExtractionFixture::new();
    write(&fixture.archive, 64 * 1024 * 1024);
    let packed = fs::metadata(&fixture.archive).expect("written").len();
    assert!(packed * 1000 < 64 * 1024 * 1024, "{packed} bytes is no bomb");

    // Smaller than the archives that may do harm, to keep the test quick.
    let limits = ExtractionLimits {
        ratio_free_bytes: 32 * 1024 * 1024,
        ..ExtractionLimits::default()
    };
    let refused = fixture.extract_with(&mut fixture.extractor().with_limits(limits), "Unpacked");

    assert_eq!(refused.unwrap_err(), ArchiveError::MemberTooLarge);
    fixture.assert_no_output();
    let cancel = ox_core::transfer::Cancellation::new();
    let inspected = fixture
        .extractor()
        .with_limits(limits)
        .inspect(&fixture.archive_uri(), &cancel);
    assert_eq!(inspected.unwrap_err(), ArchiveError::MemberTooLarge);
}

/// A gzip or XZ compressed TAR whose data was damaged can still unpack to
/// a whole TAR, with wrong contents; only the checksum at its end says so.
/// It is refused instead of extracted, opened or changed, as `tar` reports
/// it and as a damaged ZIP is.
///
/// parity: ARC-022, ARC-030
#[test]
fn a_tar_with_a_wrong_checksum_gives_no_contents() {
    for ending in ["tar.gz", "tar.xz"] {
        let fixture = ExtractionFixture::new();
        let archive = fixture.archive.with_file_name(format!("Docs.{ending}"));
        let source = fixture.archive.with_file_name("photo.txt");
        fs::write(&source, incompressible_bytes(200_000)).expect("a source file");
        let request = CompressionRequest {
            uris: vec![file_uri(&source)],
            destination_uri: file_uri(archive.parent().expect("a folder")),
            archive_name: format!("Docs.{ending}"),
        };
        let cancel = ox_core::transfer::Cancellation::new();
        ZipCompressor::new()
            .compress(&request, &cancel)
            .expect("compresses");
        let mut bytes = fs::read(&archive).expect("the archive");
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x10;
        fs::write(&archive, &bytes).expect("damaged");
        let browser = ArchiveBrowser::new(opener(), fixture.destination.join("previews"));
        let uri = file_uri(&archive);
        assert!(browser.list(&uri, "", &cancel).is_ok(), "{ending} still lists");

        let extracted = fixture.extractor().extract(
            &ox_core::archive::ExtractionRequest {
                archive_uri: uri.clone(),
                destination_uri: fixture.destination_uri(),
                folder_name: "Unpacked".to_owned(),
            },
            &cancel,
        );
        let opened = browser.preview_member(&uri, "photo.txt", &cancel);
        let edit = ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "New folder".to_owned(),
        };
        let edited = ArchiveEditor::new().edit(&uri, &edit, &cancel);

        assert_eq!(extracted, Err(ArchiveError::DamagedArchive), "{ending}");
        assert!(!fixture.destination.join("Unpacked").exists());
        assert_eq!(opened.unwrap_err(), ArchiveError::DamagedArchive, "{ending}");
        assert_eq!(edited, Err(ArchiveError::DamagedArchive), "{ending}");
        assert_eq!(
            fs::read(&archive).expect("still there"),
            bytes,
            "{ending} is unchanged"
        );
    }
}

/// Gzip or bzip2 files joined together are one stream, and zeros after the last, as
/// a tape pads it, are no damage.
///
/// parity: ARC-022
#[test]
fn a_joined_tar_with_padding_extracts() {
    let script = "import bz2, gzip, io, sys, tarfile\n\
                  data = io.BytesIO()\n\
                  with tarfile.open(fileobj=data, mode='w') as archive:\n\
                  \x20   member = tarfile.TarInfo('a.txt'); member.size = 5\n\
                  \x20   archive.addfile(member, io.BytesIO(b'hello'))\n\
                  data = data.getvalue()\n\
                  pack = {'gz': gzip.compress, 'bz2': bz2.compress}[sys.argv[2]]\n\
                  parts = [pack(data[:700]), pack(data[700:]), bytes(512)]\n\
                  open(sys.argv[1], 'wb').write(b''.join(parts))\n";
    for kind in ["gz", "bz2"] {
        let fixture = ExtractionFixture::new();
        let written = Command::new("python3")
            .args(["-c", script])
            .arg(&fixture.archive)
            .arg(kind)
            .status()
            .expect("Python 3 is required to write reference archives");
        assert!(written.success());

        fixture.extract("Unpacked").expect("extracts");

        let extracted = fs::read(fixture.destination.join("Unpacked/a.txt"));
        assert_eq!(extracted.expect("the file"), b"hello", "{kind}");
    }
}

/// A bzip2 block is checked only once all of it is unpacked, and the end of
/// a TAR lies inside the last one, which in a small archive is the only one.
/// Here its checksum does not match: the archive is refused, not unpacked,
/// opened or changed, which would write it anew with a right one.
///
/// parity: ARC-022, ARC-030
#[test]
fn a_tar_whose_last_bzip2_block_is_damaged_gives_no_contents() {
    let fixture = ExtractionFixture::new();
    let archive = fixture.archive.with_file_name("Docs.tar.bz2");
    write_tar(&archive, "w:bz2", false);
    let mut bytes = fs::read(&archive).expect("the archive");
    // "BZh9", the mark of a block, then its checksum.
    assert_eq!(bytes[4..10], [0x31, 0x41, 0x59, 0x26, 0x53, 0x59]);
    bytes[12] ^= 0x10;
    fs::write(&archive, &bytes).expect("damaged");
    let cancel = ox_core::transfer::Cancellation::new();
    let uri = file_uri(&archive);

    let extracted = fixture.extractor().extract(
        &ox_core::archive::ExtractionRequest {
            archive_uri: uri.clone(),
            destination_uri: fixture.destination_uri(),
            folder_name: "Unpacked".to_owned(),
        },
        &cancel,
    );
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };
    let edited = ArchiveEditor::new().edit(&uri, &edit, &cancel);

    assert_eq!(extracted, Err(ArchiveError::DamagedArchive));
    fixture.assert_no_output();
    assert_eq!(edited, Err(ArchiveError::DamagedArchive));
    assert_eq!(fs::read(&archive).expect("still there"), bytes);
}

/// What follows a TAR's end is read only to reach the checksum, and only so
/// far: a small archive cannot keep the app unpacking padding without end.
///
/// parity: ARC-017, ARC-022
#[test]
fn padding_without_end_after_a_tar_is_refused() {
    let script = "import gzip, io, lzma, sys, tarfile\n\
                  data = io.BytesIO()\n\
                  with tarfile.open(fileobj=data, mode='w') as archive:\n\
                  \x20   member = tarfile.TarInfo('a.txt'); member.size = 5\n\
                  \x20   archive.addfile(member, io.BytesIO(b'hello'))\n\
                  kinds = {'gz': gzip.open, 'xz': lzma.open}\n\
                  with kinds[sys.argv[2]](sys.argv[1], 'wb') as out:\n\
                  \x20   out.write(data.getvalue())\n\
                  \x20   for _ in range(int(sys.argv[3])): out.write(bytes(1 << 20))\n";
    for kind in ["gz", "xz"] {
        for (padding, is_refused) in [("4", false), ("300", true)] {
            let fixture = ExtractionFixture::new();
            let written = Command::new("python3")
                .args(["-c", script])
                .arg(&fixture.archive)
                .args([kind, padding])
                .status()
                .expect("Python 3 is required to write reference archives");
            assert!(written.success());

            let extracted = fixture.extract("Unpacked");

            if is_refused {
                assert_eq!(extracted.unwrap_err(), ArchiveError::ArchiveTooLarge, "{kind}");
                fixture.assert_no_output();
            } else {
                extracted.expect("extracts");
            }
        }
    }
}
