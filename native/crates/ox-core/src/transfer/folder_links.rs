// SPDX-License-Identifier: AGPL-3.0-only
//! Folders on an SMB share that are links on the server (XFER-015).
//!
//! An SMB server follows its own symbolic links, so a link to a folder
//! looks like a folder of its own to every client: `GVfs` reports no
//! difference. Emptying it empties the folder it leads to, somewhere else
//! on the server. So before a folder on a share is permanently deleted, or
//! its original is removed after a move by copying, every folder in it is
//! asked about ([`FolderLinks`]), and one link keeps the whole item as it
//! is: the server has no way to remove such a link while its folder holds
//! anything. Where nobody can tell, the user is asked before anything is
//! touched ([`LinkConsent`]).

use std::fmt;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::guard::{nesting_error, MAX_DEPTH};
use super::node::{Node, NodeKind};

/// Tells links the server follows from real folders.
pub trait FolderLinks: fmt::Debug + Send + Sync {
    /// Whether the folder at `uri`, on an SMB share, is a link that leads
    /// somewhere else; `None` when the server cannot be asked or does not
    /// say.
    fn leads_elsewhere(&self, uri: &str, cancel: &Cancellation) -> Option<bool>;

    /// The name of another folder beside the one at `uri` that is the same
    /// folder on the server: one of the two is a link to the other, and
    /// nothing says which.
    fn twin(&self, uri: &str, cancel: &Cancellation) -> Option<String>;
}

/// What a link in an item keeps from happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blocked {
    /// The item's permanent deletion.
    Deletion,
    /// Its move to another drive, share or server.
    Move,
}

/// A folder the user wants deleted or moved that may be, or hold, a link,
/// as the question shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncertainLinks {
    /// The folder.
    pub name: String,
    /// It is moved, not deleted.
    pub moves: bool,
}

/// Asks the user whether to go on although nobody can tell links from
/// folders; runs on the engine's worker thread. `true` agrees for the rest
/// of the operation.
pub type UncertainLinksQuestion = dyn FnMut(&UncertainLinks) -> bool + Send;

/// The question and the answer given in this operation.
#[derive(Default)]
pub(crate) struct LinkConsent {
    question: Option<Box<UncertainLinksQuestion>>,
    agreed: bool,
}

impl LinkConsent {
    /// Asks `question` the first time nobody can tell.
    pub(crate) fn with_question(question: Box<UncertainLinksQuestion>) -> Self {
        Self {
            question: Some(question),
            agreed: false,
        }
    }

    /// Goes on with the folder `name` only when the user agrees.
    ///
    /// # Errors
    ///
    /// [`TransferError::Cancelled`] when they do not, and
    /// [`TransferError::Failed`] when nobody can be asked.
    fn ask(&mut self, name: &str, blocked: Blocked, cancel: &Cancellation) -> Result<(), TransferError> {
        if self.agreed {
            return Ok(());
        }
        let Some(question) = &mut self.question else {
            return Err(uncertain(name));
        };
        self.agreed = question(&UncertainLinks {
            name: name.to_owned(),
            moves: blocked == Blocked::Move,
        });
        if self.agreed {
            Ok(())
        } else {
            // The user's No ends the operation, as Cancel does.
            cancel.cancel();
            Err(TransferError::Cancelled)
        }
    }
}

/// How much of a folder is about to be emptied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emptied {
    /// The folder and every folder in it.
    Tree,
    /// The folder itself, as a merge into another empties it: what is in it
    /// moves as it is, links as links.
    TopFolder,
}

/// Refuses `source`, of `kind`, when it or a folder in it is a link on the
/// server. Nothing below a link is looked at. Where the server does not say
/// what a folder is, `consent` is asked, unless the folder is empty: then
/// nothing can be lost with it.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the link, a folder that cannot be
/// listed, the nesting limit or [`TransferError::Cancelled`].
pub(crate) fn refuse_linked_folders(
    links: Option<&dyn FolderLinks>,
    consent: &mut LinkConsent,
    source: &dyn Node,
    kind: NodeKind,
    (blocked, emptied): (Blocked, Emptied),
    cancel: &Cancellation,
) -> Result<(), TransferError> {
    if kind != NodeKind::Directory {
        return Ok(());
    }
    let Some(address) = address_on_share(source) else {
        return Ok(());
    };
    // Inside the item both would go, so only the item itself matters.
    if let Some(twin) = links.and_then(|links| links.twin(&address, cancel)) {
        return Err(twin_refusal(&source.display_name(), &twin, blocked));
    }
    let top = source.uri();
    let mut pending = vec![(None, 0)];
    while let Some((folder, depth)) = pending.pop() {
        cancel.check()?;
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        let folder: &dyn Node = folder.as_deref().unwrap_or(source);
        let uri = folder.uri();
        let address = uri
            .strip_prefix(top.as_str())
            .map(|below| format!("{address}{below}"));
        let leads_elsewhere = links
            .zip(address)
            .and_then(|(links, address)| links.leads_elsewhere(&address, cancel));
        if leads_elsewhere == Some(true) {
            return Err(refusal(&folder.display_name(), blocked));
        }
        let children = folder.planning_children(cancel)?;
        if leads_elsewhere.is_none() {
            cancel.check()?;
            if !children.is_empty() {
                // Asked about once, for the whole item.
                return consent.ask(&source.display_name(), blocked, cancel);
            }
        }
        if emptied == Emptied::TopFolder {
            return Ok(());
        }
        for child in children {
            let kind = match child.facts {
                Some((kind, _)) => kind,
                None => child.node.info(Some(cancel))?.kind,
            };
            if kind == NodeKind::Directory {
                pending.push((Some(child.node), depth + 1));
            }
        }
    }
    Ok(())
}

/// The `smb://` address of `source`, on a share: also of a folder on this
/// computer that a share is mounted on, whose server follows its links all
/// the same.
fn address_on_share(source: &dyn Node) -> Option<String> {
    if source.is_on_share() {
        return Some(source.uri());
    }
    crate::network::mounted_share_address(&source.path()?)
}

/// Why nothing was done to the folder `name`, when the user cannot be asked.
fn uncertain(name: &str) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "“{name}” was left as it is: OpenXplorer can’t tell whether it, or a folder in it, is a link to \
         another folder on the server.",
        &[("name", name)],
    ))
}

/// Why nothing was done to the folder `name`, which is the folder `other`
/// beside it too.
fn twin_refusal(name: &str, other: &str, blocked: Blocked) -> TransferError {
    let message = match blocked {
        Blocked::Deletion => crate::i18n::message_id(
            "“{name}” and “{other}” are the same folder on the server: one of them is a link. Deleting \
             one would delete the files in both, so nothing was deleted. Remove the link on the server \
             itself.",
        ),
        Blocked::Move => crate::i18n::message_id(
            "“{name}” and “{other}” are the same folder on the server: one of them is a link. Moving one \
             would take the files out of both, so nothing was moved. You can copy it instead.",
        ),
    };
    TransferError::failed(crate::i18n::format_message(
        message,
        &[("name", name), ("other", other)],
    ))
}

/// Why nothing was done to the item that holds, or is, the link `name`.
fn refusal(name: &str, blocked: Blocked) -> TransferError {
    let message = match blocked {
        Blocked::Deletion => crate::i18n::message_id(
            "“{name}” is a link to another folder on the server. Deleting it here would delete the \
             files in that folder, so nothing was deleted. Remove the link on the server itself.",
        ),
        Blocked::Move => crate::i18n::message_id(
            "“{name}” is a link to another folder on the server. Moving it would take the files out \
             of that folder, so nothing was moved. You can copy it instead.",
        ),
    };
    TransferError::failed(crate::i18n::format_message(message, &[("name", name)]))
}
