// SPDX-License-Identifier: AGPL-3.0-only
//! Explicit Trash and permanent deletion, kept as separate operations.
//!
//! Ports `GioNode.trash` and `GioNode.delete_tree` in
//! `v2.0.0:desktop/gio_backend.py`.

use gio::prelude::*;

use super::host_trash::HostTrash;
use super::{local_delete, remote_delete, GioNode};
use crate::admin_delete;
use crate::integration::Sandbox;
use crate::transfer::{Cancellation, ItemIdentity, NodeKind, TransferError, WriteGuard};

impl GioNode {
    /// Moves the item to the Trash. XFER-014: never falls back to a
    /// permanent delete.
    ///
    /// # Errors
    ///
    /// [`TransferError::Cancelled`] when `cancel` was cancelled, a refusal
    /// for a filesystem root or share, [`TransferError::NotSupported`] with
    /// the Python app's explanation where there is no Trash, and the
    /// backend's error otherwise.
    ///
    /// Inside Flatpak GIO trashes local items through the Trash portal,
    /// which some releases refuse for ordinary files; a local item the
    /// portal refused is moved to the host's Trash directly
    /// ([`HostTrash`]).
    pub(super) fn trash_item(&self, cancel: &Cancellation) -> Result<(), TransferError> {
        cancel.check()?;
        self.require_item()?;
        let Err(error) = self.file.trash(Some(cancel.cancellable())) else {
            return Ok(());
        };
        cancel.check()?;
        match self.local_path() {
            Some(path) if Sandbox::detect().is_flatpak() => {
                HostTrash::of_user().trash(&path, cancel, no_trash_here)
            }
            _ => Err(trash_error(error)),
        }
    }

    /// XFER-015: permanently deletes the item and everything inside it.
    /// Local items are deleted relative to pinned folder descriptors, and
    /// so is a whole folder under `admin://`, through the privileged
    /// helper of [`crate::admin_delete`]. Every other location, a single
    /// `admin://` file or link included, is deleted by path, as the Python
    /// app does. `kind` is what the caller found the item to be, as for
    /// [`Node::delete_tree_of_kind`](crate::transfer::Node::delete_tree_of_kind):
    /// anything but a folder is deleted without looking inside it.
    /// `selected` is the item's identity when the user's deletion started,
    /// if known; a whole `admin://` folder that is no longer that object
    /// is refused rather than deleted as root.
    ///
    /// # Errors
    ///
    /// A refusal for a filesystem root or share, a refusal from `guard`,
    /// [`TransferError::Cancelled`], and the first error that stopped the
    /// deletion; what was deleted before it stays deleted.
    pub(super) fn delete_item_tree(
        &self,
        kind: Option<NodeKind>,
        selected: Option<ItemIdentity>,
        cancel: &Cancellation,
        guard: Option<&WriteGuard>,
    ) -> Result<(), TransferError> {
        self.require_item()?;
        if let Some(path) = self.local_path() {
            return local_delete::delete_tree(&path, kind, cancel, guard);
        }
        match admin_delete::admin_item(&self.file, kind, cancel)? {
            Some(admin_delete::AdminItem::Folder(now)) => {
                let expected = admin_delete::bound_identity(selected, now)?;
                admin_delete::delete_tree(&self.file, expected, cancel, guard)
            }
            // Never a folder: deleted as the one item it is now.
            Some(admin_delete::AdminItem::Single(kind)) => {
                remote_delete::delete_tree(&self.file, Some(kind), cancel, guard)
            }
            None => remote_delete::delete_tree(&self.file, kind, cancel, guard),
        }
    }

    /// How many items a permanent delete of this folder removes below it,
    /// for the progress window (OPS-021): one listing per folder, links
    /// and other items never entered. `None` under `admin://`, whose
    /// helper deletes a folder whole without reporting its items, and when
    /// a listing fails or the user cancels, which the deletion then meets
    /// itself.
    pub(super) fn count_items_below(&self, cancel: &Cancellation) -> Option<u64> {
        if self.file.has_uri_scheme("admin") {
            return None;
        }
        remote_delete::count_below(&self.file, cancel, 0).ok()
    }
}

/// Maps a failed move to the Trash. A location without a Trash gets the
/// Python app's explanation, which says the item was kept.
fn trash_error(error: glib::Error) -> TransferError {
    if !error.matches(gio::IOErrorEnum::NotSupported) {
        return error.into();
    }
    no_trash_here()
}

/// The Python app's explanation for a location without a Trash, which
/// says the item was kept.
fn no_trash_here() -> TransferError {
    TransferError::NotSupported(crate::i18n::gettext(
        "Trash is not supported at this location. The original item was not \
         permanently deleted. Delete it permanently instead, or use the server’s \
         recycle-bin policy.",
    ))
}
