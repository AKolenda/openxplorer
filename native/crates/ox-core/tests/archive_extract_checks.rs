// SPDX-License-Identifier: AGPL-3.0-only
//! The checks every member passes before an extraction writes anything:
//! unsafe paths, ambiguous names, links and special files, encryption,
//! compression methods and the limits against ZIP bombs. Ports those cases
//! of `ZipExtractTests` in `v2.0.0:desktop/tests/test_zip_extract.py`; the
//! archives that `test_encrypted_flag`, `test_nul_truncation` and
//! `test_unsupported_compression` changed in memory are written with the
//! changed fields instead.

mod archive_support;

use std::sync::Arc;

use ox_core::archive::{
    ArchiveError, CompressionRequest, ExtractionLimits, ExtractionOutput, GioExtractionOutput, OutputFile,
    ZipCompressor,
};
use ox_core::transfer::{Cancellation, Node, TransferError};

use archive_support::{
    file_type, file_uri, gio_factory, Compression, ExtractionFixture, TestMember, ENCRYPTED_FLAG,
};

/// Member paths that all meet the same refusal.
struct UnsafePaths {
    names: &'static [&'static str],
    expected: ArchiveError,
}

/// Extracts the fixture's archive as `Unpacked` and returns the refusal,
/// after checking that nothing was written.
fn refusal(fixture: &ExtractionFixture) -> ArchiveError {
    let error = fixture.extract("Unpacked").expect_err("the archive is refused");
    fixture.assert_no_output();
    error
}

/// Extracts the fixture's archive with `limits` and returns the refusal,
/// after checking that nothing was written.
fn refusal_with(fixture: &ExtractionFixture, limits: ExtractionLimits) -> ArchiveError {
    let mut extractor = fixture.extractor().with_limits(limits);
    let error = fixture
        .extract_with(&mut extractor, "Unpacked")
        .expect_err("the archive is refused");
    fixture.assert_no_output();
    error
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_unsafe_paths`.
/// Python checked only that each is refused; here each refusal is named.
/// Differs: `a\evil` is no longer refused, because a backslash now
/// separates folders as Windows tools write them (`archive_backslashes.rs`).
///
/// parity: ARC-014
#[test]
fn unsafe_member_paths_are_refused_with_nothing_written() {
    let groups = [
        UnsafePaths {
            names: &["/etc/x", "//server/share", "\\evil", "a\u{1}b"],
            expected: ArchiveError::UnsafeMemberPath,
        },
        UnsafePaths {
            names: &[
                "../outside",
                "a/../../outside",
                "C:/file",
                "a/./b",
                "a//b",
                "a:stream",
                "a/..",
                "a.",
                "a ",
            ],
            expected: ArchiveError::PathUnsafeForShares,
        },
        UnsafePaths {
            names: &["CON", "a/NUL.txt"],
            expected: ArchiveError::ReservedDeviceName,
        },
    ];
    let fixture = ExtractionFixture::new();
    for group in groups {
        for name in group.names {
            fixture.write_zip(&[
                TestMember::file("good.txt", b"good"),
                TestMember::file(name, b"bad"),
            ]);

            assert_eq!(refusal(&fixture), group.expected, "{name:?}");
        }
    }
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_filename_size_limit`.
///
/// parity: ARC-014, ARC-017
#[test]
fn a_segment_over_255_bytes_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file(&"x".repeat(256), b"data")]);

    assert_eq!(refusal(&fixture), ArchiveError::PathUnsafeForShares);
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_nul_truncation`.
///
/// parity: ARC-014
#[test]
fn a_name_hiding_text_after_a_nul_is_invalid() {
    let fixture = ExtractionFixture::new();
    let hidden = TestMember::folder("Docs/").named_raw(b"Docs/\0suffix");
    fixture.write_zip(&[hidden, TestMember::file("Docs/Guide.txt", b"hello world")]);

    let error = fixture
        .extractor()
        .inspect(&fixture.archive_uri(), &fixture.cancel)
        .unwrap_err();

    assert_eq!(error, ArchiveError::InvalidMemberName);
    assert!(error.to_string().contains("invalid"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_duplicate_names`.
///
/// parity: ARC-014, ARC-015
#[test]
fn duplicate_names_are_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[
        TestMember::file("a.txt", b"first"),
        TestMember::file("a.txt", b"second"),
    ]);

    let error = refusal(&fixture);

    assert_eq!(error, ArchiveError::DuplicateNames);
    assert!(error.to_string().contains("duplicate"));
}

/// Two member paths and the refusal they meet together.
struct AliasCase {
    first: &'static str,
    second: &'static str,
    expected: ArchiveError,
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_case_and_unicode_aliases`.
///
/// parity: ARC-015
#[test]
fn names_differing_only_in_case_or_unicode_form_need_a_folder_that_keeps_both() {
    let cases = [
        AliasCase {
            first: "Note.txt",
            second: "note.txt",
            expected: ArchiveError::DuplicateNames,
        },
        AliasCase {
            first: "Docs/a",
            second: "docs/b",
            expected: ArchiveError::AmbiguousPaths,
        },
        AliasCase {
            first: "Café/a",
            second: "Cafe\u{301}/b",
            expected: ArchiveError::AmbiguousPaths,
        },
    ];
    let fixture = ExtractionFixture::new();
    for case in cases {
        fixture.write_zip(&[
            TestMember::file(case.first, b"a"),
            TestMember::file(case.second, b"b"),
        ]);

        // A folder that ignores case, as one on ext4 can: nothing is
        // written, and nothing of the test for it stays.
        let mut extractor = fixture.extractor_with(gio_factory(), Arc::new(IgnoringCase));
        let refused = fixture.extract_with(&mut extractor, "Unpacked");
        assert_eq!(
            refused.unwrap_err(),
            case.expected,
            "{} and {}",
            case.first,
            case.second
        );
        fixture.assert_no_output();

        // An ordinary folder on Linux keeps both.
        fixture.extract("Unpacked").expect("extracts");
        let unpacked = fixture.destination.join("Unpacked");
        assert_eq!(std::fs::read(unpacked.join(case.first)).expect("the first"), b"a");
        assert_eq!(
            std::fs::read(unpacked.join(case.second)).expect("the second"),
            b"b"
        );
        assert_eq!(std::fs::read_dir(&unpacked).expect("lists").count(), 2);
        std::fs::remove_dir_all(unpacked).expect("cleaned up");
    }
}

/// Creates files as a folder that ignores case and Unicode composition
/// does: a name taken in another spelling is taken.
struct IgnoringCase;

impl ExtractionOutput for IgnoringCase {
    fn create(&self, file: &dyn Node, cancel: &Cancellation) -> Result<Box<dyn OutputFile>, TransferError> {
        GioExtractionOutput.create(file, cancel)
    }

    fn create_probe(&self, folder: &std::fs::File, name: &str) -> Result<(), rustix::io::Errno> {
        let key = |name: &str| {
            let composed = glib::normalize(name, glib::NormalizeMode::DefaultCompose);
            glib::casefold(composed)
        };
        let siblings = rustix::fs::Dir::read_from(folder)?;
        let is_taken = siblings
            .flatten()
            .any(|other| key(&other.file_name().to_string_lossy()) == key(name));
        if is_taken {
            return Err(rustix::io::Errno::EXIST);
        }
        GioExtractionOutput.create_probe(folder, name)
    }

    fn restrict_folder(&self, folder: &dyn Node, recorded: u32) -> Result<(), TransferError> {
        GioExtractionOutput.restrict_folder(folder, recorded)
    }
}

/// Two file members, one of whose paths is a folder of the other.
struct ConflictCase {
    first: &'static str,
    second: &'static str,
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_file_directory_conflicts`.
///
/// parity: ARC-015
#[test]
fn a_path_used_as_file_and_folder_is_refused_in_either_order() {
    let cases = [
        ConflictCase {
            first: "a",
            second: "a/b",
        },
        ConflictCase {
            first: "a/b",
            second: "a",
        },
    ];
    let fixture = ExtractionFixture::new();
    for case in cases {
        fixture.write_zip(&[
            TestMember::file(case.first, b"f"),
            TestMember::file(case.second, b"g"),
        ]);

        assert_eq!(
            refusal(&fixture),
            ArchiveError::AmbiguousPaths,
            "{} and {}",
            case.first,
            case.second
        );
    }
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_archive_symlink`.
///
/// parity: ARC-014, ARC-016
#[test]
fn a_symbolic_link_member_is_refused() {
    let fixture = ExtractionFixture::new();
    let link = TestMember::with_unix_mode("link", file_type::SYMLINK | 0o777, b"../../outside");
    fixture.write_zip(&[link]);

    let error = refusal(&fixture);

    assert_eq!(error, ArchiveError::LinkOrSpecialFile);
    assert!(error.to_string().contains("symbolic link"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_special_files`.
///
/// parity: ARC-016
#[test]
fn fifos_devices_and_sockets_are_refused() {
    let fixture = ExtractionFixture::new();
    let special_types = [
        file_type::FIFO,
        file_type::CHARACTER_DEVICE,
        file_type::BLOCK_DEVICE,
        file_type::SOCKET,
    ];
    for special_type in special_types {
        fixture.write_zip(&[TestMember::with_unix_mode("special", special_type | 0o600, b"")]);

        let error = refusal(&fixture);

        assert_eq!(error, ArchiveError::LinkOrSpecialFile, "{special_type:o}");
        assert!(error.to_string().contains("special file"));
    }
}

/// A file entry with a folder's mode is refused like a special file, as
/// `member_parts` in `v2.0.0:desktop/zip_extraction.py` does.
///
/// parity: ARC-016
#[test]
fn a_file_entry_with_a_folder_mode_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::with_unix_mode(
        "folder",
        file_type::DIRECTORY | 0o755,
        b"",
    )]);

    assert_eq!(refusal(&fixture), ArchiveError::LinkOrSpecialFile);
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_encrypted_flag`.
/// As in Windows 11, an encrypted member no longer stops the check: the
/// extraction asks for the password and writes nothing without it.
///
/// parity: ARC-016
#[test]
fn an_encrypted_member_needs_its_password() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[
        TestMember::folder("Docs/"),
        TestMember::file("Docs/Guide.txt", b"hello world").with_flags(ENCRYPTED_FLAG),
    ]);

    fixture
        .extractor()
        .inspect(&fixture.archive_uri(), &fixture.cancel)
        .expect("the check counts an encrypted member");
    let error = fixture.extract("Sample").unwrap_err();

    assert_eq!(error, ArchiveError::PasswordRequired);
    fixture.assert_no_output();
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_directory_payload`.
///
/// parity: ARC-016
#[test]
fn a_folder_entry_with_data_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file("bad/", b"payload")]);

    assert_eq!(refusal(&fixture), ArchiveError::InconsistentSizes);
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_unsupported_compression`.
///
/// parity: ARC-016
#[test]
fn an_unsupported_compression_method_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::folder("Docs/").compressed_with(Compression::Unsupported(99))]);

    let error = fixture
        .extractor()
        .inspect(&fixture.archive_uri(), &fixture.cancel)
        .unwrap_err();

    assert_eq!(error, ArchiveError::UnsupportedCompression);
    assert!(error.to_string().contains("compression"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_inspection_writes_nothing`.
///
/// parity: ARC-008, ARC-009
#[test]
fn inspection_summarises_and_writes_nothing() {
    let fixture = ExtractionFixture::new();
    fixture.write_sample_zip();

    let summary = fixture
        .extractor()
        .inspect(&fixture.archive_uri(), &fixture.cancel)
        .expect("inspected");

    assert_eq!(summary.file_count, 2);
    assert_eq!(
        (summary.folder_count, summary.unpacked_bytes, summary.entry_count),
        (1, 11, 3)
    );
    fixture.assert_no_output();
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_entries_limit`.
///
/// parity: ARC-017
#[test]
fn more_entries_than_the_limit_are_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_sample_zip();
    let limits = ExtractionLimits {
        max_entries: 2,
        ..ExtractionLimits::default()
    };

    let error = refusal_with(&fixture, limits);

    assert_eq!(error, ArchiveError::TooManyEntries);
    assert!(error.to_string().contains("entries"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_paths_limit`.
///
/// parity: ARC-017
#[test]
fn implied_folders_count_toward_the_paths_limit() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file("a/b/c/d.txt", b"data")]);
    let limits = ExtractionLimits {
        max_paths: 3,
        ..ExtractionLimits::default()
    };

    let error = refusal_with(&fixture, limits);

    assert_eq!(error, ArchiveError::TooManyPaths);
    assert!(error.to_string().contains("paths"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_depth_limit`.
///
/// parity: ARC-017
#[test]
fn nesting_deeper_than_128_levels_is_refused() {
    let fixture = ExtractionFixture::new();
    let deep = format!("{}/a", vec!["folder"; 129].join("/"));
    fixture.write_zip(&[TestMember::file(&deep, b"")]);

    let error = refusal(&fixture);

    assert_eq!(error, ArchiveError::NestingTooDeep);
    assert!(error.to_string().contains("nesting"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_member_bytes_limit`.
///
/// parity: ARC-017
#[test]
fn a_member_over_the_size_limit_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file("large", b"0123456789")]);
    let limits = ExtractionLimits {
        max_member_bytes: 5,
        ..ExtractionLimits::default()
    };

    let error = refusal_with(&fixture, limits);

    assert_eq!(error, ArchiveError::MemberTooLarge);
    assert!(error.to_string().contains("decompression"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_total_bytes_limit`.
///
/// parity: ARC-017
#[test]
fn members_over_the_total_limit_are_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file("a", b"1234"), TestMember::file("b", b"1234")]);
    let limits = ExtractionLimits {
        max_total_bytes: 7,
        ..ExtractionLimits::default()
    };

    let error = refusal_with(&fixture, limits);

    assert_eq!(error, ArchiveError::ArchiveTooLarge);
    assert!(error.to_string().contains("extraction limit"));
}

/// Ported from `v2.0.0:desktop/tests/test_zip_extract.py::ZipExtractTests::test_ratio_limit`.
///
/// parity: ARC-017
#[test]
fn a_member_compressed_beyond_the_ratio_limit_is_refused() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[TestMember::file("large", &vec![b'0'; 50_000])]);
    let limits = ExtractionLimits {
        max_ratio: 3,
        ratio_free_bytes: 49_999,
        ..ExtractionLimits::default()
    };

    let error = refusal_with(&fixture, limits);

    assert_eq!(error, ArchiveError::MemberTooLarge);
    assert!(error.to_string().contains("decompression"));
}

/// A small archive may hold what compresses beyond the ratio limit, as an
/// empty disk image does; the app makes such archives itself. The limits on
/// a file's size and on all of them together hold for it as for any other.
///
/// parity: ARC-017
#[test]
fn a_very_compressible_file_extracts_from_a_small_archive() {
    for name in ["image.7z", "image.tar.xz"] {
        let fixture = ExtractionFixture::new();
        let source = fixture.archive.with_file_name("disk.img");
        std::fs::write(&source, vec![0_u8; 3_000_000]).expect("a source file");
        let request = CompressionRequest {
            uris: vec![file_uri(&source)],
            destination_uri: file_uri(source.parent().expect("a folder")),
            archive_name: name.to_owned(),
        };
        let archive = ZipCompressor::new()
            .compress(&request, &fixture.cancel)
            .expect("compresses");
        let packed = std::fs::metadata(source.with_file_name(name))
            .expect("written")
            .len();
        assert!(packed * 1000 < 3_000_000, "{name}: {packed} bytes");
        std::fs::rename(source.with_file_name(name), &fixture.archive).expect("moved");
        assert!(archive.uri.ends_with(name));

        for limits in [
            ExtractionLimits {
                max_member_bytes: 2_999_999,
                ..ExtractionLimits::default()
            },
            ExtractionLimits {
                max_total_bytes: 2_999_999,
                ..ExtractionLimits::default()
            },
            ExtractionLimits {
                ratio_free_bytes: 2_999_999,
                ..ExtractionLimits::default()
            },
        ] {
            refusal_with(&fixture, limits);
        }
        fixture.extract("Unpacked").expect(name);

        let image = std::fs::read(fixture.destination.join("Unpacked/disk.img")).expect("the file");
        assert_eq!(image.len(), 3_000_000);
        assert!(image.iter().all(|&byte| byte == 0));
    }
}

/// A member whose data ends before its declared size, with a matching
/// checksum, stops the extraction (`written != item.file_size` in
/// `v2.0.0:desktop/zip_extraction.py`).
///
/// parity: ARC-017
#[test]
fn a_member_shorter_than_it_declares_stops_the_extraction() {
    let fixture = ExtractionFixture::new();
    let short = TestMember::file("short.txt", b"abcd")
        .compressed_with(Compression::Stored)
        .declaring_size(8);
    fixture.write_zip(&[short]);

    let error = refusal(&fixture);

    assert_eq!(error, ArchiveError::TruncatedMember);
    assert_eq!(
        error.to_string(),
        "This archive member has a truncated size. Extraction stopped."
    );
}

/// Puts a link to `other` under the staging folder's name once, after a name
/// was tried out.
struct SwappingStaging {
    destination: std::path::PathBuf,
    other: std::path::PathBuf,
    is_done: std::sync::atomic::AtomicBool,
}

impl SwappingStaging {
    fn swap(&self) {
        if self.is_done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut items = std::fs::read_dir(&self.destination).expect("lists");
        let staging = items
            .next()
            .expect("the staging folder")
            .expect("an entry")
            .path();
        std::fs::rename(&staging, staging.with_extension("aside")).expect("moved aside");
        std::os::unix::fs::symlink(&self.other, &staging).expect("a link");
    }
}

impl ExtractionOutput for SwappingStaging {
    fn create(&self, file: &dyn Node, cancel: &Cancellation) -> Result<Box<dyn OutputFile>, TransferError> {
        GioExtractionOutput.create(file, cancel)
    }

    fn create_probe(&self, folder: &std::fs::File, name: &str) -> Result<(), rustix::io::Errno> {
        GioExtractionOutput.create_probe(folder, name)?;
        self.swap();
        Ok(())
    }

    fn restrict_folder(&self, folder: &dyn Node, recorded: u32) -> Result<(), TransferError> {
        GioExtractionOutput.restrict_folder(folder, recorded)
    }
}

/// Everything of an archive is created in the folder made for it, whatever
/// has its name by then, and the error names the new folder.
///
/// parity: ARC-013, ARC-015
#[test]
fn members_are_written_only_into_the_folder_that_was_created() {
    // Few files are written one after another, many beside each other.
    for files in [1, 40] {
        let fixture = ExtractionFixture::new();
        let mut members = vec![
            TestMember::file("Read me.txt", b"a"),
            TestMember::file("READ ME.txt", b"b"),
            TestMember::folder("Empty/"),
        ];
        let names: Vec<String> = (0..files).map(|index| format!("Docs/{index}.txt")).collect();
        members.extend(names.iter().map(|name| TestMember::file(name, b"text")));
        fixture.write_zip(&members);
        let other = fixture.root.join("other");
        std::fs::create_dir(&other).expect("another folder");
        let output = Arc::new(SwappingStaging {
            destination: fixture.destination.clone(),
            other: other.clone(),
            is_done: std::sync::atomic::AtomicBool::new(false),
        });
        let mut extractor = fixture.extractor_with(archive_support::gio_factory(), output.clone());

        let error = fixture
            .extract_with(&mut extractor, "Unpacked")
            .expect_err("the folder is not the one that was made");

        assert!(
            output.is_done.load(std::sync::atomic::Ordering::SeqCst),
            "{error}"
        );
        let written = std::fs::read_dir(&other).expect("lists").count();
        assert_eq!(written, 0, "{files} files");
        let message = error.to_string();
        assert!(!message.contains("/proc/"), "{message}");
        assert!(!fixture.destination.join("Unpacked").exists());
    }
}
