// SPDX-License-Identifier: AGPL-3.0-only
//! A move that ends with removing what it copied never leaves the drive the
//! item is on, as a permanent deletion never does (XFER-015).
//!
//! A share, a drive or a bind mount inside a folder looks like one more
//! subfolder of it. Copying such a folder takes what is on the share along,
//! and that is right. Removing the originals afterwards would empty the
//! share for everybody who uses it, and the user only meant their own
//! folder. So such a move is refused before anything is copied, by the
//! mount table alone: a share that does not answer is not asked. A move
//! the system makes by renaming takes the folder with its mounts along and
//! removes nothing, so it is not refused.

use std::path::Path;

use super::error::TransferError;
use super::folder_links::Blocked;
use super::node::{Node, NodeKind};
use crate::mounted_shares::MountPoints;

/// The refusal to delete or move `item` because of what is mounted at
/// `mount_point`: the item itself or a place inside it.
pub(crate) fn mount_refusal(item: &Path, mount_point: &Path, blocked: Blocked) -> TransferError {
    let message = match (blocked, item == mount_point) {
        (Blocked::Deletion, true) => crate::i18n::message_id(
            "{path} is where a drive or share is mounted, so it was not deleted. Unmount it first.",
        ),
        (Blocked::Deletion, false) => crate::i18n::message_id(
            "A drive or share is mounted at {path}, inside the item being deleted. Nothing was \
             deleted. Unmount it first.",
        ),
        (Blocked::Move, true) => crate::i18n::message_id(
            "{path} is where a drive or share is mounted, so it was not moved. Unmount it first.",
        ),
        (Blocked::Move, false) => crate::i18n::message_id(
            "A drive or share is mounted at {path}, inside the item being moved. Nothing was moved. \
             Unmount it first.",
        ),
    };
    TransferError::failed(crate::i18n::format_message(
        message,
        &[("path", &mount_point.display().to_string())],
    ))
}

/// Refuses, before `source` is even looked at, what is refused anyway once
/// it is: an item something is mounted at, whatever is to be done with it,
/// and, for a permanent delete, one something is mounted in. `mounts` is the
/// table as the run began; every step that removes anything reads it again.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the mount point.
pub(crate) fn refuse_mounted(
    mounts: &MountPoints,
    source: &dyn Node,
    blocked: Blocked,
    also_inside: bool,
) -> Result<(), TransferError> {
    let Some(path) = source.walks_by_path() else {
        return Ok(());
    };
    match mounts.within(&path).first() {
        Some(place) if also_inside || place.path == path => Err(mount_refusal(&path, &place.path, blocked)),
        _ => Ok(()),
    }
}

/// Refuses, before `source` is walked, to move it into `folder` when
/// something is mounted in it and the move can only be made by copying, as
/// to another drive or to a server, or when it is a mount point itself.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the mount point.
pub(crate) fn refuse_unmovable_mounts(
    mounts: &MountPoints,
    source: &dyn Node,
    folder: &dyn Node,
) -> Result<(), TransferError> {
    refuse_mounted(mounts, source, Blocked::Move, false)?;
    refuse_mounted(mounts, source, Blocked::Move, true).or_else(|refusal| {
        let is_renamed = folder.walks_by_path().is_some()
            && source
                .parent()
                // Where the system cannot tell, the move finds out.
                .is_none_or(|from| from.is_on_drive_of(folder).unwrap_or(true));
        if is_renamed {
            Ok(())
        } else {
            Err(refusal)
        }
    })
}

/// Refuses to move `source`, of `kind`, by copying, or by emptying it into another
/// folder, when a drive or share is mounted at it or inside it. Nothing was
/// moved yet.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the mount point.
pub(crate) fn refuse_mounts_in_move(source: &dyn Node, kind: NodeKind) -> Result<(), TransferError> {
    // Thousands of files do not each read the whole table: a file holds no
    // mount, and is one itself only when its folder is on another.
    let path = source.path().unwrap_or_default();
    let mount_point = if kind == NodeKind::Directory {
        let Some(mount_point) = source.mounted_inside() else {
            return Ok(());
        };
        mount_point
    } else {
        match source.parent() {
            Some(folder) if !source.is_on_drive_of(folder.as_ref())? => path.clone(),
            _ => return Ok(()),
        }
    };
    Err(mount_refusal(&path, &mount_point, Blocked::Move))
}

/// Refuses to remove the original `item`, of `kind`, below the folder `top`
/// is in, when it is on another drive than that folder: something was
/// mounted there since the move began.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the item, and the error of looking at
/// the drive either is on.
pub(crate) fn require_drive_of(top: &dyn Node, item: &dyn Node, kind: NodeKind) -> Result<(), TransferError> {
    let Some(start) = top.parent() else {
        return Ok(());
    };
    // What is no folder is where its folder is. The system itself refuses to
    // remove a file something is mounted on.
    let folder = if kind == NodeKind::Directory {
        None
    } else {
        item.parent()
    };
    let folder = folder.as_deref().unwrap_or(item);
    if folder.is_on_drive_of(start.as_ref())? {
        return Ok(());
    }
    Err(mounted_meanwhile(&shown(folder)))
}

/// Refuses to remove the originals of `top`, of `kind`, at all when
/// something is mounted at it or inside it by now. The system itself keeps a
/// file something is mounted on.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the mount point.
pub(crate) fn refuse_mounted_meanwhile(top: &dyn Node, kind: NodeKind) -> Result<(), TransferError> {
    if kind != NodeKind::Directory {
        return Ok(());
    }
    top.mounted_inside().map_or(Ok(()), |mount_point| {
        Err(mounted_meanwhile(&mount_point.display().to_string()))
    })
}

/// Where `item` is, for a message.
fn shown(item: &dyn Node) -> String {
    item.path()
        .map_or_else(|| item.uri(), |path| path.display().to_string())
}

fn mounted_meanwhile(path: &str) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "A drive or share was mounted at {path} during the move. Nothing on it was removed.",
        &[("path", path)],
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::path::Path;
    use std::sync::Mutex;

    use super::super::source_removal::{remove_copied_source, CopiedItem, FreshListing};
    use super::super::Cancellation;
    use super::*;
    use crate::gio_node::GioNode;
    use crate::location::file_uri;
    use crate::test_support::{in_private_mount_namespace, temporary_folder, BindMount};

    fn copied(path: &Path) -> CopiedItem {
        let node = GioNode::new(&file_uri(path));
        let info = node.info(Some(&Cancellation::new())).unwrap();
        CopiedItem {
            node: Box::new(node),
            info,
        }
    }

    /// Once the mount table shows a share in the folder, none of the
    /// originals goes, not even those of the folder's own drive.
    ///
    /// parity: XFER-013, XFER-015
    #[test]
    fn no_original_is_removed_once_something_is_mounted_in_the_folder() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::no_original_is_removed_once_something_is_mounted_in_the_folder"
        )) {
            return;
        }
        let root = temporary_folder();
        let (share, folder) = (root.path().join("share"), root.path().join("Projects"));
        fs::create_dir(&share).unwrap();
        fs::create_dir_all(folder.join("Share")).unwrap();
        fs::write(folder.join("Plan.txt"), "plan").unwrap();
        let top = copied(&folder);
        let items = [copied(&folder.join("Plan.txt"))];
        let _mounted = BindMount::new(&share, &folder.join("Share"));

        let removed = remove_copied_source(
            top.node.as_ref(),
            &top.info,
            &items,
            &HashSet::new(),
            None,
            &mut FreshListing::default(),
        );

        let message = removed.map(|_| ()).expect_err("it is refused").to_string();
        let expected = format!("was mounted at {}", folder.join("Share").display());
        assert!(message.contains(&expected), "{message}");
        assert!(folder.join("Plan.txt").exists());
    }

    /// A share mounted in the folder after the mount table was looked at,
    /// while its originals are being removed, is kept: each original is
    /// compared with the drive the folder is on right before it goes.
    ///
    /// parity: XFER-013, XFER-015
    #[test]
    fn the_removal_of_the_originals_stops_where_another_drive_begins() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::the_removal_of_the_originals_stops_where_another_drive_begins"
        )) {
            return;
        }
        let root = temporary_folder();
        let (share, folder) = (root.path().join("share"), root.path().join("Projects"));
        fs::create_dir_all(share.join("Client")).unwrap();
        fs::create_dir_all(folder.join("Share")).unwrap();
        fs::write(share.join("Budget.txt"), "budget").unwrap();
        let top = copied(&folder);
        for inside in ["Budget.txt", "Client"] {
            // As the copy found it: the share was there, and then was not.
            let mounted = BindMount::new(&share, &folder.join("Share"));
            let items = [copied(&folder.join("Share").join(inside))];
            drop(mounted);
            let again = Mutex::new(None);
            let (from, to) = (share.clone(), folder.join("Share"));
            let guard = move |_: &str| {
                let mut again = again.lock().unwrap();
                again.get_or_insert_with(|| BindMount::new(&from, &to));
                Ok(())
            };

            let removed = remove_copied_source(
                top.node.as_ref(),
                &top.info,
                &items,
                &HashSet::new(),
                Some(&guard),
                &mut FreshListing::default(),
            );

            let message = removed.map(|_| ()).expect_err("it stops").to_string();
            assert!(message.contains("Nothing on it was removed."), "{message}");
            assert!(share.join(inside).exists(), "{inside} is still on the share");
        }
    }
}
