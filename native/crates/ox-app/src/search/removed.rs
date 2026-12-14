// SPDX-License-Identifier: AGPL-3.0-only
//! The items a window deleted, or moved to the Recycle Bin, while it
//! showed a search: as in Windows 11, their rows leave the results at
//! once (#572). The search cache reads their folders again only after a
//! pause, so until then its answers may still hold them; such a hit is
//! shown only if the item is there again, as after Undo.

use gtk::gio;
use gtk::prelude::*;
use ox_core::location::normalise_item;
use ox_core::search::SearchResults;

use crate::folder_view::item::FileItem;

/// The canonical URIs of the items a search's window removed.
#[derive(Debug, Default, Clone)]
pub(crate) struct RemovedItems(Vec<String>);

impl RemovedItems {
    /// Remembers that the items at `uris` were removed.
    pub(crate) fn add(&mut self, uris: &[String]) {
        let canonical = uris
            .iter()
            .map(|uri| normalise_item(uri).unwrap_or_else(|_| uri.clone()));
        self.0.extend(canonical);
    }

    /// Whether nothing was removed.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Forgets every removed item.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Whether the item at canonical `uri` is a removed item or inside a
    /// removed folder.
    fn holds(&self, uri: &str) -> bool {
        self.0.iter().any(|removed| {
            let folder = removed.trim_end_matches('/');
            uri == removed || uri.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// Takes the removed items' rows out of `rows`.
    pub(crate) fn drop_rows(&self, rows: &gio::ListStore) {
        for position in (0..rows.n_items()).rev() {
            let item = rows.item(position).and_downcast::<FileItem>();
            if item.is_some_and(|item| self.holds(item.canonical_uri())) {
                rows.remove(position);
            }
        }
    }

    /// `found` without its hits for removed items that are still gone.
    /// Only those hits are looked for, off the main thread.
    pub(crate) async fn drop_gone_hits(&self, mut found: SearchResults) -> SearchResults {
        let suspects: Vec<String> = found
            .hits
            .iter()
            .filter(|hit| self.holds(&hit.uri))
            .map(|hit| hit.uri.clone())
            .collect();
        if suspects.is_empty() {
            return found;
        }
        let check = gio::spawn_blocking(move || {
            suspects
                .into_iter()
                .filter(|uri| !gio::File::for_uri(uri).query_exists(gio::Cancellable::NONE))
                .collect::<std::collections::HashSet<String>>()
        });
        if let Ok(gone) = check.await {
            found.hits.retain(|hit| !gone.contains(&hit.uri));
        }
        found
    }
}
