// SPDX-License-Identifier: AGPL-3.0-only
//! Choosing the name an item gets in the destination folder when that name
//! may be taken: Skip, Keep both, Replace or a name the user typed, and
//! moves into the folder an item is already in. Ports the conflict branch
//! of `_run_items` in `v2.0.0:desktop/operations.py`.

use std::ffi::OsStr;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::names::child_node;
use super::node::{Node, NodeKind};
use super::share_listing::FreeNames;
use super::types::{ConflictPolicy, TransferMode};
use crate::location::{new_copy_name, ItemKind};

/// XFER-008: "Keep both" tries `- Copy`, then `- Copy (2)` up to
/// `- Copy (9999)`, then gives up.
const MAX_COPY_NUMBER: u32 = 10_000;

/// Where the items of one copy or move go.
pub(crate) struct Placement<'a> {
    /// Copy or move; a move into the item's own folder is skipped.
    pub(crate) mode: TransferMode,
    /// What happens when the item's name is taken.
    pub(crate) policy: ConflictPolicy,
    /// The folder the items go into.
    pub(crate) destination_folder: &'a dyn Node,
    /// The folder the user chose: `destination_folder` itself, or its
    /// `file:` form when the item is written as administrator through
    /// `admin://` (OPS-047), so a move into the item's own folder and an
    /// item replacing itself are still recognised.
    pub(crate) requested_folder: &'a dyn Node,
    /// The name the item gets instead of its own, when the user answered
    /// a conflict with Rename, or when its own was made storable before;
    /// `None` keeps each item's name.
    pub(crate) name: Option<&'a OsStr>,
    /// Whether that name must be free, as one the user or a number made
    /// is; a taken one fails the item, whatever the policy.
    pub(crate) needs_free_name: bool,
    /// The names one listing of the folder, a share's, found free.
    pub(crate) free_names: Option<&'a FreeNames>,
}

/// Where one item goes, once its conflict policy was applied.
pub(crate) enum Place {
    /// It goes in as this item.
    At(Box<dyn Node>),
    /// It is a move into the folder it is already in: nothing to do.
    Itself,
    /// Its name is taken and the policy is Skip: it stays where it is.
    NameTaken,
}

impl Placement<'_> {
    /// True when `name` needs no question of its own because the run's
    /// listing of the folder found it free. Only with Skip, which makes
    /// the same of a name taken since once it is refused: the item is
    /// skipped.
    pub(crate) fn takes_as_free(&self, name: &OsStr) -> bool {
        self.policy == ConflictPolicy::Skip
            && self.name.is_none()
            && self.free_names.is_some_and(|names| names.claim(name))
    }

    /// The destination `source` (of `kind`) gets in the destination folder
    /// when it arrives as `name`, or why it is
    /// skipped: a move into the folder it is already in, or a taken name
    /// with Skip.
    ///
    /// `free` skips the question whether the name is taken
    /// ([`Self::takes_as_free`]).
    ///
    /// The existence checks and the Keep-both search stop when the user
    /// cancels through `cancel`, the run's [`Batch`](super::batch::Batch)
    /// token.
    ///
    /// # Errors
    ///
    /// An invalid name, a failed Keep-both search, or
    /// [`TransferError::Cancelled`].
    pub(crate) fn destination_for(
        &self,
        source: &dyn Node,
        name: &OsStr,
        kind: NodeKind,
        free: bool,
        cancel: &Cancellation,
    ) -> Result<Place, TransferError> {
        let destination = child_node(self.destination_folder, name)?;
        // XFER-012: moving an item into its own folder would change nothing,
        // and with Keep both it would even rename the user's item, so it is
        // skipped.
        let itself = self.is_itself(source, destination.as_ref(), name)?;
        if self.mode == TransferMode::Move && itself {
            return Ok(Place::Itself);
        }
        if free || !destination.exists(Some(cancel)) {
            return Ok(Place::At(destination));
        }
        // The user chose this name because the item's own was taken; it
        // was free then, so a clash now is reported, never resolved.
        if self.needs_free_name {
            return Err(TransferError::failed(crate::i18n::gettext(
                "The new name is taken too. Choose another name.",
            )));
        }
        // OPS-028: Dolphin refuses to overwrite an item with itself.
        if self.policy == ConflictPolicy::Replace && itself {
            return Err(TransferError::failed(crate::i18n::gettext(
                "An item cannot replace itself.",
            )));
        }
        match self.policy {
            // XFER-006: Skip never touches the existing item.
            ConflictPolicy::Skip => Ok(Place::NameTaken),
            ConflictPolicy::KeepBoth => self.free_copy_name(name, kind, cancel).map(Place::At),
            ConflictPolicy::Replace => Ok(Place::At(destination)),
        }
    }

    /// Whether `destination`, called `name`, is `source` itself, in the
    /// destination folder or in the folder the user chose.
    fn is_itself(
        &self,
        source: &dyn Node,
        destination: &dyn Node,
        name: &OsStr,
    ) -> Result<bool, TransferError> {
        if destination.uri() == source.uri() {
            return Ok(true);
        }
        if self.requested_folder.uri() == self.destination_folder.uri() {
            return Ok(false);
        }
        Ok(child_node(self.requested_folder, name)?.uri() == source.uri())
    }

    /// XFER-008: the first free Windows-style duplicate name, starting at
    /// `name - Copy`.
    fn free_copy_name(
        &self,
        source_name: &OsStr,
        kind: NodeKind,
        cancel: &Cancellation,
    ) -> Result<Box<dyn Node>, TransferError> {
        // Duplicate names are text. A name that is not UTF-8 is refused
        // rather than given a lossily converted "- Copy" name.
        let Some(source_name) = source_name.to_str() else {
            return Err(TransferError::failed(crate::i18n::gettext(
                "This item's name is not valid UTF-8, so no duplicate name can be made. \
                 Rename it before choosing Keep both.",
            )));
        };
        let item_kind = if kind == NodeKind::Directory {
            ItemKind::Folder
        } else {
            ItemKind::File
        };
        for number in 1..MAX_COPY_NUMBER {
            cancel.check()?;
            let name = new_copy_name(source_name, number, item_kind)?;
            let candidate = child_node(self.destination_folder, &name)?;
            if !candidate.exists(Some(cancel)) {
                return Ok(candidate);
            }
        }
        Err(TransferError::failed(crate::i18n::gettext(
            "Too many duplicate names. Rename the item before copying.",
        )))
    }
}
