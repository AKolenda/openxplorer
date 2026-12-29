// SPDX-License-Identifier: AGPL-3.0-only
//! Merging a new listing into a tab's items without emptying the view.
//!
//! A reload of the same folder (F5, a change the directory monitor saw)
//! keeps the rows on screen until the new listing is complete, as
//! `load(t, false)` in `v2.0.0:desktop/ui/app.js` does. GTK's list views follow the
//! item objects for their scroll anchor, keyboard focus and selection, so
//! the listing is merged by URI: items that are gone are removed, new ones
//! are appended (the views sort them), and only items whose details changed
//! are replaced. Every other [`FileItem`] stays the same object. Dolphin's
//! `KDirLister` reports added, deleted and refreshed items the same way.
//!
//! Every change of the store costs a view a pass over the rows it has built
//! and the pieces earlier changes left, so thousands of changes made one by
//! one held the window for seconds. [`update_shown`] makes many changes in
//! one, and the sorted list tells the views of them in few
//! ([`super::model`]), around the rows they hold on to.

use std::collections::HashMap;

use gtk::gio;
use gtk::prelude::*;
use ox_core::entry::Entry;

use crate::folder_view::item::FileItem;

/// The new listing. The store's items take their entries out of it; what
/// nothing takes is new.
struct NewListing {
    /// The listed entries in listing order; `None` once taken.
    entries: Vec<Option<Entry>>,
    /// Where the entry of each item of the store is in `entries`.
    places: Vec<Option<usize>>,
}

impl NewListing {
    /// `entries`, looked up by URI for each of `items`.
    fn new(entries: Vec<Entry>, items: &[FileItem]) -> Self {
        let positions: HashMap<&str, usize> = entries
            .iter()
            .enumerate()
            .map(|(position, entry)| (entry.uri.as_str(), position))
            .collect();
        let places = items
            .iter()
            .map(|item| positions.get(item.entry().uri.as_str()).copied())
            .collect();
        let entries = entries.into_iter().map(Some).collect();
        Self { entries, places }
    }

    /// Takes the entry of the store's item at `index` out of the listing,
    /// if it is listed.
    fn take(&mut self, index: usize) -> Option<Entry> {
        self.entries[self.places[index]?].take()
    }

    /// The entries nothing took, in listing order.
    fn into_remaining(self) -> Vec<FileItem> {
        let untaken = self.entries.into_iter().flatten();
        untaken.map(FileItem::new).collect()
    }
}

/// Removes `count` items starting at `start`.
fn remove_run(store: &gio::ListStore, start: u32, count: u32) {
    if count > 0 {
        store.splice(start, count, &[] as &[FileItem]);
    }
}

/// Replaces the items from `start` with `replacements`, which hold them in
/// reverse order, in one change.
fn replace_run(store: &gio::ListStore, start: u32, replacements: &mut Vec<FileItem>) {
    if replacements.is_empty() {
        return;
    }
    replacements.reverse();
    let count = as_position(replacements.len());
    store.splice(start, count, replacements);
    replacements.clear();
}

/// `index` as a position of a list model.
fn as_position(index: usize) -> u32 {
    u32::try_from(index).expect("a position of a list model")
}

/// What a new listing makes of an item of the store.
enum Fate {
    /// It says what it said before.
    Stays,
    /// It gives way to this one, which says what changed.
    Changes(FileItem),
    /// It is not listed any more.
    Goes,
}

/// How many separate runs of neighboring items change or go, each of which
/// takes a change of its own.
fn runs_in(fates: &[Fate]) -> usize {
    let mut before = std::mem::discriminant(&Fate::Stays);
    let mut runs = 0;
    for fate in fates {
        let now = std::mem::discriminant(fate);
        runs += usize::from(now != before && !matches!(fate, Fate::Stays));
        before = now;
    }
    runs
}

/// What a new listing makes of a store's items.
struct Merge {
    items: Vec<FileItem>,
    fates: Vec<Fate>,
    /// The items to add.
    new: Vec<FileItem>,
}

impl Merge {
    /// Compares `entries` with what `store` holds.
    fn new(store: &gio::ListStore, entries: Vec<Entry>) -> Self {
        let items: Vec<FileItem> = store
            .iter::<FileItem>()
            .map(|item| item.expect("tab stores hold FileItems, and nothing changes this one now"))
            .collect();
        let mut listing = NewListing::new(entries, &items);
        // Entries that say what their items already say.
        let mut unchanged = Vec::new();
        // From the end, so of an item listed twice the last one stays.
        let mut fates: Vec<Fate> = items
            .iter()
            .enumerate()
            .rev()
            .map(|(index, item)| match listing.take(index) {
                None => Fate::Goes,
                Some(entry) if entry == *item.entry() => {
                    unchanged.push(entry);
                    Fate::Stays
                }
                Some(entry) => Fate::Changes(FileItem::new(entry)),
            })
            .collect();
        fates.reverse();
        if unchanged.len() > MANY_ENTRIES {
            // Letting go of 100,000 entries takes tens of milliseconds, which
            // no one waits for on another thread.
            drop(gio::spawn_blocking(move || drop(unchanged)));
        }
        Self {
            items,
            fates,
            new: listing.into_remaining(),
        }
    }

    /// Changes `store` run by run, then adds the new items together.
    fn apply_in_runs(self, store: &gio::ListStore) {
        // Walk from the end so removals never shift a position still to
        // visit. `gone_run` counts the gone items directly after
        // `position`, and `changed_run` holds the replacements of the
        // changed items directly after it, last first.
        let mut gone_run = 0;
        let mut changed_run = Vec::new();
        for (index, fate) in self.fates.into_iter().enumerate().rev() {
            let after = as_position(index) + 1;
            if !matches!(fate, Fate::Changes(_)) {
                replace_run(store, after, &mut changed_run);
            }
            if !matches!(fate, Fate::Goes) {
                remove_run(store, after, gone_run);
                gone_run = 0;
            }
            match fate {
                Fate::Stays => {}
                Fate::Changes(item) => changed_run.push(item),
                Fate::Goes => gone_run += 1,
            }
        }
        replace_run(store, 0, &mut changed_run);
        remove_run(store, 0, gone_run);
        if !self.new.is_empty() {
            store.extend_from_slice(&self.new);
        }
    }

    /// Changes `store` once, from the first item that changes or goes to
    /// the last, or to the end when there are new items. The items between
    /// that stay are put back as the same objects.
    fn apply_at_once(self, store: &gio::ListStore) {
        let differs = |fate: &Fate| !matches!(fate, Fate::Stays);
        let count = self.items.len();
        let first = self.fates.iter().position(differs).unwrap_or(count);
        let end = if self.new.is_empty() {
            self.fates
                .iter()
                .rposition(differs)
                .map_or(first, |last| last + 1)
        } else {
            count
        };
        let kept = self.items.into_iter().zip(self.fates).take(end).skip(first);
        let mut merged: Vec<FileItem> = kept
            .filter_map(|(item, fate)| match fate {
                Fate::Stays => Some(item),
                Fate::Changes(changed) => Some(changed),
                Fate::Goes => None,
            })
            .collect();
        merged.extend(self.new);
        store.splice(as_position(first), as_position(end - first), &merged);
    }
}

/// Makes `store` hold exactly `entries`, keeping the item objects of
/// entries that did not change.
///
/// Every change of the store costs the sorted list and the views over it
/// a pass over all items, so neighboring removals and neighboring
/// changed items are each made in one change, and the new items are added
/// together.
///
/// # Panics
///
/// If `store` holds anything but [`FileItem`]s; tab stores are made with
/// `gio::ListStore::new::<FileItem>()`.
pub(crate) fn update_in_place(store: &gio::ListStore, entries: Vec<Entry>) {
    Merge::new(store, entries).apply_in_runs(store);
}

/// [`update_in_place`] for a store a pane may show. More than [`FEW_RUNS`]
/// separate changes are made in one, around the rows of the items
/// `held_rows` names: those the views have a row for or follow, which stay
/// where they are, or give way by themselves, as when each change is made
/// alone.
///
/// # Panics
///
/// As [`update_in_place`].
pub(crate) fn update_shown(
    store: &gio::ListStore,
    entries: Vec<Entry>,
    held_rows: impl FnOnce() -> Vec<FileItem>,
) {
    let merge = Merge::new(store, entries);
    if runs_in(&merge.fates) <= FEW_RUNS {
        merge.apply_in_runs(store);
        return;
    }
    let held = held_rows();
    for item in &held {
        item.set_held(true);
    }
    merge.apply_at_once(store);
    for item in &held {
        item.set_held(false);
    }
}

/// The most separate changes that are made one by one. Making them at once
/// costs the same however few they are, about as much as this many one by
/// one: 110 in a folder of 1,000 files, some 300 in one of 10,000.
const FEW_RUNS: usize = 128;

/// More entries than this are let go of on another thread.
const MANY_ENTRIES: usize = 4096;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_view::item::store_of_files;
    use crate::test_support::file_entry;

    fn items(store: &gio::ListStore) -> Vec<FileItem> {
        store
            .iter::<FileItem>()
            .map(|item| item.expect("the store is not changed while iterating"))
            .collect()
    }

    fn names(store: &gio::ListStore) -> Vec<String> {
        let mut names: Vec<String> = items(store)
            .iter()
            .map(|item| item.entry().name.clone())
            .collect();
        names.sort();
        names
    }

    /// parity: NAV-013
    #[test]
    fn a_reload_keeps_unchanged_items_as_the_same_objects() {
        let store = store_of_files(&["a.txt", "b.txt"]);
        let before = items(&store);
        update_in_place(&store, vec![file_entry("a.txt"), file_entry("b.txt")]);
        assert_eq!(items(&store), before, "unchanged rows keep their objects");
    }

    /// parity: NAV-013
    #[test]
    fn removed_entries_disappear_and_new_ones_are_added() {
        let store = store_of_files(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        let kept = items(&store)[2].clone();
        update_in_place(&store, vec![file_entry("c.txt"), file_entry("e.txt")]);
        assert_eq!(names(&store), ["c.txt", "e.txt"]);
        assert!(items(&store).contains(&kept), "c.txt is still the same object");
    }

    #[test]
    fn changed_entries_are_replaced() {
        let store = store_of_files(&["a.txt"]);
        let before = items(&store);
        let mut changed = file_entry("a.txt");
        changed.size = Some(4096);
        update_in_place(&store, vec![changed]);
        let after = items(&store);
        assert_ne!(after, before, "a changed entry gets a new item");
        assert_eq!(after[0].entry().size, Some(4096));
    }

    /// Every change of the store costs the sorted list a pass over all its
    /// items, which for a folder of 100,000 items reloaded after another
    /// program changed it froze the window for seconds. Neighboring
    /// changes are made together, and a reload with nothing changed makes
    /// no change at all.
    ///
    /// parity: PERF-006
    #[test]
    fn neighboring_changes_are_made_in_one_change() {
        let names: Vec<String> = (0..10).map(|number| format!("{number}.txt")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let store = store_of_files(&names);
        let changes = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = std::rc::Rc::clone(&changes);
        store.connect_items_changed(move |_, _, _, _| counter.set(counter.get() + 1));
        let entries = |sized: &[usize], gone: &[usize], new: &[&str]| -> Vec<Entry> {
            let mut entries: Vec<Entry> = (0..10)
                .filter(|number| !gone.contains(number))
                .map(|number| {
                    let mut entry = file_entry(&format!("{number}.txt"));
                    if sized.contains(&number) {
                        entry.size = Some(4096);
                    }
                    entry
                })
                .collect();
            entries.extend(new.iter().map(|name| file_entry(name)));
            entries
        };

        update_in_place(&store, entries(&[], &[], &[]));
        assert_eq!(changes.get(), 0, "nothing changed");

        update_in_place(
            &store,
            entries(&[2, 3, 4, 5], &[7, 8], &["new 1.txt", "new 2.txt"]),
        );
        assert_eq!(
            changes.get(),
            3,
            "one change each: the changed, the gone and the new items"
        );
        assert_eq!(store.n_items(), 10);
        let sizes: Vec<Option<u64>> = items(&store).iter().map(|item| item.entry().size).collect();
        assert_eq!(sizes[2..6], [Some(4096); 4]);
        assert_eq!(items(&store)[6].entry().name, "6.txt");
        assert_eq!(items(&store)[7].entry().name, "9.txt");
    }

    #[test]
    fn an_empty_listing_empties_the_store() {
        let store = store_of_files(&["a.txt", "b.txt"]);
        update_in_place(&store, Vec::new());
        assert_eq!(store.n_items(), 0);
    }
}
