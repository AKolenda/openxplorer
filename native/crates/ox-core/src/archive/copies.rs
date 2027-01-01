// SPDX-License-Identifier: AGPL-3.0-only
//! Copies of items taken out of a ZIP browsed as a folder (ARC-026).
//!
//! Copy (Ctrl+C) and dragging items out of a ZIP need real files, which
//! other folders and applications can read. The selected members are
//! extracted, with every rule of the extractor, into a new folder below
//! [`copies_root`] (the user's cache, on disk rather than in memory), and
//! the clipboard or the drag hands over those files, as Explorer hands
//! over files it extracts to its temporary folder. Copies are left for
//! the paste or drop to read and are removed a day later
//! ([`remove_old_copies`]), when the app next starts or copies, with
//! what an extraction stopped by a crash left there. What the archive
//! records about their permissions is remembered beside them, for copies
//! that go into another archive.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use super::extract::is_staging_name;
use crate::random::{random_hex, NAME_BYTES};

/// How long copies are kept for a later paste or drop.
pub const COPY_LIFETIME: Duration = Duration::from_hours(24);

/// The prefix of each copy's folder name.
const COPY_PREFIX: &str = "copy-";

/// Where copies taken out of ZIPs go: `$XDG_CACHE_HOME/winspace/zip-copies`.
pub fn copies_root() -> PathBuf {
    glib::user_cache_dir().join("winspace").join("zip-copies")
}

/// Creates `root` as a private folder (`0700`) when it is missing.
///
/// # Errors
///
/// When the folder cannot be created or is a symlink.
pub fn prepare_copies_root(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::other("the folder for copies from ZIPs is a symlink"));
        }
        Ok(metadata) if metadata.is_dir() => {
            return fs::set_permissions(root, fs::Permissions::from_mode(0o700));
        }
        Ok(_) => return Err(io::Error::other("the folder for copies from ZIPs is a file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::DirBuilder::new().recursive(true).mode(0o700).create(root)
}

/// A new, unpredictable folder name for one copy.
///
/// # Errors
///
/// When the system's random source cannot be read.
pub fn copy_folder_name() -> io::Result<String> {
    Ok(format!("{COPY_PREFIX}{}", random_hex(NAME_BYTES)?))
}

/// The path of `member` (as the archive browser names it) inside the copy
/// folder `folder`.
pub fn copied_member(folder: &Path, member: &str) -> PathBuf {
    member
        .trim_end_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .fold(folder.to_path_buf(), |path, segment| path.join(segment))
}

/// The folders of copies whose permissions are remembered: the last ones
/// made, which the clipboard and a drag can still hand over.
const REMEMBERED_FOLDERS: usize = 4;

/// The permissions an archive records for the items in one folder of
/// copies, by their paths; none for an item it records none for.
type CopiedPermissions = HashMap<PathBuf, Option<u32>>;

/// What the archives of the last folders of copies record, newest last.
static RECORDED: Mutex<VecDeque<(PathBuf, CopiedPermissions)>> = Mutex::new(VecDeque::new());

/// Remembers what the archive records for the copies made in `folder`. The
/// copies themselves never get all of it (ARC-018), so another archive they
/// go into takes it from here.
pub(super) fn remember_permissions(folder: PathBuf, permissions: CopiedPermissions) {
    let mut recorded = RECORDED.lock().unwrap_or_else(PoisonError::into_inner);
    recorded.push_back((folder, permissions));
    while recorded.len() > REMEMBERED_FOLDERS {
        recorded.pop_front();
    }
}

/// What is known of the permissions of the item at `path` in the archive it
/// was taken out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// It is no copy taken out of an archive.
    NoCopy,
    /// It is one, of which the archive recorded these, or none.
    Recorded(Option<u32>),
    /// It is one an earlier run of the app made, or an old one: its own
    /// mode still lacks what the archive did not allow.
    Forgotten,
}

impl Origin {
    /// That of the item at `path`.
    pub(super) fn of(path: &Path) -> Self {
        if !path.starts_with(copies_root()) {
            return Self::NoCopy;
        }
        let recorded = RECORDED.lock().unwrap_or_else(PoisonError::into_inner);
        recorded
            .iter()
            .rev()
            .find(|(folder, _)| path.starts_with(folder))
            .and_then(|(_, permissions)| permissions.get(path))
            .map_or(Self::Forgotten, |permissions| Self::Recorded(*permissions))
    }
}

/// Removes the copies in `root` older than `lifetime`, and the staging
/// folders of extractions into `root` that never finished. Best effort
/// and blocking: a copy that cannot be removed is left for the next
/// time. Only folders this module or the extractor names are touched,
/// and links are never followed.
pub fn remove_old_copies(root: &Path, lifetime: Duration) {
    remove_old_folders(
        root,
        |name| name.starts_with(COPY_PREFIX) || is_staging_name(name),
        lifetime,
    );
}

/// Removes the folders in `root` whose names `is_ours` accepts and that
/// are older than `lifetime`, by their modification time. Best effort and
/// blocking; links are never followed.
pub(super) fn remove_old_folders(root: &Path, is_ours: impl Fn(&str) -> bool, lifetime: Duration) {
    let Ok(children) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for child in children.flatten() {
        let is_copy = child.file_name().to_str().is_some_and(&is_ours);
        let Ok(metadata) = child.path().symlink_metadata() else {
            continue;
        };
        let is_old = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > lifetime);
        if is_copy && metadata.is_dir() && is_old {
            let _ = fs::remove_dir_all(child.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// parity: ARC-026
    #[test]
    fn old_copies_and_staging_folders_are_removed_and_nothing_else() {
        let root = tempfile::tempdir().expect("a folder");
        let copies = root.path().join("zip-copies");
        prepare_copies_root(&copies).expect("created");
        let old = copies.join(copy_folder_name().expect("random"));
        let fresh = copies.join(copy_folder_name().expect("random"));
        let other = copies.join("notes");
        let old_staging = copies.join(format!(".openxplorer-extract-{}.part", "0a".repeat(NAME_BYTES)));
        let fresh_staging = copies.join(format!(".openxplorer-extract-{}.part", "1b".repeat(NAME_BYTES)));
        for folder in [&old, &fresh, &other, &old_staging, &fresh_staging] {
            fs::create_dir_all(folder.join("inner")).expect("a folder");
        }
        let long_ago = SystemTime::now() - Duration::from_hours(3 * 24);
        for folder in [&old, &other, &old_staging] {
            fs::File::open(folder)
                .and_then(|folder| folder.set_modified(long_ago))
                .expect("aged");
        }

        remove_old_copies(&copies, COPY_LIFETIME);

        assert!(!old.exists());
        assert!(fresh.exists());
        assert!(!old_staging.exists(), "an extraction stopped by a crash");
        assert!(fresh_staging.exists(), "an extraction that may still run");
        assert!(other.exists(), "only the copies' own folders");
        assert_eq!(
            copied_member(&fresh, "tidewater/maps/"),
            fresh.join("tidewater").join("maps")
        );
        let mode = fs::metadata(&copies).expect("listed").permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
