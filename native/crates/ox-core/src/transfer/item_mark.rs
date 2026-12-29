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
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::node::{Node, NodeKind};

/// The file systems whose files may get other inode numbers while they are
/// in use, by `statfs` type: FAT, exFAT, any through FUSE, and shares
/// mounted by the system, whose server may give none.
const CHANGING_INODES: [rustix::fs::FsWord; 5] = [0x4d44, 0x2011_bab0, 0x6573_5546, 0xff53_4d42, 0xfe53_4d42];

/// The file system of a live session, by `statfs` type, whose files may get
/// other numbers when they are renamed.
const OVERLAY: rustix::fs::FsWord = 0x794c_7630;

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
        let file = std::fs::symlink_metadata(path).ok()?;
        Some(Self {
            inode: file.ino(),
            made: file.created().ok(),
        })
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

/// Which file each item was that went to the Trash, by the path it had: a
/// rename put it there, so the file has the same number in the Trash. Only
/// items whose drive certainly tells its files apart are here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrashedFiles(HashMap<PathBuf, FileNumber>);

impl TrashedFiles {
    /// Notes which file is at `path`, right before it goes to the Trash.
    pub(crate) fn note(&mut self, path: PathBuf) {
        let kind = path.parent().and_then(|folder| rustix::fs::statfs(folder).ok());
        let is_certain =
            kind.is_some_and(|kind| kind.f_type != OVERLAY && !CHANGING_INODES.contains(&kind.f_type));
        let number = FileNumber::of(&path).filter(|number| is_certain && number.has_age());
        match number {
            Some(number) => self.0.insert(path, number),
            None => self.0.remove(&path),
        };
    }

    /// The file that was at `path`, when it was noted.
    pub(crate) fn number(&self, path: &Path) -> Option<FileNumber> {
        self.0.get(path).copied()
    }

    /// Adds those of `other`.
    pub(crate) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }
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
            Some(path) => keeps_inodes(&path).is_some_and(|keeps| self.is_same(&now, keeps)),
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
}
