// SPDX-License-Identifier: AGPL-3.0-only
//! A ZIP the app writes records the permissions of the items that go into
//! it (ARC-023, ARC-030), so a private file packed and unpacked by the app
//! is still private (ARC-018), whichever way it went in.

mod archive_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ox_core::archive::{
    ArchiveEdit, ArchiveEditor, ArchivePassword, CompressionRequest, ExtractionRequest, GioExtractionOutput,
    ZipCompressor, ZipExtractor,
};

use archive_support::{
    file_type, file_uri, gio_factory, incompressible_bytes, mode_of, opener, process_umask, zip_bytes,
    ExtractionFixture, TestMember,
};

/// The DOS attributes of a folder, and of a file that is read-only.
const FOLDER: u32 = 0x10;
const READ_ONLY: u32 = 0x01;

/// The items to pack in the folder `Künstler`, `/` ending a folder's name:
/// their mode, and the permissions and DOS attributes a ZIP records.
const ITEMS: [(&str, u32, u32, u32); 10] = [
    ("private.txt", 0o600, 0o600, 0),
    ("Entwürfe 計画/", 0o700, 0o700, FOLDER),
    ("Entwürfe 計画/schlüssel é.txt", 0o600, 0o600, 0),
    ("open.txt", 0o644, 0o644, 0),
    ("open/", 0o755, 0o755, FOLDER),
    ("open/tool.sh", 0o755, 0o755, 0),
    ("group.txt", 0o640, 0o640, 0),
    ("locked.txt", 0o444, 0o444, READ_ONLY),
    ("special.sh", 0o4755, 0o755, 0),
    ("sticky/", 0o1775, 0o775, FOLDER),
];

/// Makes `Künstler` with [`ITEMS`] in `root`, itself 0700.
fn make_items(root: &Path) -> PathBuf {
    let folder = root.join("Künstler");
    fs::create_dir(&folder).expect("a folder");
    for (name, ..) in ITEMS {
        let path = folder.join(name);
        if name.ends_with('/') {
            fs::create_dir(path).expect("a folder");
        } else {
            fs::write(path, name).expect("a file");
        }
    }
    for (name, mode, ..) in ITEMS {
        fs::set_permissions(folder.join(name), fs::Permissions::from_mode(mode)).expect("its mode");
    }
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("its mode");
    folder
}

/// Each item the ZIP at `path` records with its external attributes, as
/// Python reads them; every one is said to be made on Unix.
fn recorded(path: &Path) -> Vec<(String, u32)> {
    let script = "import sys, zipfile\n\
                  for i in zipfile.ZipFile(sys.argv[1]).infolist():\n\
                  \x20   assert i.create_system == 3 or i.filename.startswith('kept')\n\
                  \x20   sys.stdout.buffer.write(f'{i.filename}={i.external_attr}\\n'.encode())\n";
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
            let (name, attributes) = line.split_once('=').expect("a name and attributes");
            (name.to_owned(), attributes.parse().expect("a number"))
        })
        .collect()
}

/// Checks that the ZIP at `path` records [`ITEMS`] in the folder `prefix`,
/// and that they come out of it as private as they were.
fn check(fixture: &ExtractionFixture, path: &Path, prefix: &str, password: Option<&str>) {
    let recorded = recorded(path);
    let packed = format!("{prefix}Künstler/");
    let attributes = |name: &str| {
        let item = recorded.iter().find(|(item, _)| item == name);
        item.unwrap_or_else(|| panic!("{name} in {recorded:?}")).1
    };
    assert_eq!(
        attributes(&packed),
        ((file_type::DIRECTORY | 0o700) << 16) | FOLDER
    );
    for (name, _, permissions, dos) in ITEMS {
        let kind = if name.ends_with('/') {
            file_type::DIRECTORY
        } else {
            file_type::REGULAR
        };
        assert_eq!(
            attributes(&format!("{packed}{name}")),
            ((kind | permissions) << 16) | dos,
            "{name}"
        );
    }

    let folder_name = "Out".to_owned();
    let request = ExtractionRequest {
        archive_uri: file_uri(path),
        destination_uri: fixture.destination_uri(),
        folder_name,
    };
    let mut extractor = ZipExtractor::new(opener(), gio_factory(), Arc::new(GioExtractionOutput));
    if let Some(password) = password {
        extractor = extractor.with_password(ArchivePassword::from(password));
    }
    extractor.extract(&request, &fixture.cancel).expect("unpacks");
    let out = fixture.destination.join("Out").join(&packed);
    assert_eq!(mode_of(&out), 0o700);
    for (name, _, permissions, _) in ITEMS {
        let usual = if name.ends_with('/') { 0o777 } else { 0o666 };
        assert_eq!(
            mode_of(&out.join(name)),
            usual & !process_umask() & (permissions | 0o700),
            "{name}"
        );
    }
}

/// Packs `folder` as `name` with `compressor`.
fn compress(fixture: &ExtractionFixture, compressor: ZipCompressor, folder: &Path, name: &str) -> PathBuf {
    let request = CompressionRequest {
        uris: vec![file_uri(folder)],
        destination_uri: file_uri(&fixture.root),
        archive_name: name.to_owned(),
    };
    let mut compressor = compressor;
    compressor.compress(&request, &fixture.cancel).expect("packs");
    fixture.root.join(name)
}

fn edit(fixture: &ExtractionFixture, path: &Path, edit: &ArchiveEdit) {
    ArchiveEditor::new()
        .edit(&file_uri(path), edit, &fixture.cancel)
        .expect("the ZIP can be changed");
}

/// parity: ARC-018, ARC-023
#[test]
fn a_compressed_folder_keeps_private_items_private() {
    let fixture = ExtractionFixture::new();
    let folder = make_items(&fixture.root);
    let path = compress(&fixture, ZipCompressor::new(), &folder, "New.zip");
    check(&fixture, &path, "", None);
}

/// parity: ARC-018, ARC-023
#[test]
fn a_compressed_folder_with_a_password_keeps_private_items_private() {
    let fixture = ExtractionFixture::new();
    let folder = make_items(&fixture.root);
    let compressor = ZipCompressor::new().with_password(ArchivePassword::from("made up"));
    let path = compress(&fixture, compressor, &folder, "New.zip");
    check(&fixture, &path, "", Some("made up"));
}

/// Several workers write a large ZIP, whose entries are recorded later.
///
/// parity: ARC-018, ARC-023
#[test]
fn a_large_compressed_folder_keeps_private_items_private() {
    let fixture = ExtractionFixture::new();
    let folder = make_items(&fixture.root);
    fs::write(folder.join("large.bin"), incompressible_bytes(5 * 1024 * 1024)).expect("a file");
    let path = compress(&fixture, ZipCompressor::new(), &folder, "New.zip");
    check(&fixture, &path, "", None);
}

/// New > Compressed folder makes an empty ZIP; the items are added later.
///
/// parity: ARC-018, ARC-030
#[test]
fn items_added_to_an_empty_zip_keep_their_permissions() {
    let fixture = ExtractionFixture::new();
    let folder = make_items(&fixture.root);
    let path = fixture.root.join("New.zip");
    fs::write(&path, [b"PK\x05\x06".as_slice(), &[0; 18]].concat()).expect("an empty ZIP");
    let add = ArchiveEdit::AddItems {
        uris: vec![file_uri(&folder)],
        folder: String::new(),
    };
    edit(&fixture, &path, &add);
    check(&fixture, &path, "", None);
}

/// Items added to a ZIP, into a folder made in it, are recorded as they
/// are, and those in it already as they were, whatever that says.
///
/// parity: ARC-018, ARC-030
#[test]
fn a_changed_zip_keeps_what_it_recorded_of_its_other_items() {
    let fixture = ExtractionFixture::new();
    let folder = make_items(&fixture.root);
    let path = fixture.root.join("Mixed.zip");
    let kept = [
        TestMember::with_unix_mode("kept private.txt", file_type::REGULAR | 0o600, b"a"),
        TestMember::with_unix_mode("kept special.sh", file_type::REGULAR | 0o4755, b"b"),
        TestMember::with_unix_mode("kept without.txt", 0, b"c"),
        TestMember::with_unix_mode("kept locked.txt", file_type::REGULAR | 0o444, b"d"),
        TestMember::with_unix_mode("kept folder/", file_type::DIRECTORY | 0o700, b""),
    ];
    fs::write(&path, zip_bytes(&kept)).expect("a ZIP");
    let before = recorded(&path);

    let make = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "Added".to_owned(),
    };
    edit(&fixture, &path, &make);
    let add = ArchiveEdit::AddItems {
        uris: vec![file_uri(&folder)],
        folder: "Added/".to_owned(),
    };
    edit(&fixture, &path, &add);

    let after = recorded(&path);
    for item in &before {
        assert!(after.contains(item), "{item:?} in {after:?}");
    }
    let made = (
        "Added/".to_owned(),
        ((file_type::DIRECTORY | 0o755) << 16) | FOLDER,
    );
    assert!(after.contains(&made), "{after:?}");
    check(&fixture, &path, "Added/", None);
}
