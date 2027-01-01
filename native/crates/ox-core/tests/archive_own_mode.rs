// SPDX-License-Identifier: AGPL-3.0-only
//! An archive the app makes of private items, or adds them to, is private
//! itself (ARC-018): otherwise others could read the items through it. It
//! only ever loses rights, and it never has more than it ends with, also
//! while it is written.

mod archive_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ox_core::archive::{ArchiveEdit, ArchiveEditor, CompressionRequest, ZipCompressor};
use ox_core::transfer::Cancellation;

use archive_support::{file_uri, incompressible_bytes, mode_of, process_umask};

/// Every format the app makes; the first three it also adds items to here.
const NAMES: [&str; 6] = [
    "New.zip",
    "New.tar.gz",
    "New.7z",
    "New.tar",
    "New.tar.bz2",
    "New.tar.xz",
];

fn set(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("its mode");
}

/// A folder `Items` of 0755 in `root` that holds `inside`: a file, or a
/// folder with an open file when its name ends with `/`, of `mode`.
fn items(root: &Path, inside: &str, mode: u32) -> PathBuf {
    let folder = root.join("Items");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir(&folder).expect("a folder");
    fs::write(folder.join("open.txt"), b"open").expect("a file");
    set(&folder.join("open.txt"), 0o644);
    set(&folder, 0o755);
    let item = folder.join(inside);
    if inside.ends_with('/') {
        fs::create_dir(&item).expect("a folder");
        fs::write(item.join("inner.txt"), b"inner").expect("a file");
        set(&item.join("inner.txt"), 0o644);
    } else {
        fs::write(&item, incompressible_bytes(2000)).expect("a file");
    }
    set(&item, mode);
    folder
}

fn compress(root: &Path, items: &Path, name: &str) -> PathBuf {
    let request = CompressionRequest {
        uris: vec![file_uri(items)],
        destination_uri: file_uri(root),
        archive_name: name.to_owned(),
    };
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .expect("packs");
    root.join(name)
}

fn add(archive: &Path, items: &Path) {
    let edit = ArchiveEdit::AddItems {
        uris: vec![file_uri(items)],
        folder: String::new(),
    };
    ArchiveEditor::new()
        .edit(&file_uri(archive), &edit, &Cancellation::new())
        .expect("goes in");
}

/// What is packed, and the rights it takes from group and others.
const PACKED: [(&str, u32, u32); 8] = [
    ("private.txt", 0o600, 0o077),
    ("team.txt", 0o640, 0o007),
    ("private/", 0o700, 0o077),
    ("team/", 0o750, 0o007),
    ("open.sh", 0o755, 0),
    ("plain.txt", 0o644, 0),
    ("locked.txt", 0o444, 0),
    ("folder/", 0o755, 0),
];

/// parity: ARC-018, ARC-023
#[test]
fn an_archive_of_private_items_is_private() {
    let root = tempfile::tempdir().expect("a folder");
    let usual = 0o666 & !process_umask();
    for name in NAMES {
        for (inside, mode, withheld) in PACKED {
            let folder = items(root.path(), inside, mode);
            let archive = compress(root.path(), &folder, name);
            assert_eq!(
                mode_of(&archive),
                usual & !withheld,
                "{name} of {inside} with {mode:o}"
            );
            fs::remove_file(archive).expect("done with");
        }
    }
}

/// parity: ARC-018, ARC-030
#[test]
fn private_items_added_to_an_archive_make_it_private() {
    let root = tempfile::tempdir().expect("a folder");
    let start = root.path().join("start.txt");
    fs::write(&start, b"start").expect("a file");
    set(&start, 0o644);
    for name in &NAMES[..3] {
        for (inside, mode, withheld) in PACKED {
            for before in [0o644, 0o664, 0o640, 0o600] {
                let archive = compress(root.path(), &start, name);
                set(&archive, before);
                let folder = items(root.path(), inside, mode);
                add(&archive, &folder);
                assert_eq!(
                    mode_of(&archive),
                    before & !withheld,
                    "{name} of {before:o} with {inside} of {mode:o}"
                );
                fs::remove_file(archive).expect("done with");
            }
        }
    }
}

/// The hidden file an archive is written to is the user's alone, also when
/// everything in it is open to all.
///
/// parity: ARC-018, ARC-023, ARC-030
#[test]
fn an_archive_is_private_while_it_is_written() {
    let root = tempfile::tempdir().expect("a folder");
    let folder = items(root.path(), "plain.txt", 0o644);
    let place = root.path().join("place");
    fs::create_dir(&place).expect("a folder");
    let seen = Arc::new(Mutex::new(Vec::new()));
    // The new archive, or the hidden file an archive is changed in.
    let watch = |seen: &Arc<Mutex<Vec<u32>>>, prefix: &'static str| {
        let (seen, place) = (Arc::clone(seen), place.clone());
        move |_| {
            for item in fs::read_dir(&place).expect("the folder") {
                let item = item.expect("an item");
                if item.file_name().to_string_lossy().starts_with(prefix) {
                    seen.lock().expect("the modes").push(mode_of(&item.path()));
                }
            }
        }
    };
    let request = CompressionRequest {
        uris: vec![file_uri(&folder)],
        destination_uri: file_uri(&place),
        archive_name: "New.zip".to_owned(),
    };
    ZipCompressor::new()
        .with_progress(watch(&seen, "New.zip"))
        .compress(&request, &Cancellation::new())
        .expect("packs");
    let mut made = std::mem::take(&mut *seen.lock().expect("the modes"));
    assert_eq!(made.pop(), Some(0o644), "once it is finished");
    assert!(
        !made.is_empty() && made.iter().all(|mode| *mode == 0o600),
        "{made:?}"
    );

    let edit = ArchiveEdit::AddItems {
        uris: vec![file_uri(&folder.join("open.txt"))],
        folder: String::new(),
    };
    ArchiveEditor::new()
        .with_progress(watch(&seen, "."))
        .edit(&file_uri(&place.join("New.zip")), &edit, &Cancellation::new())
        .expect("goes in");
    let changed = seen.lock().expect("the modes");
    assert!(
        !changed.is_empty() && changed.iter().all(|mode| *mode == 0o600),
        "{changed:?}"
    );
}

/// The usual mode is the one the folder gives new files, which a default
/// ACL decides for a team's folder instead of the umask.
///
/// parity: ARC-018, ARC-023
#[test]
fn a_teams_folder_gives_an_archive_its_usual_mode() {
    let root = tempfile::tempdir().expect("a folder");
    let team = root.path().join("team");
    fs::create_dir(&team).expect("a folder");
    // What the owner, the group and all others may do with whatever is new
    // in the folder.
    let set_rules = |owner: u16, group: u16| {
        let mut rules = 2_u32.to_le_bytes().to_vec();
        for (tag, rights) in [(1_u16, owner), (4, group), (0x20, 0)] {
            rules.extend(tag.to_le_bytes());
            rules.extend(rights.to_le_bytes());
            rules.extend(u32::MAX.to_le_bytes());
        }
        let flags = rustix::fs::XattrFlags::empty();
        rustix::fs::setxattr(&team, "system.posix_acl_default", &rules, flags)
    };
    if set_rules(7, 7).is_err() {
        // This file system has no ACLs.
        return;
    }
    fs::write(team.join("probe"), b"").expect("a file");
    assert_eq!(mode_of(&team.join("probe")), 0o660);

    let open = items(root.path(), "plain.txt", 0o644);
    assert_eq!(mode_of(&compress(&team, &open, "Open.zip")), 0o660);
    // Odd rules make no archive fail, and open none.
    for (owner, mode) in [(4, 0o460), (2, 0o200)] {
        set_rules(owner, 6).expect("the rules");
        let made = compress(&team, &open, &format!("Odd {owner}.zip"));
        assert_eq!(mode_of(&made), mode, "{owner}");
    }
    set_rules(7, 7).expect("the rules");

    let private = items(root.path(), "private.txt", 0o600);
    assert_eq!(mode_of(&compress(&team, &private, "Private.zip")), 0o600);
}
