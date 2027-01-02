// SPDX-License-Identifier: AGPL-3.0-only
//! Items whose look fails while the folder holding them is fine: the
//! mount point of a share or FUSE driver that quit, a file on a bad spot
//! of the disk. GIO's enumerator gives the error in place of the row and
//! does not name the item. Only the item is unreadable, so the folder is
//! listed with a row that says what is known without it.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use gio::prelude::*;
use rustix::fs::{FileType, Mode, OFlags};

use super::classify::FOLDER_MIME_TYPE;
use super::{entry_from_info, Entry};
use crate::search::{read_mounts, Mount};
use crate::share_watch::is_local;

/// The items of one folder on this computer whose look failed, noted by
/// the threads that read it.
#[derive(Debug)]
pub(crate) struct Failures {
    folder: gio::File,
    /// Some item of the folder was read.
    any_read: AtomicBool,
    noted: Mutex<Noted>,
}

#[derive(Debug, Default)]
struct Noted {
    /// The mount points in the folder, by name, once an item failed.
    mounts: Option<HashSet<OsString>>,
    names: Vec<OsString>,
    /// The first failure that the folder's own file system gave.
    own: Option<glib::Error>,
}

impl Failures {
    /// None yet in `folder`; `any_read` says whether an item of it was read.
    pub(crate) fn new(folder: &gio::File, any_read: bool) -> Self {
        Self {
            folder: folder.clone(),
            any_read: AtomicBool::new(any_read),
            noted: Mutex::default(),
        }
    }

    /// Notes that an item was read.
    pub(crate) fn note_read(&self) {
        self.any_read.store(true, Ordering::Relaxed);
    }

    /// Notes that the look at the item `name` failed with `error`.
    ///
    /// # Errors
    ///
    /// `error` when it is the folder's: the listing was cancelled, the
    /// folder is on a share, whose other items would be asked in vain, or
    /// the driver of its own file system quit.
    pub(crate) fn add(&self, name: &OsStr, error: glib::Error) -> Result<(), glib::Error> {
        if error.matches(gio::IOErrorEnum::Cancelled) {
            return Err(error);
        }
        let mut noted = self.noted.lock().unwrap_or_else(PoisonError::into_inner);
        if noted.mounts.is_none() {
            noted.mounts = mounts_in(&self.folder);
        }
        let Some(mounts) = &noted.mounts else {
            return Err(error);
        };
        if !mounts.contains(name) {
            if error.matches(gio::IOErrorEnum::NotConnected) {
                return Err(error);
            }
            noted.own.get_or_insert(error);
        }
        noted.names.push(name.to_owned());
        Ok(())
    }

    /// The rows of the items noted.
    ///
    /// # Errors
    ///
    /// A failure of the folder's own file system when nothing in the folder
    /// could be read: its disk is gone, not an item of it.
    pub(crate) fn into_rows(self) -> Result<Vec<Entry>, glib::Error> {
        let noted = self.noted.into_inner().unwrap_or_else(PoisonError::into_inner);
        match noted.own {
            Some(error) if !self.any_read.into_inner() => Err(error),
            _ => Ok(rows(&self.folder, &noted.names)),
        }
    }
}

/// The names of the items of `folder` that something is mounted on; `None`
/// when the folder is on a share, or is not known not to be.
pub(super) fn mounts_in(folder: &gio::File) -> Option<HashSet<OsString>> {
    // Without links, as the mount table names it.
    let path = std::fs::canonicalize(folder.path()?).ok()?;
    let mounts = read_mounts().ok()?;
    let inside = |mount: &Mount| {
        let name = (mount.path.parent()? == path).then(|| mount.path.file_name())?;
        name.map(OsStr::to_owned)
    };
    is_local(&path, &mounts).then(|| mounts.iter().filter_map(inside).collect())
}

/// A row for each of `names` in `folder`.
fn rows(folder: &gio::File, names: &[OsString]) -> Vec<Entry> {
    let Some(path) = folder.path().filter(|_| !names.is_empty()) else {
        return Vec::new();
    };
    // What the folder says of its items, without looking at them.
    let kinds: HashMap<OsString, FileType> = items_in(&path).collect();
    names
        .iter()
        .map(|name| {
            let kind = kinds.get(name).copied();
            row(&folder.child(name), &path.join(name), kind, Look::Again)
        })
        .collect()
}

/// The names in the folder at `path` and what it says each item is, without
/// a look at any: [`FileType::Unknown`] where it does not say. None when
/// the folder cannot be read.
pub(super) fn items_in(path: &Path) -> impl Iterator<Item = (OsString, FileType)> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let folder = rustix::fs::open(path, flags, Mode::empty());
    let items = folder.and_then(rustix::fs::Dir::read_from).into_iter().flatten();
    items.filter_map(Result::ok).filter_map(|item| {
        let name = item.file_name().to_bytes();
        let is_item = name != b"." && name != b"..";
        is_item.then(|| (OsStr::from_bytes(name).to_owned(), item.file_type()))
    })
}

/// Whether the item itself is looked at for its row, without following a
/// link: that waits for a share mounted on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Again,
    Never,
}

/// The row of `child` at `path`, as far as its name, `kind` and, with
/// [`Look::Again`], the item itself still say. Its size, dates and rights
/// stay unknown rather than guessed.
pub(super) fn row(child: &gio::File, path: &Path, kind: Option<FileType>, look: Look) -> Entry {
    let own_facts = match look {
        Look::Again => std::fs::symlink_metadata(path).ok(),
        Look::Never => None,
    };
    let found = own_facts
        .as_ref()
        .map(|facts| FileType::from_raw_mode(facts.mode()));
    let kind = found.or(kind).filter(|kind| *kind != FileType::Unknown);
    let name = path.file_name().unwrap_or_default();
    let shown = glib::filename_display_name(name);
    let info = gio::FileInfo::new();
    info.set_name(name);
    info.set_display_name(&shown);
    info.set_is_hidden(shown.starts_with('.'));
    info.set_is_symlink(kind == Some(FileType::Symlink));
    let content_type = match kind {
        Some(FileType::Directory) => {
            info.set_file_type(gio::FileType::Directory);
            Some(FOLDER_MIME_TYPE.into())
        }
        Some(FileType::RegularFile) => {
            info.set_file_type(gio::FileType::Regular);
            Some(gio::content_type_guess(Some(name), None::<&[u8]>).0)
        }
        Some(FileType::Symlink) => {
            info.set_file_type(gio::FileType::SymbolicLink);
            Some("inode/symlink".into())
        }
        Some(_) => {
            info.set_file_type(gio::FileType::Special);
            None
        }
        None => None,
    };
    if let Some(content_type) = &content_type {
        info.set_content_type(content_type);
        info.set_icon(&gio::content_type_get_icon(content_type));
    }
    let mut row = entry_from_info(child, &info);
    if let Some(facts) = &own_facts {
        row.size = (!row.is_dir).then_some(facts.len());
        // Signed, so an item dated 1970 or earlier keeps its date.
        row.modified = Some(facts.mtime());
    }
    row
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::fd::OwnedFd;
    use std::path::PathBuf;

    use rustix::fs::{mkdirat, openat};

    use super::*;
    use crate::entry::{enumerate_folder, EntryError, EntryKind};
    use crate::test_support::{in_private_mount_namespace, CrashedMount};

    /// The rows of the folder at `path`, by name.
    fn list(path: &Path) -> Result<Vec<Entry>, EntryError> {
        let mut rows = Vec::new();
        let uri = gio::File::for_path(path).uri();
        glib::MainContext::new().block_on(enumerate_folder(&uri, |batch| rows.extend(batch)))?;
        rows.sort_by(|a: &Entry, b| a.name.cmp(&b.name));
        Ok(rows)
    }

    fn names(rows: &[Entry]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    /// A folder whose path leaves room for a name of [`ROOM`] bytes: an item
    /// with a longer one is there, and every look at it by its path fails.
    pub(crate) struct DeepFolder {
        _root: tempfile::TempDir,
        pub(crate) path: PathBuf,
        folder: OwnedFd,
    }

    /// The longest name that still makes a path.
    const ROOM: usize = 20;

    impl DeepFolder {
        pub(crate) fn new() -> Self {
            /// The longest path the system takes, without its final zero.
            const LONGEST_PATH: usize = 4095;
            const LONGEST_NAME: usize = 200;
            let root = tempfile::tempdir().expect("a temporary folder");
            let mut path = std::fs::canonicalize(root.path()).expect("its path");
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let mut folder = rustix::fs::open(&path, flags, Mode::empty()).expect("opened");
            loop {
                let left = LONGEST_PATH - 1 - ROOM - path.as_os_str().len();
                if left == 0 {
                    break;
                }
                // The last name takes what is left, and leaves no single byte.
                let length = match left - 1 {
                    length if length <= LONGEST_NAME => length,
                    length => LONGEST_NAME.min(length - 2),
                };
                let name = "d".repeat(length);
                mkdirat(&folder, name.as_str(), Mode::RWXU).expect("made");
                folder = openat(&folder, name.as_str(), flags, Mode::empty()).expect("opened");
                path.push(name);
            }
            Self {
                _root: root,
                path,
                folder,
            }
        }

        pub(crate) fn add_file(&self, name: &str) {
            let flags = OFlags::CREATE | OFlags::WRONLY | OFlags::CLOEXEC;
            openat(&self.folder, name, flags, Mode::RUSR | Mode::WUSR).expect("written");
        }
    }

    /// One item that cannot be read costs its own facts, not the folder:
    /// everything else is listed as it would be without it, whether GIO or
    /// [`super::super::local_rows`] reads the rest.
    ///
    /// parity: VIEW-047
    #[test]
    fn an_item_that_cannot_be_read_does_not_hide_the_others() {
        let too_long = "Harbour plan with a long name.txt";
        for count in [0, 3, 70, 300] {
            let folder = DeepFolder::new();
            (0..count).for_each(|index| folder.add_file(&format!("Plan {index}.txt")));
            let healthy = list(&folder.path).expect("listed");
            assert_eq!(healthy.len(), count);
            std::fs::create_dir(folder.path.join("Maps")).expect("made");
            folder.add_file(too_long);
            folder.add_file(".hidden harbour plan, longer");

            let rows = list(&folder.path).expect("the folder is listed");

            assert_eq!(rows.len(), count + 3, "{:?}", names(&rows));
            let row = rows.iter().find(|row| row.name == too_long).expect("its row");
            assert_eq!((row.kind, row.is_dir), (EntryKind::File, false));
            assert_eq!(row.type_label, "Text Document");
            assert!(row.serialized_icon.is_some());
            assert!(rows
                .iter()
                .any(|row| row.is_hidden && row.name.starts_with(".hidden")));
            let others = rows.into_iter().filter(|row| row.name.starts_with("Plan"));
            assert_eq!(others.collect::<Vec<_>>(), healthy);
        }
    }

    /// A folder of which nothing at all can be read is not listed as a
    /// folder of broken items: it says why, as ever.
    ///
    /// parity: OPS-037
    #[test]
    fn a_folder_with_nothing_readable_fails() {
        let folder = DeepFolder::new();
        for number in 1..4 {
            folder.add_file(&format!("Harbour plan number {number}.pdf"));
        }
        assert!(matches!(list(&folder.path), Err(EntryError::Failed(_))));
    }

    /// The mount point of a driver that quit is a folder nobody can look
    /// at: the folder holding it is listed with it. What is on that mount
    /// itself still fails.
    ///
    /// parity: VIEW-047
    #[test]
    fn a_crashed_mount_does_not_hide_the_folder_holding_it() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::a_crashed_mount_does_not_hide_the_folder_holding_it"
        )) {
            return;
        }
        for count in [0, 3, 70, 300] {
            let folder = tempfile::tempdir().expect("a temporary folder");
            for index in 0..count {
                std::fs::write(folder.path().join(format!("Plan {index}.txt")), "x").expect("written");
            }
            let healthy = list(folder.path()).expect("listed");
            let share = folder.path().join("Harbour");
            std::fs::create_dir(&share).expect("a mount point");
            let Some(_mount) = CrashedMount::new(&share) else {
                return;
            };
            std::os::unix::fs::symlink(share.join("Letter.txt"), folder.path().join("Letter"))
                .expect("a link into it");

            let mut rows = list(folder.path()).expect("the folder is listed");

            let at = |rows: &[Entry], name: &str| {
                let found = rows.iter().position(|row| row.name == name);
                found.expect("its row")
            };
            let row = rows.remove(at(&rows, "Harbour"));
            assert!(row.is_dir);
            assert_eq!(
                (row.kind, row.size, row.modified),
                (EntryKind::Directory, None, None)
            );
            assert_eq!(row.type_label, "File folder");
            assert!(row.serialized_icon.is_some());
            assert!(rows.remove(at(&rows, "Letter")).is_symlink);
            assert_eq!(rows, healthy);
            assert!(
                matches!(list(&share), Err(EntryError::NotConnected(_))),
                "the share itself"
            );
        }
    }

    /// A folder on a share, or on a drive whose driver quit, still fails as
    /// a whole: the items are not at fault.
    #[test]
    fn the_failure_of_the_folders_own_file_system_is_its_own() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let failures = Failures::new(&gio::File::for_path(folder.path()), true);
        let error = |kind| glib::Error::new(kind, "message");
        let name = OsStr::new("Plan.txt");
        assert!(failures.add(name, error(gio::IOErrorEnum::NotConnected)).is_err());
        assert!(failures.add(name, error(gio::IOErrorEnum::Cancelled)).is_err());
        assert!(failures.add(name, error(gio::IOErrorEnum::Failed)).is_ok());
        let elsewhere = Failures::new(&gio::File::for_uri("smb://harbornas.local/plans"), true);
        assert!(elsewhere.add(name, error(gio::IOErrorEnum::Failed)).is_err());
    }
}
