// SPDX-License-Identifier: AGPL-3.0-only
//! What an archive records as private stays private when it comes out
//! (ARC-018): the permissions it records take the rights of group and
//! others away from a new item, never give any, and never touch the
//! owner's.

mod archive_support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use ox_core::archive::{
    copies_root, copy_folder_name, prepare_copies_root, ArchiveBrowser, ArchiveEdit, ArchiveEditor,
    ExtractionRequest, GioExtractionOutput, ZipExtractor,
};

use archive_support::{
    file_type, file_uri, gio_factory, iso_image, mode_of, opener, process_umask, rar_bytes, seven_zip_bytes,
    zip_bytes, ExtractionFixture, IsoEntry, IsoNaming, RarEntry, SevenEntry, TestMember,
};

/// Recorded permissions of a file, and what is left of a usual 0644.
const FILES: [(u32, u32); 9] = [
    (0o600, 0o600),
    (0o640, 0o640),
    (0o644, 0o644),
    (0o755, 0o644),
    (0o7777, 0o644),
    (0o400, 0o600),
    (0o440, 0o640),
    (0o604, 0o604),
    // Nothing recorded, not "nothing allowed".
    (0, 0o644),
];
/// Recorded permissions of a folder, and what is left of a usual 0755.
const FOLDERS: [(u32, u32); 7] = [
    (0o700, 0o700),
    (0o750, 0o750),
    (0o755, 0o755),
    (0o7777, 0o755),
    (0o500, 0o700),
    (0o710, 0o710),
    (0, 0o755),
];

/// The usual mode `usual` less what `recorded` lacks for group and others.
fn less(usual: u32, recorded: u32) -> u32 {
    let usual = usual & !process_umask();
    if recorded == 0 {
        usual
    } else {
        usual & (recorded | 0o700)
    }
}

/// Extracts `fixture`'s archive as the app does and checks each item of
/// [`FILES`] and [`FOLDERS`].
fn check_all(fixture: &ExtractionFixture, format: &str) {
    let mut extractor = ZipExtractor::new(opener(), gio_factory(), Arc::new(GioExtractionOutput));
    fixture
        .extract_with(&mut extractor, "Unpacked")
        .unwrap_or_else(|error| panic!("{format}: {error}"));
    let folder = fixture.destination.join("Unpacked");
    for (recorded, left) in FILES {
        let file = folder.join(format!("f{recorded:o}"));
        assert_eq!(
            mode_of(&file),
            less(0o666, recorded),
            "{format}: a file with {recorded:o}"
        );
        assert_eq!(
            less(0o666, recorded) & 0o644,
            left & !process_umask(),
            "the rule itself"
        );
        fs::write(&file, b"changed").expect("the user can always change it");
    }
    for (recorded, left) in FOLDERS {
        let inner = folder.join(format!("d{recorded:o}"));
        assert_eq!(
            mode_of(&inner),
            less(0o777, recorded),
            "{format}: a folder with {recorded:o}"
        );
        assert_eq!(
            less(0o777, recorded) & 0o755,
            left & !process_umask(),
            "the rule itself"
        );
        // A file inside counts by its own record.
        assert_eq!(
            mode_of(&inner.join("open")),
            0o666 & !process_umask() & 0o755,
            "{format}"
        );
        fs::remove_file(inner.join("open")).expect("the user can always delete in it");
    }
    assert_eq!(
        mode_of(&folder),
        0o777 & !process_umask(),
        "{format}: the new folder"
    );
}

/// The names and Unix modes, types included, of the items to archive.
fn items() -> Vec<(String, u32)> {
    let files = FILES
        .iter()
        .map(|(mode, _)| (format!("f{mode:o}"), file_type::REGULAR | mode));
    let folders = FOLDERS.iter().flat_map(|(mode, _)| {
        let name = format!("d{mode:o}");
        let file = (format!("{name}/open"), file_type::REGULAR | 0o755);
        [(name, file_type::DIRECTORY | mode), file]
    });
    files.chain(folders).collect()
}

/// A TAR of [`items`] at `path`, written in `mode` (`w:gz`) by Python.
fn write_tar(path: &Path, mode: &str) {
    let script = "import io, sys, tarfile\n\
                  with tarfile.open(sys.argv[1], sys.argv[2]) as archive:\n\
                  \x20   for item in sys.argv[3:]:\n\
                  \x20       name, mode = item.split('='); mode = int(mode)\n\
                  \x20       member = tarfile.TarInfo(name); member.mode = mode & 0o7777\n\
                  \x20       if mode >> 12 == 4: member.type = tarfile.DIRTYPE; archive.addfile(member)\n\
                  \x20       else: member.size = 4; archive.addfile(member, io.BytesIO(b'data'))\n";
    let status = Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .arg(mode)
        .args(items().iter().map(|(name, mode)| format!("{name}={mode}")))
        .status()
        .expect("Python 3 is required to write reference archives");
    assert!(status.success());
}

/// parity: ARC-018
#[test]
fn a_zip_never_opens_what_it_records_as_private() {
    let fixture = ExtractionFixture::new();
    let members: Vec<TestMember> = items()
        .iter()
        .map(|(name, mode)| {
            if mode >> 12 == 4 {
                TestMember::with_unix_mode(&format!("{name}/"), *mode, b"")
            } else {
                TestMember::with_unix_mode(name, *mode, b"data")
            }
        })
        .collect();
    fixture.write_zip(&members);

    check_all(&fixture, "zip");
}

/// The Unix half of the attributes of a ZIP made on another system means
/// nothing, whatever it holds.
///
/// parity: ARC-018
#[test]
fn a_zip_made_on_windows_records_no_permissions() {
    let fixture = ExtractionFixture::new();
    let mut bytes = zip_bytes(&[
        TestMember::with_unix_mode("zero.txt", 0, b"data"),
        TestMember::with_unix_mode("stray.txt", file_type::REGULAR | 0o600, b"data"),
        TestMember::with_unix_mode("stray/", file_type::DIRECTORY | 0o700, b""),
    ]);
    // "Version made by" of each central header: MS-DOS and Windows.
    let headers: Vec<usize> = (0..bytes.len() - 4)
        .filter(|&at| bytes[at..].starts_with(b"PK\x01\x02"))
        .collect();
    assert_eq!(headers.len(), 3);
    for at in headers {
        bytes[at + 5] = 0;
    }
    fs::write(&fixture.archive, bytes).expect("the ZIP");
    let mut extractor = ZipExtractor::new(opener(), gio_factory(), Arc::new(GioExtractionOutput));

    fixture
        .extract_with(&mut extractor, "Unpacked")
        .expect("extracts");

    let folder = fixture.destination.join("Unpacked");
    for file in ["zero.txt", "stray.txt"] {
        assert_eq!(mode_of(&folder.join(file)), 0o666 & !process_umask(), "{file}");
    }
    assert_eq!(mode_of(&folder.join("stray")), 0o777 & !process_umask());
}

/// parity: ARC-018, ARC-022, ARC-024
#[test]
fn a_tar_of_every_compression_keeps_private_items_private() {
    for (mode, name) in [
        ("w", "tar"),
        ("w:gz", "tar.gz"),
        ("w:bz2", "tar.bz2"),
        ("w:xz", "tar.xz"),
    ] {
        let fixture = ExtractionFixture::new();
        write_tar(&fixture.archive, mode);
        check_all(&fixture, name);
    }
    let fixture = ExtractionFixture::new();
    write_tar(&fixture.archive, "w");
    let plain = fs::read(&fixture.archive).expect("the TAR");
    let packed = ruzstd::encoding::compress_to_vec(&plain[..], ruzstd::encoding::CompressionLevel::Fastest);
    fs::write(&fixture.archive, packed).expect("the .tar.zst");
    check_all(&fixture, "tar.zst");
}

/// parity: ARC-018, ARC-024
#[test]
fn a_7z_keeps_private_items_private() {
    let entries: Vec<SevenEntry> = items()
        .iter()
        .map(|(name, mode)| SevenEntry {
            unix_mode: Some(*mode),
            ..if mode >> 12 == 4 {
                SevenEntry::folder(name)
            } else {
                SevenEntry::file(name, b"data")
            }
        })
        .collect();
    let mut fixture = ExtractionFixture::new();
    fixture.archive = fixture.root.join("sample.7z");
    fs::write(&fixture.archive, seven_zip_bytes(&entries, false)).expect("the 7z");

    check_all(&fixture, "7z");
}

/// A RAR made on Unix, read by the system's `bsdtar` or `unar`.
///
/// parity: ARC-018
#[test]
fn a_rar_keeps_private_items_private() {
    let has_reader = ["bsdtar", "unar"]
        .iter()
        .any(|program| glib::find_program_in_path(program).is_some());
    if !has_reader {
        eprintln!("Neither bsdtar nor unar is installed: the RAR is not read");
        return;
    }
    let mut fixture = ExtractionFixture::new();
    fixture.archive = fixture.root.join("sample.rar");
    let entries: Vec<RarEntry> = items()
        .into_iter()
        .map(|(name, mode)| RarEntry::WithMode(name, mode))
        .collect();
    fs::write(&fixture.archive, rar_bytes(&entries)).expect("the RAR");

    check_all(&fixture, "rar");
}

/// An ISO image records modes with Rock Ridge, and none without.
///
/// parity: ARC-018
#[test]
fn an_iso_image_keeps_private_items_private() {
    for (rock_ridge, left) in [(true, 0o640), (false, 0o666)] {
        let mut fixture = ExtractionFixture::new();
        fixture.archive = fixture.root.join("sample.iso");
        let naming = IsoNaming {
            rock_ridge,
            joliet: false,
        };
        let entries = [IsoEntry::file("a.txt", b"data"), IsoEntry::folder("docs")];
        fs::write(&fixture.archive, iso_image(&entries, naming)).expect("the image");
        let mut extractor = ZipExtractor::new(opener(), gio_factory(), Arc::new(GioExtractionOutput));

        fixture
            .extract_with(&mut extractor, "Unpacked")
            .expect("extracts");

        let unpacked = fs::read_dir(fixture.destination.join("Unpacked")).expect("lists");
        let mut modes: Vec<(bool, u32)> = unpacked
            .flatten()
            .map(|item| (item.path().is_dir(), mode_of(&item.path())))
            .collect();
        modes.sort_unstable();
        let umask = process_umask();
        assert_eq!(
            modes,
            [(false, left & !umask), (true, 0o777 & !umask)],
            "{rock_ridge}"
        );
    }
}

/// While an extraction runs, nobody else can look into the folder it is
/// built in, and what is published has its final modes at once.
///
/// parity: ARC-013, ARC-018
#[test]
fn nothing_private_is_open_to_others_while_it_is_extracted() {
    let fixture = ExtractionFixture::new();
    let mut members = vec![TestMember::with_unix_mode(
        "safe/",
        file_type::DIRECTORY | 0o700,
        b"",
    )];
    for number in 0..40 {
        let name = format!("safe/{number}.txt");
        members.push(TestMember::with_unix_mode(
            &name,
            file_type::REGULAR | 0o600,
            b"private",
        ));
    }
    fixture.write_zip(&members);
    let seen = Arc::new(Mutex::new(0));
    let (looked, destination) = (Arc::clone(&seen), fixture.destination.clone());
    let look = move || {
        for item in fs::read_dir(&destination).expect("lists").flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if name == "Unpacked" {
                assert_eq!(mode_of(&item.path().join("safe")), 0o700);
                assert_eq!(mode_of(&item.path().join("safe/0.txt")), 0o600);
            } else {
                assert_eq!(mode_of(&item.path()), 0o700, "{name}");
                *looked.lock().expect("counted") += 1;
            }
        }
    };
    let output = Arc::new(GioExtractionOutput);
    let mut extractor = ZipExtractor::new(opener(), gio_factory(), output).with_progress(move |_| look());

    fixture
        .extract_with(&mut extractor, "Unpacked")
        .expect("extracts");

    assert!(
        *seen.lock().expect("counted") > 0,
        "it was looked at while it was built"
    );
}

/// Copy, cut and drag take the chosen items out into a folder of copies,
/// which have the modes of extracted ones. From there into another archive
/// each item keeps the whole record, an executable bit included, which the
/// copy between never has.
///
/// parity: ARC-018, ARC-026, ARC-030
#[test]
fn items_taken_from_one_archive_to_another_keep_what_was_recorded() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[
        TestMember::with_unix_mode("Docs/", file_type::DIRECTORY | 0o700, b""),
        TestMember::with_unix_mode("Docs/key.txt", file_type::REGULAR | 0o600, b"private"),
        TestMember::with_unix_mode("Docs/run.sh", file_type::REGULAR | 0o755, b"echo\n"),
        TestMember::with_unix_mode("Docs/none.txt", 0, b"nothing recorded"),
        TestMember::with_unix_mode("other.txt", file_type::REGULAR | 0o600, b"not chosen"),
    ]);
    prepare_copies_root(&copies_root()).expect("the folder of copies");
    let folder_name = copy_folder_name().expect("a name");
    let copies = copies_root().join(&folder_name);
    let request = ExtractionRequest {
        archive_uri: fixture.archive_uri(),
        destination_uri: file_uri(&copies_root()),
        folder_name,
    };
    ZipExtractor::new(opener(), gio_factory(), Arc::new(GioExtractionOutput))
        .with_selection(&["Docs/".to_owned()])
        .extract(&request, &fixture.cancel)
        .expect("the copies");
    assert_eq!(mode_of(&copies.join("Docs")), 0o700);
    assert_eq!(mode_of(&copies.join("Docs/key.txt")), 0o600);
    assert_eq!(
        mode_of(&copies.join("Docs/run.sh")) & 0o111,
        0,
        "never executable"
    );

    let other = fixture.root.join("other.txt");
    fs::write(&other, b"an item of the other archive").expect("a file");
    for ending in ["zip", "tar", "tar.gz", "7z"] {
        let target = fixture.root.join(format!("target.{ending}"));
        ox_core::archive::ZipCompressor::new()
            .compress(
                &ox_core::archive::CompressionRequest {
                    uris: vec![file_uri(&other)],
                    destination_uri: file_uri(&fixture.root),
                    archive_name: format!("target.{ending}"),
                },
                &fixture.cancel,
            )
            .expect("another archive");
        let edit = ArchiveEdit::AddItems {
            uris: vec![file_uri(&copies.join("Docs"))],
            folder: String::new(),
        };
        ArchiveEditor::new()
            .edit(&file_uri(&target), &edit, &fixture.cancel)
            .expect("goes into it");

        let recorded = recorded_modes(&target);
        let mode = |name: &str| {
            let item = recorded.iter().find(|(item, _)| item == name);
            item.unwrap_or_else(|| panic!("{ending}: {name} in {recorded:?}"))
                .1
        };
        assert_eq!(mode("Docs"), 0o700, "{ending}");
        assert_eq!(mode("Docs/key.txt"), 0o600, "{ending}");
        assert_eq!(mode("Docs/run.sh"), 0o755, "{ending}");
        assert_eq!(mode("Docs/none.txt"), 0o644, "{ending}");
        assert_eq!(mode("other.txt"), 0o644, "{ending}");
    }
    fs::remove_dir_all(&copies).expect("cleaned up");
}

/// The names and permissions the archive at `path` records, as Python or
/// the 7z crate reads them.
fn recorded_modes(path: &Path) -> Vec<(String, u32)> {
    if path.extension().is_some_and(|ending| ending == "7z") {
        let mut file = fs::File::open(path).expect("the 7z");
        let archive =
            sevenz_rust2::Archive::read(&mut file, &sevenz_rust2::Password::empty()).expect("reads");
        let entries = archive.files.iter();
        return entries
            .map(|entry| (entry.name.clone(), (entry.windows_attributes >> 16) & 0o7777))
            .collect();
    }
    let script = "import sys, tarfile, zipfile\n\
                  if sys.argv[1].endswith('.zip'):\n\
                  \x20   items = [(i.filename, i.external_attr >> 16) for i in zipfile.ZipFile(sys.argv[1]).infolist()]\n\
                  else: items = [(i.name, i.mode) for i in tarfile.open(sys.argv[1]).getmembers()]\n\
                  for name, mode in items: print(name.rstrip('/'), mode & 0o7777, sep='=')\n";
    let output = Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .output()
        .expect("Python 3 is required to read archives");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("text");
    text.lines()
        .map(|line| {
            let (name, mode) = line.split_once('=').expect("a name and a mode");
            (name.to_owned(), mode.parse().expect("a number"))
        })
        .collect()
}

/// A file opened from an archive is a read-only copy for the user alone,
/// whatever the archive records.
///
/// parity: ARC-006, ARC-018
#[test]
fn a_file_opened_from_an_archive_is_the_users_alone() {
    let fixture = ExtractionFixture::new();
    fixture.write_zip(&[
        TestMember::with_unix_mode("key.txt", file_type::REGULAR | 0o600, b"private"),
        TestMember::with_unix_mode("open.txt", file_type::REGULAR | 0o777, b"open"),
    ]);
    let browser = ArchiveBrowser::new(opener(), fixture.root.join("previews"));
    for member in ["key.txt", "open.txt"] {
        let copy = browser
            .preview_member(&fixture.archive_uri(), member, &fixture.cancel)
            .expect("opens");
        assert_eq!(mode_of(&copy.path), 0o400, "{member}");
        assert_eq!(
            mode_of(copy.path.parent().expect("its folder")),
            0o700,
            "{member}"
        );
    }
}
