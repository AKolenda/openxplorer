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
//! does not start a listing per key. Settings is completed like a folder:
//! "Settings/" offers its categories and "Settings/Search/" the pages
//! the rows of Search open ([`settings_completions`]), unless the folder
//! typed is a real one, which comes first as it does on Enter. The
//! command palette completes typed
//! paths the same way, with a listing of its own
//! ([`CompletionListing::names_or_list`], [`super::command_palette`]).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::FileExt;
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
    /// The last location that is not on this PC asked about, and whether
    /// it is a folder ([`BrowserWindow::typed_folder_exists`]).
    asked: RefCell<Option<(String, bool)>>,
    /// The location being asked about, and the question.
    asking: RefCell<Option<(String, glib::JoinHandle<()>)>>,
}

/// What the folder part of a typed address that names Settings stands
/// for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TypedSettings {
    /// The Settings location whose pages complete the address.
    Pages(String),
    /// A folder of that name in the current folder, which comes first.
    Folder,
    /// Not known yet: the folder is not on this PC and is being asked
    /// about; the address is completed again once it answers.
    Asked,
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

    /// Drops the listing running and the names kept, and what was asked
    /// about a folder.
    pub(super) fn forget(&self) {
        self.stop();
        self.listed.replace(None);
        if let Some((_, asking)) = self.asking.take() {
            asking.abort();
        }
        self.asked.replace(None);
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

/// The completions of `prefix` among the Settings `pages` (name, has
/// pages below it) below the Settings location addressed as `base`
/// ("Settings/Search"), in the order Settings lists them. A page with
/// pages below it ends in a slash, as a folder does, so typing can go on.
pub(super) fn settings_completions(base: &str, prefix: &str, pages: &[(String, bool)]) -> Vec<String> {
    let wanted = prefix.trim().to_lowercase();
    pages
        .iter()
        .filter(|(name, _)| {
            let name = name.to_lowercase();
            name.starts_with(&wanted) && name != wanted
        })
        .map(|(name, has_pages)| {
            let end = if *has_pages { "/" } else { "" };
            format!("{base}/{name}{end}")
        })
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
            // "Settings/" names Settings, and before it a folder called
            // Settings in the current folder, which is the one listed
            // when this is reached (`typed_settings_folder`).
            if Self::settings_location_titled(&expanded).is_some() {
                self.resolve_relative(&expanded).ok()
            } else {
                self.resolve_address(&expanded).ok()
            }
        });
        let history = typed_history_matches(typed, &self.context().typed_addresses());
        let settings = split.and_then(|(base, prefix)| Some((self.typed_settings_folder(base)?, prefix)));
        match settings {
            Some((TypedSettings::Pages(settings), prefix)) => {
                self.imp().completion_listing.stop();
                self.imp().completion_listing.listed.replace(None);
                let shown = self.imp().locations.borrow().display_location(&settings);
                let pages = Self::settings_pages_below(&settings);
                let offered = settings_completions(&shown, prefix, &pages);
                bar.show_completions(typed, &with_history(history, offered));
                return;
            }
            // Whether a folder called Settings is there is not known yet:
            // only the typed addresses are offered until it is.
            Some((TypedSettings::Asked, _)) => {
                if history.is_empty() {
                    bar.hide_suggestions();
                } else {
                    bar.show_completions(typed, &history);
                }
                return;
            }
            Some((TypedSettings::Folder, _)) | None => {}
        }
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

    /// What `base`, the folder part of a typed address, stands for when
    /// it names Settings: "Settings/", "settings / search/" or
    /// `ox:settings/search/`. `None` for anything else. While the current
    /// folder (the home folder on a page) holds a folder of that name,
    /// that folder comes first, as the address opens it first. A folder
    /// on this PC is looked at directly; one on a share or a device is
    /// asked about without waiting ([`Self::typed_folder_exists`]).
    fn typed_settings_folder(&self, base: &str) -> Option<TypedSettings> {
        let named = base.trim().trim_end_matches('/');
        let by_address = ox_core::location::settings_page_keys(named)
            .and_then(|_| crate::settings_page::SettingsView::from_uri(named))
            .map(crate::settings_page::SettingsView::uri);
        let settings = if let Some(uri) = by_address {
            uri
        } else {
            let uri = Self::settings_location_titled(base)?;
            if let Ok(folder) = self.resolve_relative(base) {
                let file = gtk::gio::File::for_uri(&folder);
                let exists = if file.has_uri_scheme("file") {
                    Some(file.path().is_some_and(|path| path.is_dir()))
                } else {
                    self.typed_folder_exists(&folder)
                };
                match exists {
                    Some(true) => return Some(TypedSettings::Folder),
                    Some(false) => {}
                    None => return Some(TypedSettings::Asked),
                }
            }
            uri
        };
        // "Settings/" is Settings itself, whose categories are below it,
        // though it shows General.
        let is_settings_itself = ox_core::location::settings_page_keys(named)
            .is_some_and(|keys| keys.is_empty())
            || !named.contains('/');
        if is_settings_itself {
            Some(TypedSettings::Pages(ox_core::location::SETTINGS_URI.to_owned()))
        } else {
            Some(TypedSettings::Pages(settings))
        }
    }

    /// Whether the location `folder`, which is not on this PC, is a
    /// folder, when that is known: the last answer is kept while the
    /// address is edited. Else `None`, and GIO is asked without blocking
    /// the window, unless it is being asked about `folder` already; the
    /// address is completed again once it answers, for the text typed by
    /// then, so an answer never completes another text than its own. A
    /// location that cannot be read is no folder.
    pub(super) fn typed_folder_exists(&self, folder: &str) -> Option<bool> {
        let listing = &self.imp().completion_listing;
        if let Some((asked, exists)) = listing.asked.borrow().as_ref() {
            if asked == folder {
                return Some(*exists);
            }
        }
        let is_asking = |(asking, _): &(String, glib::JoinHandle<()>)| asking == folder;
        if listing.asking.borrow().as_ref().is_some_and(is_asking) {
            return None;
        }
        if let Some((_, asking)) = listing.asking.take() {
            asking.abort();
        }
        let asked = folder.to_owned();
        let asking = glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            asked,
            async move {
                let entry = super::activation::query_entry(&asked).await;
                let exists = entry.is_ok_and(|entry| entry.kind == ox_core::entry::EntryKind::Directory);
                let listing = &window.imp().completion_listing;
                listing.asking.replace(None);
                listing.asked.replace(Some((asked, exists)));
                if window.address_bar().is_typing() {
                    window.complete_address(&window.address_bar().typed_text());
                }
            }
        ));
        listing.asking.replace(Some((asked, asking)));
        None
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

    /// Settings completes like a folder, in its own order: a page with
    /// pages below it ends in a slash.
    ///
    /// parity: NAV-030, SET-001
    #[test]
    fn the_pages_of_settings_complete_a_settings_address() {
        let pages = [
            ("General".to_owned(), false),
            ("Appearance".to_owned(), false),
            ("Files & folders".to_owned(), true),
            ("Search".to_owned(), true),
            ("About".to_owned(), false),
        ];

        assert_eq!(
            settings_completions("Settings", "", &pages),
            [
                "Settings/General",
                "Settings/Appearance",
                "Settings/Files & folders/",
                "Settings/Search/",
                "Settings/About"
            ]
        );
        assert_eq!(
            settings_completions("Settings", " a", &pages),
            ["Settings/Appearance", "Settings/About"]
        );
        assert_eq!(
            settings_completions("Settings", "SE", &pages),
            ["Settings/Search/"]
        );
        assert!(settings_completions("Settings", "search", &pages).is_empty());
    }
}
