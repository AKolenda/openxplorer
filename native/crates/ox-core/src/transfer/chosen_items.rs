// SPDX-License-Identifier: AGPL-3.0-only
//! The very items the user chose to delete.
//!
//! A deletion names its items by where they are. Between the choice and the
//! deletion a question may stand open for long, and many items go one after
//! the other. Meanwhile another program can put another item there: it saves
//! a new version by renaming it over the old one, replaces a folder, or makes
//! a link above lead elsewhere. That item was never asked about, so only the
//! ones noted here are deleted (XFER-015).

use std::collections::HashMap;

use super::error::TransferError;
use super::item_mark::ItemMark;
use super::node::Node;

/// What tells each chosen local item apart from another one there later, by
/// its address. An item on a server is not here, as each would have to be
/// asked about, and neither is one that could not be read.
#[derive(Debug, Clone, Default)]
pub struct ChosenItems(HashMap<String, ItemMark>);

impl ChosenItems {
    /// Notes `items`, each with the address it is deleted by, as they are now.
    pub(crate) fn noting(items: impl Iterator<Item = (String, Box<dyn Node>)>) -> Self {
        let mark = |(uri, node): (String, Box<dyn Node>)| Some((uri, ItemMark::of_local(node.as_ref())?));
        Self(items.filter_map(mark).collect())
    }

    /// Whether another item than the one chosen at `uri` is at `node` now.
    pub(super) fn is_another(&self, uri: &str, node: &dyn Node) -> bool {
        self.0.get(uri).is_some_and(|mark| !mark.is_at(node))
    }
}

/// The refusal to delete an item that is not the one the user chose.
pub(crate) fn not_the_chosen_item(name: &str) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "“{name}” was not deleted, because another item has taken its place since you chose it.",
        &[("name", name)],
    ))
}
