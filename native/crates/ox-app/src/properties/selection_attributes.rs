// SPDX-License-Identifier: AGPL-3.0-only
//! The Attributes row of several selected items (PROP-002), as Windows 11
//! shows it: Read-only and Hidden, each ticked when every item has it,
//! clear when none has, and half ticked when they differ. With a folder
//! among them, Read-only reads "Read-only (Only applies to files in
//! folder)" and starts half ticked, as one folder's does on the General
//! tab ([`super::general_tab`]). A half-ticked box moves on through
//! ticked, clear and unchanged with each click, as Windows' does.
//!
//! OK or Apply makes the change to every item, after the Security tab's:
//! Read-only takes every write permission from the files (inside a
//! folder) or gives their owner write again, and Hidden adds or removes
//! each name's leading dot, which is how Linux hides an item, with the
//! normal refusal when that name is taken. With a folder among the
//! items, Read-only first asks whether it reaches inside the folders
//! ([`super::attribute_confirm`]). The boxes stay greyed until
//! every item is read, and each stays greyed unless every item may be
//! changed that way. Once the Security tab changed the items'
//! permissions, Read-only shows what the files have then, and a choice not
//! applied yet stays.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::Entry;
use ox_core::permissions::hidden_list::{
    check_listable, hidden_list_for, set_all_listed, HiddenLists, HIDDEN_LIST,
};
use ox_core::permissions::{apply_outside_in_background, ModeChange, PermissionRequest};
use ox_core::transfer::Cancellation;
use ox_core::versions::PreviousVersions;

use super::metadata::{read_properties, ItemProperties};
use super::selection_view::selection_title;
use super::window::{ApplyFuture, Pending, PropertiesWindow};
use crate::window::{change_hidden_lists, BrowserWindow};

/// A check box over items that may differ.
struct MixedCheck {
    check: gtk::CheckButton,
    /// What every item has now; `None` while they differ or are not read.
    now: Cell<Option<bool>>,
    /// What the user chose; `None` for no change.
    wanted: Cell<Option<bool>>,
    /// Set while the box is changed here rather than by the user.
    is_updating: Cell<bool>,
}

impl MixedCheck {
    fn new(label: &str, now: Option<bool>) -> Rc<Self> {
        let mixed = Rc::new(Self {
            check: gtk::CheckButton::with_mnemonic(label),
            now: Cell::new(now),
            wanted: Cell::new(now),
            is_updating: Cell::new(false),
        });
        super::window::wrap_check_label(&mixed.check);
        mixed.check.set_sensitive(false);
        mixed.show();
        let weak = Rc::downgrade(&mixed);
        mixed.check.connect_toggled(move |_| {
            if let Some(mixed) = weak.upgrade() {
                mixed.toggled();
            }
        });
        mixed
    }

    /// Shows what every item has now, `now`, dropping any choice.
    fn reset(&self, now: Option<bool>) {
        self.now.set(now);
        self.wanted.set(now);
        self.show();
    }

    /// Takes `now` as what every item has after another tab changed them:
    /// a choice the user made and has not applied stays, compared with
    /// `now`; otherwise the box shows `now`.
    fn follow(&self, now: Option<bool>) {
        if self.wanted.get() == self.now.get() {
            self.reset(now);
        } else {
            self.now.set(now);
        }
    }

    fn show(&self) {
        let shown = self.wanted.get();
        self.is_updating.set(true);
        self.check.set_inconsistent(shown.is_none());
        self.check.set_active(shown == Some(true));
        self.is_updating.set(false);
    }

    /// A box that started half ticked moves on to its next state; another
    /// one is ticked or cleared.
    fn toggled(&self) {
        if self.is_updating.get() {
            return;
        }
        if self.now.get().is_none() {
            let next = match self.wanted.get() {
                None => Some(true),
                Some(true) => Some(false),
                Some(false) => None,
            };
            self.wanted.set(next);
            self.show();
        } else {
            self.wanted.set(Some(self.check.is_active()));
        }
    }

    /// The state to give every item, if the user changed it.
    fn change(&self) -> Option<bool> {
        self.wanted.get().filter(|wanted| Some(*wanted) != self.now.get())
    }
}

/// One selected item, as the last OK or Apply left it.
#[derive(Debug, Clone)]
struct Item {
    uri: String,
    name: String,
    is_folder: bool,
    /// Renaming asks about a changed extension, except for a link to a
    /// folder, whose name has none (OPS-049).
    links_to_folder: bool,
    /// Whether the folder's `.hidden` list names it.
    listed: bool,
}

impl Item {
    /// Hidden by its name's leading dot or by the folder's `.hidden` list.
    fn is_hidden(&self) -> bool {
        self.name.starts_with('.') || self.listed
    }
}

/// The items of one folder whose names go on its `.hidden` list, or off it.
struct Listing {
    list: PathBuf,
    /// The folder's location.
    folder: String,
    /// Where they are among the selected items.
    indexes: Vec<usize>,
    /// Their locations and names.
    items: Vec<(String, String)>,
}

impl Listing {
    /// Puts the names on the list for `hide`, or takes them off, writing it
    /// once. An item `may_change` or the list refuses ends it: the items
    /// before that one are changed, as if each had been asked for alone.
    /// Returns how many were changed, and the refusal. Blocks on the disk.
    fn apply(
        &self,
        hide: bool,
        may_change: impl Fn(&str) -> Result<(), String>,
    ) -> (usize, bool, Result<(), String>) {
        let mut names = Vec::with_capacity(self.items.len());
        let mut outcome = Ok(());
        for (uri, name) in &self.items {
            outcome = may_change(uri).and_then(|()| check_listable(name).map_err(|error| not_listed(&error)));
            if outcome.is_err() {
                break;
            }
            names.push(name.as_str());
        }
        if names.is_empty() {
            return (0, false, outcome);
        }
        match set_all_listed(&self.list, &names, hide, &may_change) {
            Ok(has_written) => (names.len(), has_written, outcome),
            Err(error) => (0, false, Err(not_listed(&error))),
        }
    }
}

/// The message that a `.hidden` list could not be changed.
fn not_listed(error: &std::io::Error) -> String {
    ox_core::i18n::format_message(
        "The item could not be hidden or shown. {error}",
        &[("error", &error.to_string())],
    )
}

/// Whether a file with permissions `mode` is read-only: its owner may
/// not write to it.
fn is_read_only(mode: Option<u32>) -> bool {
    mode.is_some_and(|mode| mode & 0o200 == 0)
}

/// What every one of several items has: `Some` of the state they share,
/// `None` when they differ.
fn shared(states: impl IntoIterator<Item = bool>) -> Option<bool> {
    let mut states = states.into_iter();
    let first = states.next()?;
    states.all(|state| state == first).then_some(first)
}

/// Told the old and new location of an item Hidden renamed.
type RenameFollower = Box<dyn Fn(&str, &str)>;

/// Read-only and Hidden of several items, until OK or Apply.
pub(super) struct SelectionAttributes {
    window: glib::WeakRef<PropertiesWindow>,
    /// The items, once read.
    items: RefCell<Vec<Item>>,
    read_only: Rc<MixedCheck>,
    hidden: Rc<MixedCheck>,
    /// Whether a folder is among the items, whose Read-only is never known.
    has_folder: bool,
    /// Which locations are previous versions, which are never changed.
    versions: Arc<PreviousVersions>,
    /// Told the old and new location of each item Hidden renames.
    renamed: RefCell<Vec<RenameFollower>>,
}

impl SelectionAttributes {
    /// The boxes for `entries`, greyed until [`Self::fill`].
    pub(super) fn new(
        window: &PropertiesWindow,
        entries: &[Entry],
        versions: Arc<PreviousVersions>,
    ) -> Rc<Self> {
        let has_folder = entries.iter().any(super::selection_view::counts_as_folder);
        let read_only_label = if has_folder {
            ox_core::i18n::gettext("Read-only (Only applies to files in folder)")
        } else {
            ox_core::i18n::gettext("Read-only")
        };
        let mut lists = HiddenLists::default();
        let hidden = shared(
            entries
                .iter()
                .map(|entry| entry.name.starts_with('.') || lists.lists(&entry.uri, &entry.name)),
        );
        let attributes = Rc::new(Self {
            window: window.downgrade(),
            items: RefCell::new(Vec::new()),
            read_only: MixedCheck::new(&read_only_label, None),
            hidden: MixedCheck::new(&ox_core::i18n::gettext("Hidden"), hidden),
            has_folder,
            versions,
            renamed: RefCell::new(Vec::new()),
        });
        super::window::give_access_key(&attributes.read_only.check, 'r');
        super::window::give_access_key(&attributes.hidden.check, 'h');
        for check in [&attributes.read_only.check, &attributes.hidden.check] {
            let window = window.downgrade();
            check.connect_toggled(move |_| {
                if let Some(window) = window.upgrade() {
                    window.changed();
                }
            });
        }
        attributes
    }

    /// Read-only and Hidden: side by side for files, one above the other
    /// when a folder's long Read-only label is shown.
    pub(super) fn widget(&self) -> gtk::Box {
        let orientation = if self.has_folder {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let boxes = gtk::Box::builder()
            .orientation(orientation)
            .css_classes(["properties-attributes"])
            .build();
        boxes.append(&self.read_only.check);
        boxes.append(&self.hidden.check);
        boxes
    }

    /// Shows the items as read, `items`, and lets Read-only and Hidden be
    /// changed when `can_change_permissions` and `can_rename` say so.
    pub(super) fn fill(&self, items: &[ItemProperties], can_change_permissions: bool, can_rename: bool) {
        let mut lists = HiddenLists::default();
        self.items.replace(
            items
                .iter()
                .map(|item| Item {
                    uri: item.entry.uri.clone(),
                    name: item.entry.name.clone(),
                    is_folder: item.entry.is_dir,
                    links_to_folder: item.links_to_folder,
                    listed: lists.lists(&item.entry.uri, &item.entry.name),
                })
                .collect(),
        );
        let read_only = shared(items.iter().map(|item| is_read_only(item.mode)));
        self.read_only.reset(read_only.filter(|_| !self.has_folder));
        self.hidden
            .reset(shared(self.items.borrow().iter().map(Item::is_hidden)));
        self.read_only.check.set_sensitive(can_change_permissions);
        self.hidden.check.set_sensitive(can_rename);
    }

    /// Reads the items' permissions again after the Security tab changed
    /// them, and shows the Read-only they have now, keeping a choice not
    /// applied yet. A folder's Read-only is never known, so it stays.
    pub(super) async fn follow_permissions(&self) {
        if self.has_folder {
            return;
        }
        let uris: Vec<String> = self.items.borrow().iter().map(|item| item.uri.clone()).collect();
        let mut modes = Vec::with_capacity(uris.len());
        for uri in uris {
            let Ok(properties) = read_properties(uri).await else {
                return;
            };
            modes.push(properties.mode);
        }
        self.read_only.follow(shared(modes.into_iter().map(is_read_only)));
    }

    /// Runs `renamed` with the old and new location of each item Hidden
    /// renames.
    pub(super) fn connect_renamed(&self, renamed: impl Fn(&str, &str) + 'static) {
        self.renamed.borrow_mut().push(Box::new(renamed));
    }

    async fn apply_now(self: Rc<Self>) -> Result<(), String> {
        let window = self.window.upgrade();
        let opener = window.as_ref().and_then(PropertiesWindow::opener);
        if let Some(read_only) = self.read_only.change() {
            self.apply_read_only(read_only, opener.as_ref()).await?;
        }
        if let Some(hide) = self.hidden.change() {
            let Some(opener) = opener else {
                return Err(ox_core::i18n::gettext(
                    "The window that opened these properties is closed.",
                ));
            };
            let parent = window.as_ref().map_or_else(
                || opener.clone().upcast::<gtk::Window>(),
                |window| window.clone().upcast(),
            );
            // Hidden waits while the items are renamed, so it shows what
            // the renames made.
            self.hidden.check.set_sensitive(false);
            let renaming = self.rename_all(&opener, &parent, hide).await;
            self.hidden.check.set_sensitive(true);
            if let Some(window) = &window {
                let names: Vec<String> = self.items.borrow().iter().map(|item| item.name.clone()).collect();
                window.set_title_text(&selection_title(&names));
            }
            if renaming.is_err() {
                // The items renamed before the refusal keep their names: the
                // box compares the choice with what they have now.
                let now = shared(self.items.borrow().iter().map(Item::is_hidden));
                self.hidden.now.set(now);
            }
            renaming?;
            self.hidden.reset(Some(hide));
        }
        Ok(())
    }

    /// Makes every file read-only, or writable again, a folder's files
    /// inside it.
    async fn apply_read_only(&self, read_only: bool, opener: Option<&BrowserWindow>) -> Result<(), String> {
        let items: Vec<(String, bool)> = self
            .items
            .borrow()
            .iter()
            .map(|item| (item.uri.clone(), item.is_folder))
            .collect();
        // A location registered as a previous version since the window
        // opened is never changed (PROP-024).
        for (uri, _) in &items {
            self.versions
                .check_writable(uri)
                .map_err(|refusal| refusal.to_string())?;
        }
        let submitted = self.read_only.wanted.get();
        // With a folder among the items, the change reaches inside it only
        // once the user said so, as Windows asks; Cancel makes no change.
        let reaches_inside = if self.has_folder {
            let Some(parent) = self.window.upgrade() else {
                return Err(super::window::CANCELLED.to_owned());
            };
            super::attribute_confirm::ask_reach(&parent, read_only, items.len() > 1)
                .await
                .ok_or_else(|| super::window::CANCELLED.to_owned())?
        } else {
            false
        };
        // No drive is formatted while the items change (DEV-012).
        let _writing = match opener {
            Some(opener) => Some(opener.hold_write()?),
            None => None,
        };
        for (uri, is_folder) in items {
            // A folder's own bits stay whatever its Read-only says, so a
            // folder the change stops at is left alone.
            if is_folder && !reaches_inside {
                continue;
            }
            let request = PermissionRequest {
                mode: ModeChange::ReadOnlyFiles(read_only),
                owner: None,
                group: None,
                recursive: is_folder,
            };
            // Backups inside a folder are left alone too.
            let protected = self.versions.protected_locations();
            let applied = apply_outside_in_background(uri, request, Cancellation::new(), protected).await;
            // One that stops inside a folder may have changed some files there.
            if applied.has_changed {
                self.note_changed();
            }
            applied.result.map_err(|error| error.to_string())?;
        }
        let now = (!self.has_folder).then_some(read_only);
        // A box changed while the change was made stays to apply.
        if self.read_only.wanted.get() == submitted {
            self.read_only.reset(now);
        } else {
            self.read_only.now.set(now);
        }
        Ok(())
    }

    /// Tells Undo about a change it cannot take back.
    fn note_changed(&self) {
        if let Some(window) = self.window.upgrade() {
            window.note_properties_changed();
        }
    }

    /// Hides every item, for `hide`, by listing its name in its folder's
    /// `.hidden` list, as Windows sets the Hidden attribute without
    /// renaming; only an item off this computer gets a leading dot. Not
    /// `hide` takes every item off the list and removes a leading dot
    /// from a name that has one. The lists come first, while every folder
    /// still has its name; only a list that is itself among the renamed
    /// items waits for the renames. Stops at the first refusal; the items
    /// changed before it keep their change.
    async fn rename_all(
        &self,
        opener: &BrowserWindow,
        parent: &gtk::Window,
        hide: bool,
    ) -> Result<(), String> {
        let lists_among_items: HashSet<PathBuf> = self
            .items
            .borrow()
            .iter()
            .filter(|item| !hide && item.name == HIDDEN_LIST)
            .filter_map(|item| gio::File::for_uri(&item.uri).path())
            .collect();
        let (renamed_lists, listings) = self
            .listings(hide)
            .into_iter()
            .partition(|listing| lists_among_items.contains(&listing.list));
        self.list_all(opener, listings, hide).await?;
        let count = self.items.borrow().len();
        for index in 0..count {
            let item = self.items.borrow()[index].clone();
            let is_renamed = if hide {
                !item.is_hidden() && hidden_list_for(&item.uri).is_none()
            } else {
                item.name.starts_with('.')
            };
            if !is_renamed {
                continue;
            }
            let wanted = if hide {
                format!(".{}", item.name)
            } else {
                item.name.trim_start_matches('.').to_owned()
            };
            let renamed = opener
                .rename_item_at(
                    parent,
                    &item.uri,
                    &item.name,
                    &wanted,
                    item.is_folder || item.links_to_folder,
                )
                .await?;
            if !renamed {
                return Err(BrowserWindow::not_renamed_message());
            }
            let renamed = gio::File::for_uri(&item.uri)
                .parent()
                .map(|folder| folder.child(&wanted).uri().to_string());
            let mut items = self.items.borrow_mut();
            if let Some(renamed) = renamed {
                for follow in self.renamed.borrow().iter() {
                    follow(&item.uri, &renamed);
                }
                items[index].uri = renamed;
            }
            items[index].name = wanted;
            // A list that names it does so by its old name.
            items[index].listed = false;
        }
        self.list_all(opener, renamed_lists, hide).await
    }

    /// Puts the names of `listings` on their folders' `.hidden` lists for
    /// `hide`, or takes them off, one folder after another on a worker
    /// thread. Each list is written once, and the folders are then listed
    /// again in every window.
    async fn list_all(
        &self,
        opener: &BrowserWindow,
        listings: Vec<Listing>,
        hide: bool,
    ) -> Result<(), String> {
        if listings.is_empty() {
            return Ok(());
        }
        let may_change = self.versions.write_guard();
        let (changed, has_written, outcome) = change_hidden_lists(Some(opener), move || {
            let (mut changed, mut folders) = (Vec::new(), Vec::new());
            let (mut has_written, mut outcome) = (false, Ok(()));
            for listing in listings {
                let (count, is_written);
                (count, is_written, outcome) =
                    listing.apply(hide, |uri| may_change(uri).map_err(|refusal| refusal.to_string()));
                has_written |= is_written;
                if count > 0 {
                    changed.extend_from_slice(&listing.indexes[..count]);
                    folders.push(listing.folder);
                }
                if outcome.is_err() {
                    break;
                }
            }
            (folders, (changed, has_written, outcome))
        })
        .await;
        if has_written {
            self.note_changed();
        }
        for index in changed {
            self.items.borrow_mut()[index].listed = hide;
        }
        outcome
    }

    /// The items on this computer to list for `hide`, or the listed ones to
    /// take off, by folder, in the order of each folder's first item.
    fn listings(&self, hide: bool) -> Vec<Listing> {
        let mut listings: Vec<Listing> = Vec::new();
        let mut of_list: HashMap<PathBuf, usize> = HashMap::new();
        for (index, item) in self.items.borrow().iter().enumerate() {
            if item.is_hidden() == hide || !(hide || item.listed) {
                continue;
            }
            let folder = gio::File::for_uri(&item.uri).parent();
            let (Some(list), Some(folder)) = (hidden_list_for(&item.uri), folder) else {
                continue;
            };
            let at = *of_list.entry(list).or_insert_with_key(|list| {
                listings.push(Listing {
                    list: list.clone(),
                    folder: folder.uri().into(),
                    indexes: Vec::new(),
                    items: Vec::new(),
                });
                listings.len() - 1
            });
            listings[at].indexes.push(index);
            listings[at].items.push((item.uri.clone(), item.name.clone()));
        }
        listings
    }
}

impl Pending for SelectionAttributes {
    fn has_changes(&self) -> bool {
        self.read_only.change().is_some() || self.hidden.change().is_some()
    }

    fn apply(self: Rc<Self>) -> ApplyFuture {
        Box::pin(self.apply_now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The items before one that may not be changed, or whose name no
    /// line can hold, are hidden; that one and those after it are not.
    ///
    /// parity: PROP-002, PROP-024
    #[test]
    fn a_refused_item_keeps_the_change_of_those_before_it() {
        let folder = tempfile::tempdir().expect("a folder");
        let listing = |names: &[&str]| Listing {
            list: folder.path().join(".hidden"),
            folder: String::new(),
            indexes: (0..names.len()).collect(),
            items: names
                .iter()
                .map(|name| ((*name).to_owned(), (*name).to_owned()))
                .collect(),
        };
        let may_change = |uri: &str| {
            if uri == "backup.txt" {
                Err("read-only".to_owned())
            } else {
                Ok(())
            }
        };
        let text = || std::fs::read_to_string(folder.path().join(".hidden")).unwrap_or_default();

        let first = listing(&["backup.txt", "a.txt"]).apply(true, may_change);
        assert_eq!(first, (0, false, Err("read-only".to_owned())));
        assert_eq!(text(), "");

        let later = listing(&["a.txt", "b.txt", "backup.txt", "c.txt"]).apply(true, may_change);
        assert_eq!(later, (2, true, Err("read-only".to_owned())));
        assert_eq!(text(), "a.txt\nb.txt\n");

        let (count, _, outcome) = listing(&["d.txt", "two\nlines", "e.txt"]).apply(true, may_change);
        assert_eq!(count, 1);
        assert!(outcome.is_err_and(|message| message.starts_with("The item could not be hidden")));
        assert_eq!(text(), "a.txt\nb.txt\nd.txt\n");
    }
}
