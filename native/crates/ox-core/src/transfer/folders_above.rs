// SPDX-License-Identifier: AGPL-3.0-only
//! Links on an SMB share that lead back to a folder they are in.
//!
//! The server follows its own links and shows them as folders, so a link to
//! `.`, to a home folder it lies in or to the whole drive (`proc/1/root`)
//! never ends for whoever walks into it: `self/self/self/…`. `GVfs` does not
//! say that such a folder is a link, but the server numbers its files, and a
//! folder with the number of one above it is that folder.

use std::cell::RefCell;
use std::time::SystemTime;

use super::cancellation::Cancellation;
use super::node::{ItemIdentity, Node, NodeInfo, NodeKind};
use crate::location::is_smb_server;

/// What tells a folder on a share from the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderMark {
    identity: ItemIdentity,
    /// Compared too, as a server can give one number to folders on two of
    /// its drives.
    modified: Option<SystemTime>,
}

impl NodeInfo {
    /// The mark of the folder this describes, when its server numbers it.
    pub(crate) fn folder_mark(&self) -> Option<FolderMark> {
        let identity = self.identity.filter(|identity| identity.inode != 0)?;
        (self.kind == NodeKind::Directory).then_some(FolderMark {
            identity,
            modified: self.modified,
        })
    }
}

/// The folders a walk through an item on a share is in: those from the top
/// of the share down to the item, and those entered below it. Holds nothing
/// for an item elsewhere, where a link is seen to be one.
#[derive(Default)]
pub(crate) struct FoldersAbove {
    on_share: bool,
    /// The item, until the folders above it have been asked about: only an
    /// item with a folder in it needs that.
    item: Option<Box<dyn Node>>,
    folders: Vec<(Option<FolderMark>, Box<dyn Node>)>,
}

impl FoldersAbove {
    /// For a walk that starts in the folder `item`.
    pub(crate) fn of(item: &dyn Node) -> Self {
        let on_share = item.is_on_share();
        Self {
            on_share,
            item: on_share.then(|| same_node(item)).flatten(),
            folders: Vec::new(),
        }
    }

    /// Goes into the folder `node`, which `mark` tells from others.
    pub(crate) fn enter(&mut self, node: &dyn Node, mark: Option<FolderMark>) {
        if let Some(node) = self.on_share.then(|| same_node(node)).flatten() {
            self.folders.push((mark, node));
        }
    }

    /// Comes back out of the folder entered last.
    pub(crate) fn leave(&mut self) {
        if self.on_share {
            self.folders.pop();
        }
    }

    /// Whether the folder `node`, which `mark` tells from others, is one the
    /// walk is in already.
    pub(crate) fn has(&mut self, node: &dyn Node, mark: Option<FolderMark>, cancel: &Cancellation) -> bool {
        let Some(mark) = mark.filter(|_| self.on_share) else {
            return false;
        };
        if let Some(item) = self.item.take() {
            self.folders.splice(0..0, item_and_above(item, cancel));
        }
        let mut same_number = self
            .folders
            .iter()
            .filter_map(|(above, folder)| above.map(|above| (above, folder)))
            .filter(|(above, _)| above.identity == mark.identity);
        // Both are asked again, as either mark may be out of date: a folder
        // that was moved keeps its number and its date, and another one may
        // have its name now; or something was written into it, such as the
        // copy itself.
        same_number.any(|(_, folder)| {
            let now = mark_of(folder.as_ref(), cancel);
            now.is_some() && now == mark_of(node, cancel)
        })
    }
}

/// The address of an item, and the marks of it and of the folders above it.
type AskedMarks = (String, Vec<Option<FolderMark>>);

/// What the operation this thread runs remembers: the marks last asked for.
struct Remembered {
    /// Nothing is remembered while no operation runs.
    is_running: bool,
    marks: Option<AskedMarks>,
}

impl Remembered {
    const fn nothing(is_running: bool) -> Self {
        Self {
            is_running,
            marks: None,
        }
    }
}

thread_local! {
    static LAST_ASKED: RefCell<Remembered> = const { RefCell::new(Remembered::nothing(false)) };
}

/// While it lives, an operation on this thread: it walks through an item up
/// to four times, and each question about the folders above it takes round
/// trips to the server, so it remembers the answers. They end with it, as the
/// folders may be others by the next one.
pub(crate) struct OperationMarks {
    /// What the operation this one is a part of remembers.
    outer: Remembered,
}

impl OperationMarks {
    pub(crate) fn begin() -> Self {
        Self {
            outer: LAST_ASKED.replace(Remembered::nothing(true)),
        }
    }
}

impl Drop for OperationMarks {
    fn drop(&mut self) {
        LAST_ASKED.with_borrow_mut(|last| std::mem::swap(last, &mut self.outer));
    }
}

/// `item` and the folders above it on its share, with their marks. One that
/// cannot be asked about has none.
fn item_and_above(item: Box<dyn Node>, cancel: &Cancellation) -> Vec<(Option<FolderMark>, Box<dyn Node>)> {
    let uri = item.uri();
    let mut nodes = Vec::new();
    let mut folder = Some(item);
    while let Some(node) = folder.filter(|node| !is_smb_server(&node.uri())) {
        folder = node.parent();
        nodes.push(node);
    }
    let known = LAST_ASKED.with_borrow(|last| {
        let last = last.marks.as_ref();
        last.filter(|(asked, marks)| *asked == uri && marks.len() == nodes.len())
            .cloned()
    });
    let marks = known.map_or_else(
        || nodes.iter().map(|node| mark_of(node.as_ref(), cancel)).collect(),
        |(_, marks)| marks,
    );
    // A folder that could not be asked about is asked about again.
    if marks.iter().all(Option::is_some) {
        LAST_ASKED.with_borrow_mut(|last| {
            if last.is_running {
                last.marks = Some((uri, marks.clone()));
            }
        });
    }
    marks.into_iter().zip(nodes).collect()
}

/// The mark of the folder `node` now.
fn mark_of(node: &dyn Node, cancel: &Cancellation) -> Option<FolderMark> {
    node.info(Some(cancel)).ok()?.folder_mark()
}

/// `node` again, to keep.
fn same_node(node: &dyn Node) -> Option<Box<dyn Node>> {
    Some(node.parent()?.child(&node.name()))
}
