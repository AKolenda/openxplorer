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
//! [`UndoRecord::Expects`]: crate::ops::UndoRecord::Expects

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::SystemTime;

use super::node::{Node, NodeKind};

/// The file systems whose files may get other inode numbers while they are
/// in use, by `statfs` type: FAT, exFAT, any through FUSE, and shares
/// mounted by the system, whose server may give none.
const CHANGING_INODES: [rustix::fs::FsWord; 5] = [0x4d44, 0x2011_bab0, 0x6573_5546, 0xff53_4d42, 0xfe53_4d42];

/// How far apart two readings of one file's date may be, in seconds: FAT
/// keeps every other second.
const DATE_STEP: u64 = 2;

/// Whether the files at `path` keep their inode numbers.
pub(crate) fn keeps_inodes(path: &Path) -> bool {
    rustix::fs::statfs(path).is_ok_and(|kind| !CHANGING_INODES.contains(&kind.f_type))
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
        let Some(now) = Self::of(node).filter(|now| now.kind == self.kind) else {
            return false;
        };
        let keeps = || local_path(&node.uri()).is_some_and(|path| keeps_inodes(&path));
        if let Some((was, is)) = self.file.zip(now.file).filter(|_| keeps()) {
            return was == is;
        }
        let is_same_date = match (self.modified, now.modified) {
            (Some(was), Some(is)) => was.abs_diff(is) <= DATE_STEP,
            (was, is) => was == is,
        };
        self.kind == NodeKind::Directory || (self.size == now.size && is_same_date)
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
        let mark = ItemMark {
            file: None,
            ..ItemMark::of(&node).unwrap()
        };
        assert!(mark.is_at(&node));
        std::fs::write(&path, b"longer").unwrap();
        assert!(!mark.is_at(&node));
    }
}
