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
//! touched ([`LinkConsent`]). That goes for FTP and WebDAV servers too, some
//! of which follow their links as SMB servers do.

use std::fmt;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::folders_above::FoldersAbove;
use super::guard::{nesting_error, MAX_DEPTH};
use super::node::{ListedChild, Node, NodeKind};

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
    if source.may_hide_links() {
        if hides_links(source, cancel)? {
            return consent.ask(&source.display_name(), blocked, cancel);
        }
        return Ok(());
    }
    let Some(address) = address_on_share(source) else {
        return Ok(());
    };
    // Inside the item both would go, so only the item itself matters.
    if let Some(twin) = links.and_then(|links| links.twin(&address, cancel)) {
        return Err(twin_refusal(&source.display_name(), &twin, blocked));
    }
    let mut search = LinkSearch {
        links,
        blocked,
        emptied,
        cancel,
        top: source.uri(),
        address,
        above: FoldersAbove::of(source),
        is_uncertain: false,
    };
    search.look_through(source, 0)?;
    if search.is_uncertain {
        // Asked about once, for the whole item.
        return consent.ask(&source.display_name(), blocked, cancel);
    }
    Ok(())
}

/// Looks for a link in the tree of one item.
struct LinkSearch<'a> {
    /// Whom to ask, until the server says nothing.
    links: Option<&'a dyn FolderLinks>,
    blocked: Blocked,
    emptied: Emptied,
    cancel: &'a Cancellation,
    /// The item, as its files are read, and its address on its share.
    top: String,
    address: String,
    above: FoldersAbove,
    /// Nobody can tell of a folder that holds something.
    is_uncertain: bool,
}

impl LinkSearch<'_> {
    /// Refuses the folder `folder`, at nesting `depth`, when it or one in it
    /// is a link.
    fn look_through(&mut self, folder: &dyn Node, depth: usize) -> Result<(), TransferError> {
        self.cancel.check()?;
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        let uri = folder.uri();
        let below = uri.strip_prefix(self.top.as_str());
        let address = below.map(|below| format!("{}{below}", self.address));
        let links = self.links.zip(address);
        let leads_elsewhere = links.and_then(|(links, address)| links.leads_elsewhere(&address, self.cancel));
        if leads_elsewhere == Some(true) {
            return Err(refusal(&folder.display_name(), self.blocked));
        }
        let children = folder.planning_children(self.cancel)?;
        if leads_elsewhere.is_none() {
            self.cancel.check()?;
            self.links = None;
            self.is_uncertain |= !children.is_empty();
        }
        if self.emptied == Emptied::TopFolder {
            return Ok(());
        }
        for child in children {
            let (kind, mark) = if let Some((kind, _)) = child.facts {
                (kind, child.mark)
            } else {
                let info = child.node.info(Some(self.cancel))?;
                (info.kind, info.folder_mark())
            };
            if kind != NodeKind::Directory {
                continue;
            }
            // The listings alone show a link that leads back up.
            let child = child.node.as_ref();
            if self.above.has(child, mark, self.cancel) {
                return Err(refusal(&child.display_name(), self.blocked));
            }
            self.above.enter(child, mark);
            self.look_through(child, depth + 1)?;
            self.above.leave();
        }
        Ok(())
    }
}

/// Whether the folder `source`, on a server that may hide its links
/// ([`Node::may_hide_links`]), could be or hold one: not an empty folder,
/// and not where the server shows a link as one, in the folder or beside it.
///
/// # Errors
///
/// Why the folder cannot be listed, or [`TransferError::Cancelled`].
fn hides_links(source: &dyn Node, cancel: &Cancellation) -> Result<bool, TransferError> {
    let shows_link = |children: &[ListedChild]| {
        let kind = |child: &ListedChild| match child.facts {
            Some((kind, _)) => Some(kind),
            None => child.node.info(Some(cancel)).ok().map(|info| info.kind),
        };
        children
            .iter()
            .any(|child| kind(child) == Some(NodeKind::Symlink))
    };
    let children = source.planning_children(cancel)?;
    if children.is_empty() || shows_link(&children) {
        return Ok(false);
    }
    let beside = source
        .parent()
        .and_then(|folder| folder.planning_children(cancel).ok());
    cancel.check()?;
    Ok(!beside.is_some_and(|beside| shows_link(&beside)))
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
