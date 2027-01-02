// SPDX-License-Identifier: AGPL-3.0-only
//! What tells an item an operation put somewhere apart from another one
//! that is there later, so Undo never takes the second for the first.
//!
//! The file itself is compared, by its inode and when that was made, where
//! the drive keeps them: an item edited in place is still the item, and a
//! new file under an inode that became free is not. A program that saves by
//! replacing the file makes another one, which nothing tells apart from a
//! file that has nothing to do with it. So only the Undo of a job whose
//! items met each other checks its items ([`UndoRecord::Expects`]), where a
//! mistake would put one file in the place of another; any other Undo takes
//! what is at the place, as before.
//!
//! What cannot be read, when the mark is made or when it is checked, is
//! never taken for a match.
//!
//! [`UndoRecord::Expects`]: crate::ops::UndoRecord::Expects

use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rustix::fs::{Mode, OFlags};

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::{Node, NodeKind};

/// The file systems whose files may get other inode numbers while they are
/// in use, by `statfs` type: FAT, exFAT, any through FUSE, and shares
/// mounted by the system, whose server may give none.
const CHANGING_INODES: [rustix::fs::FsWord; 5] = [0x4d44, 0x2011_bab0, 0x6573_5546, 0xff53_4d42, 0xfe53_4d42];

/// The file systems known to keep a file's number and the time it was made
/// when it is renamed, by `statfs` type: ext2 to ext4, Btrfs, XFS, ZFS, F2FS,
/// bcachefs and tmpfs. Not an overlay, as in a live session or a container.
const TELLS_FILES_APART: [rustix::fs::FsWord; 7] = [
    0xef53,
    0x9123_683e,
    0x5846_5342,
    0x2fc1_2fc1,
    0xf2f5_2010,
    0xca45_1a4e,
    0x0102_1994,
];

/// How far apart two readings of one file's date may be, in seconds: FAT
/// keeps every other second.
const DATE_STEP: u64 = 2;

/// Whether the files at `path` keep their inode numbers; `None` when that
/// cannot be told.
pub(crate) fn keeps_inodes(path: &Path) -> Option<bool> {
    let kind = rustix::fs::statfs(path).ok()?;
    Some(!CHANGING_INODES.contains(&kind.f_type))
}

/// Which file is at a place: its inode, and when that was made, where the
/// drive says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileNumber {
    inode: u64,
    made: Option<SystemTime>,
}

impl FileNumber {
    /// The file at `path` itself, not what a link leads to.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|file| Self::from_metadata(&file))
    }

    fn from_metadata(file: &Metadata) -> Self {
        Self {
            inode: file.ino(),
            made: file.created().ok(),
        }
    }

    /// Its inode, which a listing of its folder names too.
    pub(crate) fn inode(&self) -> u64 {
        self.inode
    }

    /// Whether the drive says when the file was made, without which its
    /// number may be another file's by now.
    pub(crate) fn has_age(&self) -> bool {
        self.made.is_some()
    }
}

/// A file that went to the Trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrashedFile {
    /// Which file it is.
    pub(crate) number: FileNumber,
    /// Where the Trash kept it then.
    pub(crate) place: PathBuf,
}

impl TrashedFile {
    /// Whether that very file is still at its place.
    pub(crate) fn is_there(&self) -> bool {
        FileNumber::of(&self.place) == Some(self.number)
    }
}

/// The files that went to the Trash, by the path each had. Only those are
/// here that certainly are the ones the Trash took, on a drive that certainly
/// tells its files apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrashedFiles(HashMap<PathBuf, TrashedFile>);

impl TrashedFiles {
    /// Moves `node` to the Trash and notes which file went there. The file is
    /// held open meanwhile, so the system says where that very file is
    /// afterwards, whatever another program put under its name.
    ///
    /// # Errors
    ///
    /// As [`Node::trash`].
    pub(crate) fn trash(&mut self, node: &dyn Node, cancel: &Cancellation) -> Result<(), TransferError> {
        let held = node.walks_by_path().and_then(|path| Some((held(&path)?, path)));
        node.trash(cancel)?;
        if let Some((file, path)) = held {
            match trashed_file(&file) {
                Some(trashed) => self.0.insert(path, trashed),
                None => self.0.remove(&path),
            };
        }
        Ok(())
    }

    /// The file that went to the Trash from `path`, when that is certain.
    pub(crate) fn from(&self, path: &Path) -> Option<&TrashedFile> {
        self.0.get(path)
    }

    #[cfg(test)]
    pub(crate) fn of(path: PathBuf, file: TrashedFile) -> Self {
        Self(HashMap::from([(path, file)]))
    }

    /// Adds those of `other`.
    pub(crate) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

/// The item at `path` itself, held without opening what is in it, on a drive
/// that certainly tells its files apart.
fn held(path: &Path) -> Option<File> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::empty()).ok()?;
    let kind = rustix::fs::fstatfs(&file).ok()?.f_type;
    TELLS_FILES_APART.contains(&kind).then(|| File::from(file))
}

/// Where the Trash keeps the held `file` now; `None` when that very file is
/// not in a Trash folder with its description.
fn trashed_file(file: &File) -> Option<TrashedFile> {
    let number = FileNumber::from_metadata(&file.metadata().ok()?);
    let place = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
    let files = place.parent().filter(|folder| folder.ends_with("files"))?;
    let mut description = place.file_name()?.to_owned();
    description.push(".trashinfo");
    let is_described = files.parent()?.join("info").join(description).is_file();
    let trashed = TrashedFile { number, place };
    (is_described && number.has_age() && trashed.is_there()).then_some(trashed)
}

/// An item as it was when an operation had put it in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemMark {
    kind: NodeKind,
    /// Which file it is, for a local item.
    file: Option<FileNumber>,
    size: u64,
    /// Its date, in seconds since the Unix epoch.
    modified: Option<u64>,
}

impl ItemMark {
    /// The mark of the item at `node` now; `None` when it cannot be read.
    pub(crate) fn of(node: &dyn Node) -> Option<Self> {
        let info = node.info(None).ok()?;
        let since_epoch = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).ok();
        let modified = info.modified.and_then(since_epoch);
        Some(Self {
            kind: info.kind,
            file: local_path(&node.uri()).and_then(|path| FileNumber::of(&path)),
            size: info.size,
            modified: modified.map(|time| time.as_secs()),
        })
    }

    /// [`Self::of`] for a local item, which costs next to nothing.
    pub(crate) fn of_local(node: &dyn Node) -> Option<Self> {
        local_path(&node.uri())?;
        Self::of(node)
    }

    /// Whether the item at `node` is still the one marked. A folder on a
    /// drive that keeps no inodes is any folder: its date changes with what
    /// goes in and out of it.
    pub(crate) fn is_at(&self, node: &dyn Node) -> bool {
        let Some(now) = Self::of(node) else {
            return false;
        };
        match local_path(&node.uri()) {
            Some(path) => {
                // The drive the item is on: a link is asked about by its
                // folder, as the system answers for what the link leads to.
                let on_drive = match now.kind {
                    NodeKind::Symlink => path.parent().unwrap_or(&path),
                    _ => &path,
                };
                keeps_inodes(on_drive).is_some_and(|keeps| self.is_same(&now, keeps))
            }
            None => self.is_same(&now, false),
        }
    }

    /// Whether `now` is the item marked, on a drive that keeps inodes or
    /// not. A fact missing on either side is no match.
    fn is_same(&self, now: &Self, keeps_inodes: bool) -> bool {
        if self.kind != now.kind {
            return false;
        }
        let has_same_facts = || {
            self.size == now.size
                && self
                    .modified
                    .zip(now.modified)
                    .is_some_and(|(was, is)| was.abs_diff(is) <= DATE_STEP)
        };
        if keeps_inodes {
            return self.file.zip(now.file).is_some_and(|(was, is)| {
                let is_as_old = match (was.made, is.made) {
                    (Some(was), Some(is)) => was == is,
                    // The number alone may be another file's by now.
                    _ => self.kind == NodeKind::Directory || has_same_facts(),
                };
                was.inode == is.inode && is_as_old
            });
        }
        self.kind == NodeKind::Directory || has_same_facts()
    }
}

/// The path of a `file:` address.
fn local_path(uri: &str) -> Option<std::path::PathBuf> {
    uri.starts_with("file:")
        .then(|| gio::prelude::FileExt::path(&gio::File::for_uri(uri)))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gio_node::GioNode;
    use crate::location::file_uri;

    /// An edit in place keeps the item; another file of the same name, size
    /// and date does not, nor does an empty place.
    #[test]
    fn an_edited_file_is_the_same_and_a_new_one_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("minutes.txt");
        let node = GioNode::new(&file_uri(&path));
        assert!(ItemMark::of(&node).is_none());
        std::fs::write(&path, b"one").unwrap();
        let mark = ItemMark::of_local(&node).expect("a mark");
        assert!(mark.is_at(&node));
        std::fs::write(&path, b"edited since").unwrap();
        assert!(mark.is_at(&node), "edited in place");
        std::fs::write(temp.path().join("other"), b"one").unwrap();
        std::fs::rename(temp.path().join("other"), &path).unwrap();
        assert!(!mark.is_at(&node), "another file");
        std::fs::remove_file(&path).unwrap();
        assert!(!mark.is_at(&node));
        std::fs::create_dir(&path).unwrap();
        assert!(!mark.is_at(&node), "a folder");
    }

    /// A link is compared as itself, also when what it leads to is gone, as
    /// once a relative one is in the Recycle Bin.
    #[test]
    fn a_link_that_leads_nowhere_is_still_the_same_link() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("latest");
        let node = GioNode::new(&file_uri(&path));
        std::os::unix::fs::symlink("gone.txt", &path).unwrap();
        let mark = ItemMark::of_local(&node).expect("a mark");
        assert!(mark.is_at(&node));
        // Made beside the first, so that it cannot get its number.
        std::os::unix::fs::symlink("gone.txt", temp.path().join("other")).unwrap();
        std::fs::rename(temp.path().join("other"), &path).unwrap();
        assert!(!mark.is_at(&node), "another link");
    }

    /// Without inodes, size and date tell files apart.
    #[test]
    fn without_inodes_size_and_date_decide() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("minutes.txt");
        let node = GioNode::new(&file_uri(&path));
        std::fs::write(&path, b"one").unwrap();
        let mark = ItemMark::of(&node).unwrap();
        assert!(mark.is_same(&ItemMark::of(&node).unwrap(), false));
        std::fs::write(&path, b"longer").unwrap();
        assert!(!mark.is_same(&ItemMark::of(&node).unwrap(), false));
    }

    /// A number or date that is missing, before, now or both times, never
    /// makes a match.
    #[test]
    fn a_missing_fact_is_no_match() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("minutes.txt");
        std::fs::write(&path, b"one").unwrap();
        let mark = ItemMark::of(&GioNode::new(&file_uri(&path))).unwrap();
        assert!(mark.is_same(&mark, true) && mark.is_same(&mark, false));
        let no_number = ItemMark {
            file: None,
            ..mark.clone()
        };
        let no_date = ItemMark {
            modified: None,
            ..mark.clone()
        };
        for (was, now) in [(&no_number, &mark), (&mark, &no_number), (&no_number, &no_number)] {
            assert!(!was.is_same(now, true));
        }
        for (was, now) in [(&no_date, &mark), (&mark, &no_date), (&no_date, &no_date)] {
            assert!(!was.is_same(now, false));
        }
        // The number is there, but not when the file was made.
        let unaged = |modified| ItemMark {
            file: mark.file.map(|file| FileNumber { made: None, ..file }),
            modified,
            ..mark.clone()
        };
        assert!(unaged(mark.modified).is_same(&unaged(mark.modified), true));
        assert!(!unaged(None).is_same(&unaged(None), true));
    }

    /// A file is noted only when that very file is in a Trash folder with its
    /// description: not one that stayed, went elsewhere or was replaced
    /// while another took its name to the Trash, nor one of a drive that is not known
    /// to tell its files apart.
    ///
    /// parity: OPS-029
    #[test]
    fn only_the_very_file_the_trash_took_is_noted() {
        assert!(
            held(Path::new("/proc/self/status")).is_none(),
            "not a known drive"
        );
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        for name in ["Trash/files", "Trash/info", "Trash/other", "files"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        std::fs::write(at("Trash/info/a.trashinfo"), "[Trash Info]\n").unwrap();
        let hold = || {
            std::fs::write(at("a"), "held").unwrap();
            held(&at("a"))
        };
        let Some(file) = hold() else {
            return; // An overlay, as in a container, does not tell files apart.
        };
        assert_eq!(trashed_file(&file), None, "it stayed");
        std::fs::rename(at("a"), at("files/a")).unwrap();
        assert_eq!(trashed_file(&file), None, "elsewhere");
        std::fs::rename(at("files/a"), at("Trash/files/b")).unwrap();
        assert_eq!(trashed_file(&file), None, "without a description");
        std::fs::rename(at("Trash/files/b"), at("Trash/files/a")).unwrap();
        let number = FileNumber::of(&at("Trash/files/a")).unwrap();
        let place = at("Trash/files/a").canonicalize().unwrap();
        assert_eq!(trashed_file(&file), Some(TrashedFile { number, place }));

        std::fs::rename(at("Trash/files/a"), at("Trash/other/a")).unwrap();
        assert_eq!(trashed_file(&file), None, "not among the Trash's files");

        // Emptied at once, while another file has the name the system then
        // gives for the one that is gone.
        std::fs::rename(at("Trash/other/a"), at("Trash/files/a")).unwrap();
        std::fs::remove_file(at("Trash/files/a")).unwrap();
        std::fs::write(at("Trash/files/a (deleted)"), "another").unwrap();
        std::fs::write(at("Trash/info/a (deleted).trashinfo"), "[Trash Info]\n").unwrap();
        assert_eq!(trashed_file(&file), None, "gone from there");

        // Another program saves over it right before the Trash takes the name.
        let file = hold().unwrap();
        std::fs::write(at("new"), "another").unwrap();
        std::fs::rename(at("new"), at("a")).unwrap();
        std::fs::rename(at("a"), at("Trash/files/a")).unwrap();
        assert_eq!(trashed_file(&file), None, "another file went there");
    }
}
