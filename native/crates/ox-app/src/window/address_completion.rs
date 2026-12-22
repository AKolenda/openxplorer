// SPDX-License-Identifier: AGPL-3.0-only
//! What the list under the editable address shows: completions of the
//! typed address (NAV-030) and the typed history (NAV-043), which app.js
//! lacked (its address input had `autocomplete=off`).
//!
//! The text up to the last `/` or `\` is resolved as the address bar
//! resolves any address (`~`, relative paths, `smb://`), that folder is
//! listed, and the names starting with the rest, ignoring case, are
//! offered; folders end in the separator so typing can go on. Hidden
//! names are offered once the typed name starts with a dot.
//!
//! A folder is listed once while editing: typing on in it filters the
//! names kept, and a listing still running is dropped when the typed
//! folder changes or editing ends, so typing in a big or remote folder
//! does not start a listing per key. The command palette completes typed
//! paths the same way, with a listing of its own
//! ([`CompletionListing::names_or_list`], [`super::command_palette`]).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::subclass::prelude::*;
use ox_core::entry::enumerate_folder;
use ox_core::location::typed_address;

use crate::folder_view::sorting::SortKey;

use super::BrowserWindow;

/// The most completions offered.
const COMPLETION_LENGTH: usize = 12;

/// A folder's names, with whether each is a folder.
pub(super) type Names = Rc<Vec<(String, bool)>>;

/// The folder listed for completions while the address is edited.
#[derive(Debug, Default)]
pub(super) struct CompletionListing {
    /// The last folder listed and its names.
    listed: RefCell<Option<(String, Names)>>,
    /// The folder being listed, and the listing.
    running: RefCell<Option<(String, glib::JoinHandle<()>)>>,
}

impl CompletionListing {
    /// The names kept for `folder`, if it was the last listed.
    fn names_of(&self, folder: &str) -> Option<Names> {
        let listed = self.listed.borrow();
        let (kept, names) = listed.as_ref()?;
        (kept == folder).then(|| Rc::clone(names))
    }

    /// Whether `folder` is being listed now.
    fn is_listing(&self, folder: &str) -> bool {
        self.running
            .borrow()
            .as_ref()
            .is_some_and(|(running, _)| running == folder)
    }

    /// Drops the listing running, if any.
    fn stop(&self) {
        if let Some((_, listing)) = self.running.take() {
            listing.abort();
        }
    }

    /// Drops the listing running and the names kept.
    pub(super) fn forget(&self) {
        self.stop();
        self.listed.replace(None);
    }

    /// The names of `folder` when they are kept, else `None`: then
    /// `folder` is listed through GIO's worker threads, unless it is being
    /// listed already, and once it is, its names are kept and `listed`
    /// runs on `window`. `state` finds this listing on the window again.
    pub(super) fn names_or_list(
        window: &BrowserWindow,
        folder: &str,
        state: fn(&BrowserWindow) -> &CompletionListing,
        listed: fn(&BrowserWindow),
    ) -> Option<Names> {
        let listing = state(window);
        if let Some(names) = listing.names_of(folder) {
            return Some(names);
        }
        if listing.is_listing(folder) {
            return None;
        }
        listing.stop();
        let folder = folder.to_owned();
        let running = glib::spawn_future_local(glib::clone!(
            #[weak]
            window,
            #[strong]
            folder,
            async move {
                let mut entries = Vec::new();
                let result = enumerate_folder(&folder, |batch| {
                    entries.extend(batch.into_iter().map(|entry| (entry.name, entry.is_dir)));
                })
                .await;
                if result.is_err() {
                    entries.clear();
                }
                let listing = state(&window);
                listing.running.replace(None);
                listing.listed.replace(Some((folder, Rc::new(entries))));
                listed(&window);
            }
        ));
        listing.running.replace(Some((folder, running)));
        None
    }
}

/// The folder part of `typed`, up to and including its last separator,
/// and the start of a name after it.
pub(super) fn split_typed(typed: &str) -> Option<(&str, &str)> {
    let at = typed.rfind(['/', '\\'])?;
    Some((&typed[..=at], &typed[at + 1..]))
}

/// The completions of `prefix` in the folder typed as `base`, from its
/// `entries` (name, is a folder), in natural order.
pub(super) fn completions(base: &str, prefix: &str, entries: &[(String, bool)]) -> Vec<String> {
    let separator = if base.ends_with('\\') { '\\' } else { '/' };
    let wanted = prefix.to_lowercase();
    let shows_hidden = prefix.starts_with('.');
    let mut matches: Vec<(SortKey, String)> = entries
        .iter()
        .filter(|(name, _)| shows_hidden || !name.starts_with('.'))
        .filter(|(name, _)| name.to_lowercase().starts_with(&wanted) && name != prefix)
        .map(|(name, is_dir)| {
            let end = if *is_dir {
                separator.to_string()
            } else {
                String::new()
            };
            (SortKey::new(name), format!("{base}{name}{end}"))
        })
        .collect();
    matches.sort_by(|(a, _), (b, _)| a.natural_cmp(b));
    matches
        .into_iter()
        .take(COMPLETION_LENGTH)
        .map(|(_, text)| text)
        .collect()
}

/// The typed addresses that start with `typed`, ignoring case, most
/// recent first, as Windows' address bar offers them while typing
/// (NAV-043); not the text itself.
fn typed_history_matches(typed: &str, history: &[String]) -> Vec<String> {
    let wanted = typed.trim().to_lowercase();
    if wanted.is_empty() {
        return Vec::new();
    }
    history
        .iter()
        .filter(|address| address.to_lowercase().starts_with(&wanted) && address.trim() != typed.trim())
        .cloned()
        .collect()
}

/// `history` first, then the `names` not already in it (a folder's name
/// ends in its separator, a typed address may not), at most
/// [`COMPLETION_LENGTH`] rows.
fn with_history(history: Vec<String>, names: Vec<String>) -> Vec<String> {
    let same = |a: &str, b: &str| a.trim_end_matches(['/', '\\']) == b.trim_end_matches(['/', '\\']);
    let mut rows = history;
    for name in names {
        if !rows.iter().any(|kept| same(kept, &name)) {
            rows.push(name);
        }
    }
    rows.truncate(COMPLETION_LENGTH);
    rows
}

/// The address bar's listing of `window`.
fn address_listing(window: &BrowserWindow) -> &CompletionListing {
    &window.imp().completion_listing
}

impl BrowserWindow {
    /// Offers completions of `typed`, the text being typed in the address.
    pub(super) fn complete_address(&self, typed: &str) {
        let bar = self.address_bar();
        // A path being typed after an opening quote, as Copy as path
        // quotes it, is completed without the quote.
        let split = split_typed(typed.strip_prefix('"').unwrap_or(typed));
        let folder = split.and_then(|(base, _)| {
            let expanded = typed_address(base, ox_core::location::environment_variable);
            self.resolve_address(&expanded).ok()
        });
        let history = typed_history_matches(typed, &self.context().typed_addresses());
        let (Some((base, prefix)), Some(folder)) = (split, folder) else {
            self.forget_address_completions();
            // Text without a folder part still finds typed addresses.
            if history.is_empty() {
                bar.hide_suggestions();
            } else {
                bar.show_completions(typed, &history);
            }
            return;
        };
        let names = CompletionListing::names_or_list(self, &folder, address_listing, |window| {
            window.complete_address(&window.address_bar().typed_text());
        });
        if let Some(names) = names {
            let is_folder = |(name, is_dir): &(String, bool)| *is_dir && name == prefix;
            if prefix.is_empty() {
                self.preload_typed_folder(&folder);
            } else if names.iter().any(is_folder) {
                let expanded = typed_address(typed, ox_core::location::environment_variable);
                if let Ok(uri) = self.resolve_relative(expanded.trim()) {
                    self.preload_typed_folder(&uri);
                }
            }
            bar.show_completions(typed, &with_history(history, completions(base, prefix, &names)));
        }
    }

    /// Editing ended: the folder listed is dropped, and any listing.
    pub(super) fn forget_address_completions(&self) {
        self.imp().completion_listing.forget();
    }

    /// F4 and the chevron: edits the address with the typed history listed
    /// below it, as Explorer's address drop-down.
    pub(super) fn edit_address_from_history(&self) {
        if !self.address_bar().is_typing() {
            self.edit_address();
        }
        self.address_bar().show_history();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: NAV-030
    #[test]
    fn names_starting_with_the_typed_text_complete_it() {
        let entries = [
            ("Documents".to_owned(), true),
            ("docs.txt".to_owned(), false),
            ("Downloads".to_owned(), true),
            (".dotfile".to_owned(), false),
            ("Music".to_owned(), true),
        ];

        let (base, prefix) = split_typed("/home/demo/Do").expect("a folder part");
        let offered = completions(base, prefix, &entries);

        assert_eq!((base, prefix), ("/home/demo/", "Do"));
        assert_eq!(
            offered,
            [
                "/home/demo/docs.txt",
                "/home/demo/Documents/",
                "/home/demo/Downloads/"
            ]
        );
        assert_eq!(completions("/home/demo/", ".", &entries), ["/home/demo/.dotfile"]);
        assert_eq!(
            completions("\\\\nas\\share\\", "mu", &entries),
            ["\\\\nas\\share\\Music\\"]
        );
        assert_eq!(split_typed("Documents"), None);
    }
}
