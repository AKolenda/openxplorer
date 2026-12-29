// SPDX-License-Identifier: AGPL-3.0-only
//! The list models behind both views: filter, sort and selection.
//!
//! Each tab owns a `gio::ListStore` of [`FileItem`]s; the folder view shows
//! the active tab's store through one filter model (hidden items and the
//! search box), one sort model (folders first, then the chosen column in
//! natural order, ties by name ascending, as `filtered()` in app.js) and one
//! multi-selection shared by the details and icon views.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::grouping::GroupBy;
use ox_core::search::SearchFacets;

use crate::folder_view::details::GroupTitle;
use crate::folder_view::filter::{ChooserListing, FilterState, Visibility};
use crate::folder_view::grid::CollapsedGroups;
use crate::folder_view::groups::{self, GroupClocks, Grouping};
use crate::folder_view::item::FileItem;
use crate::folder_view::sort_roles::{SortBy, SortRole};
use crate::folder_view::sorting::{SortColumn, SortDirection};
use crate::folder_view::tree::FolderTree;

mod sorted_items;
mod sorters;

use sorted_items::SortedItems;
pub(crate) use sorters::column_sorter;
use sorters::{as_item, item_sorter, SortOptions, SortRules};

/// Counts for the status bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SelectionSummary {
    /// Selected items.
    pub count: u32,
    /// Total size of the selected files (folders count as 0).
    pub bytes: u64,
    /// Something is selected and every selected item is a file with a
    /// known size, so Windows Explorer's status bar gives their size.
    pub all_files: bool,
}

impl SelectionSummary {
    /// The counts of `items`.
    fn of(items: &[FileItem]) -> Self {
        let mut summary = Self {
            all_files: true,
            ..Self::default()
        };
        for item in items {
            summary.count += 1;
            match item.file_size() {
                Some(size) => summary.bytes += size,
                None => summary.all_files = false,
            }
        }
        summary.all_files &= summary.count > 0;
        summary
    }
}

/// The selected items in display order, with their counts.
#[derive(Debug)]
struct SelectedItems {
    items: Vec<FileItem>,
    summary: SelectionSummary,
    address_facts: OnceCell<AddressFactsOfAll>,
}

/// What the file commands read from every item of a selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AddressFactsOfAll {
    /// Some item cannot be operated on: a share or device root, or a
    /// virtual entry.
    pub has_inoperable: bool,
    /// Some item is read-only by its path ([`AddressFacts`]).
    ///
    /// [`AddressFacts`]: crate::folder_view::item::AddressFacts
    pub has_read_only: bool,
    /// Some item is a row of Recent files.
    pub has_recent: bool,
}

impl AddressFactsOfAll {
    /// The facts about `items`, read in one pass: 100,000 items are far
    /// apart in memory, and each pass over them costs as much as the first.
    pub(crate) fn of(items: &[FileItem]) -> Self {
        items.iter().fold(Self::default(), |facts, item| {
            let entry = item.entry();
            let address = item.address_facts();
            // A row of Recent files that names its file is copied as that
            // file, whether `GVfs` types it as a file or as a shortcut.
            let stands_for_a_file = entry.meta.recent_target.is_some();
            let operable = entry.can_operate && !entry.is_virtual && !address.smb_share_root;
            Self {
                has_inoperable: facts.has_inoperable || !(stands_for_a_file || operable),
                has_read_only: facts.has_read_only || address.read_only_by_path,
                has_recent: facts.has_recent || address.recent_row,
            }
        })
    }
}

/// The selected items in display order, shared with the model rather than
/// copied: with 100,000 items selected, a copy for each reader took more
/// time than reading them.
#[derive(Debug, Clone)]
pub(crate) struct SelectedItemsRef(Rc<SelectedItems>);

impl std::ops::Deref for SelectedItemsRef {
    type Target = [FileItem];

    fn deref(&self) -> &[FileItem] {
        &self.0.items
    }
}

impl PartialEq for SelectedItemsRef {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl SelectedItemsRef {
    /// The items as a slice.
    pub(crate) fn as_slice(&self) -> &[FileItem] {
        &self.0.items
    }

    /// What the file commands read from the items, worked out once.
    pub(crate) fn address_facts(&self) -> AddressFactsOfAll {
        *self
            .0
            .address_facts
            .get_or_init(|| AddressFactsOfAll::of(&self.0.items))
    }
}

/// Copies of the items, for the few readers that keep them.
impl IntoIterator for SelectedItemsRef {
    type Item = FileItem;
    type IntoIter = std::vec::IntoIter<FileItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.items.clone().into_iter()
    }
}

impl<'a> IntoIterator for &'a SelectedItemsRef {
    type Item = &'a FileItem;
    type IntoIter = std::slice::Iter<'a, FileItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.items.iter()
    }
}

/// The name `uri` ends in, without its percent-encoding.
fn last_name(uri: &str) -> Vec<u8> {
    let uri = uri.trim_end_matches('/');
    let mut rest = uri.rsplit('/').next().unwrap_or(uri).as_bytes();
    let mut name = Vec::with_capacity(rest.len());
    while let [byte, after @ ..] = rest {
        let escaped = match rest {
            [b'%', high, low, ..] => {
                let digit = |digit: u8| char::from(digit).to_digit(16);
                digit(*high)
                    .zip(digit(*low))
                    .and_then(|(high, low)| u8::try_from(high * 16 + low).ok())
            }
            _ => None,
        };
        name.push(escaped.unwrap_or(*byte));
        rest = if escaped.is_some() { &rest[3..] } else { after };
    }
    name
}

/// The positions in `bitset`, ascending.
fn positions_in(bitset: &gtk::Bitset) -> Vec<u32> {
    let Some((rest, first)) = gtk::BitsetIter::init_first(bitset) else {
        return Vec::new();
    };
    // A list model has at most u32::MAX positions.
    let mut positions = Vec::with_capacity(usize::try_from(bitset.size()).unwrap_or(0));
    positions.push(first);
    positions.extend(rest);
    positions
}

/// Filter, sort and selection over the active tab's store.
#[derive(Debug)]
pub(crate) struct FolderModel {
    /// Shared with the filter's callback, which GTK calls with no access
    /// to the model.
    filter_state: Rc<RefCell<FilterState>>,
    filter: gtk::CustomFilter,
    filter_model: gtk::FilterListModel,
    sort_model: SortedItems,
    /// The sorted items with expanded folders' contents (VIEW-035).
    tree: FolderTree,
    selection: gtk::MultiSelection,
    rules: SortRules,
    /// Sorts the contents of expanded folders: folder/file separation,
    /// role or column, and name tie-break; created once
    /// `attach_column_sorter` supplies the details view's sorter.
    item_sorter: ItemSorter,
    /// The groups collapsed under their headings, shared by the views
    /// (VIEW-022).
    collapsed: CollapsedGroups,
    /// The store shown, whose collapsed groups stay while it does.
    store: RefCell<Option<glib::WeakRef<gio::ListStore>>>,
    /// The selected items, once looked up; forgotten when the selection or
    /// the items change.
    selected: Rc<RefCell<Option<Rc<SelectedItems>>>>,
    /// Whether the store shown holds a hidden item, and the handler that
    /// keeps that up to date as items are added.
    hidden: Rc<Cell<bool>>,
    hidden_watch: RefCell<Option<(glib::WeakRef<gio::ListStore>, glib::SignalHandlerId)>>,
}

/// The sorter of expanded folders' contents, once there is one, shared
/// with the tree that lists them.
pub(crate) type ItemSorter = Rc<RefCell<Option<gtk::CustomSorter>>>;

/// Whether the items need filtering at all: something narrows them beyond
/// hidden files, or a hidden item is listed while hidden files are not
/// shown.
///
/// GTK's filter model with no filter hands its items through as they are.
/// With a filter, finding the nth shown item searches a bitset, which every
/// lookup pays: sorting 100,000 items, selecting all of them or adding a
/// batch of a listing then cost tenths of a second more. Most large
/// folders hold no hidden files, so most of the time no filter is needed.
fn needs_filter(state: &FilterState, has_hidden: bool) -> bool {
    state.narrows() || (has_hidden && !state.shows_hidden())
}

/// Whether any of the `count` items of `store` from `position` is hidden.
fn any_hidden(store: &gio::ListStore, position: u32, count: u32) -> bool {
    (position..position.saturating_add(count))
        .filter_map(|position| store.item(position).and_downcast::<FileItem>())
        .any(|item| item.visibility() == Visibility::Hidden)
}

/// Whether `column_sorter` is a details view's sorter with no column.
fn is_cleared(column_sorter: &gtk::Sorter) -> bool {
    column_sorter
        .downcast_ref::<gtk::ColumnViewSorter>()
        .is_some_and(|sorter| sorter.n_sort_columns() == 0)
}

/// The columns a details view is sorted by, the one chosen last first;
/// none while it is unsorted or `column_sorter` is not its sorter.
fn sorted_columns(column_sorter: &gtk::Sorter) -> Vec<(SortColumn, SortDirection)> {
    let Some(sorter) = column_sorter.downcast_ref::<gtk::ColumnViewSorter>() else {
        return Vec::new();
    };
    (0..sorter.n_sort_columns())
        .filter_map(|position| {
            let (column, sort_type) = sorter.nth_sort_column(position);
            let column = SortColumn::from_key(&column?.id()?)?;
            Some((column, SortDirection::from_sort_type(sort_type)))
        })
        .collect()
}

impl FolderModel {
    /// Empty models; [`FolderModel::set_store`] shows a tab's items.
    pub(crate) fn new() -> Self {
        let filter_state = Rc::new(RefCell::new(FilterState::default()));
        let state = Rc::clone(&filter_state);
        let filter = gtk::CustomFilter::new(move |object| {
            let item = as_item(object);
            let state = state.borrow();
            state.accepts(item.lowercase_name(), item.visibility())
                && state.passes_facets(item.entry())
                && state.passes_chooser(item.entry())
        });
        let filter_model = gtk::FilterListModel::new(None::<gio::ListStore>, Some(filter.clone()));
        let rules = SortRules::default();
        let sort_model = SortedItems::new(&filter_model, rules.clone());
        let item_sorter = ItemSorter::default();
        let tree = FolderTree::new(&sort_model, &item_sorter, &filter);
        // Folders do not expand yet, so the selection shows the sorted items.
        let selection = gtk::MultiSelection::new(Some(sort_model.clone()));
        // Connected first, so the window's handlers, which run after, never
        // read the selection of before the change.
        let selected: Rc<RefCell<Option<Rc<SelectedItems>>>> = Rc::default();
        let forget = Rc::clone(&selected);
        selection.connect_selection_changed(move |_, _, _| {
            forget.replace(None);
        });
        let forget = Rc::clone(&selected);
        selection.connect_items_changed(move |_, _, _, _| {
            forget.replace(None);
        });
        Self {
            filter_state,
            filter,
            filter_model,
            sort_model,
            tree,
            selection,
            rules,
            item_sorter,
            collapsed: CollapsedGroups::default(),
            store: RefCell::default(),
            selected,
            hidden: Rc::default(),
            hidden_watch: RefCell::default(),
        }
    }

    /// Completes the sorter once the details view exists: folders separated
    /// from files (folders first ascending, files first descending, as in
    /// Windows 11), then a further sort key while one is chosen, else
    /// `column_sorter` (the column view's sorter, which applies the chosen
    /// direction), then names in the active sort direction as a tie-break.
    pub(crate) fn attach_column_sorter(&self, column_sorter: &gtk::Sorter) {
        let rules = self.rules.clone();
        let follow = move |column_sorter: &gtk::Sorter| {
            let columns = sorted_columns(column_sorter);
            let direction = columns
                .first()
                .map_or(SortDirection::Ascending, |(_, direction)| *direction);
            rules.columns.replace(columns);
            let mut options = rules.options.get();
            options.column_direction = direction;
            rules.options.set(options);
        };
        follow(column_sorter);

        let sorter = item_sorter(&self.rules.options, column_sorter.clone());
        // Weak in the handler below: the sorter holds the column sorter,
        // which holds its handlers.
        let own_sorter = sorter.downgrade();
        self.item_sorter.replace(Some(sorter));
        self.sort_model.sort();

        let options = Rc::clone(&self.rules.options);
        let sort_model = self.sort_model.downgrade();
        column_sorter.connect_changed(move |column_sorter, _| {
            let sorts_by_columns = options.get().role.is_none();
            // Sorting by another column clears the old one first: the
            // items are sorted once, by the new one.
            if sorts_by_columns && is_cleared(column_sorter) {
                return;
            }
            follow(column_sorter);
            if sorts_by_columns {
                if let Some(sort_model) = sort_model.upgrade() {
                    sort_model.sort();
                }
                if let Some(sorter) = own_sorter.upgrade() {
                    sorter.changed(gtk::SorterChange::Different);
                }
            }
        });
    }

    /// Lists folders before files (ascending) or after files (descending)
    /// when `first`, else mixes them together.
    pub(crate) fn set_folders_first(&self, first: bool) {
        self.change_item_sort_options(|options| options.folders_first = first);
    }

    /// Whether folders are separated from files.
    pub(crate) fn folders_first(&self) -> bool {
        self.rules.options.get().folders_first
    }

    /// Lists shortcuts to folders with folders when `with_folders`, else
    /// among files.
    pub(crate) fn set_folder_shortcuts_with_folders(&self, with_folders: bool) {
        self.change_item_sort_options(|options| {
            options.folder_shortcuts_with_folders = with_folders;
        });
    }

    /// Sorts by a further key and direction, or by the details view's
    /// column again with `None`.
    pub(crate) fn set_sort_role(&self, role: Option<(SortRole, SortDirection)>) {
        self.change_item_sort_options(|options| options.role = role);
    }

    /// The further key the model sorts by, if one is chosen.
    pub(crate) fn sort_role(&self) -> Option<(SortRole, SortDirection)> {
        self.rules.options.get().role
    }

    /// Groups the items by `grouping`, or stops grouping them with
    /// `None`. Dates are grouped by the periods as of now.
    pub(crate) fn set_grouping(&self, grouping: Option<Grouping>) {
        let grouping = grouping.and_then(|grouping| Some((grouping, GroupClocks::now()?)));
        let was_grouped = self.rules.options.get().grouping.is_some();
        if self.grouping() != grouping.map(|(grouping, _)| grouping) {
            // Other groups: none of them is collapsed.
            self.collapsed.borrow_mut().clear();
        }
        let mut options = self.rules.options.get();
        options.grouping = grouping;
        if options == self.rules.options.get() {
            return;
        }
        // Sorted once, already into the new groups: showing the items
        // sorted by name while the views headed them by the new grouping
        // made nearly every item head a group of its own, which with
        // 100,000 items froze the window for seconds and overran the weak
        // references one object may have.
        let selected = self.selected_uris();
        self.rules.options.set(options);
        self.sort_model.sort();
        if grouping.is_some() != was_grouped {
            // GTK 4.14's tree list passes no groups through, so grouped
            // items are shown without it, and folders do not expand.
            if grouping.is_some() {
                self.tree.set_expandable(false);
            }
            self.selection.set_model(Some(&self.shown_items()));
        }
        self.select_uris(&selected);
    }

    /// Lets folders expand in place (VIEW-035), or stops them, keeping the
    /// selection: while they may, the selection shows the tree of the
    /// sorted items and the expanded folders' contents, else the sorted
    /// items themselves.
    pub(crate) fn set_expandable(&self, expandable: bool) {
        if self.tree.is_expandable() == expandable {
            return;
        }
        let selected = self.selected_uris();
        self.tree.set_expandable(expandable);
        self.selection.set_model(Some(&self.shown_items()));
        self.select_uris(&selected);
    }

    /// What the selection shows: the tree while folders may expand and the
    /// items are not grouped, else the sorted items.
    fn shown_items(&self) -> gio::ListModel {
        match self.tree.model() {
            Some(tree) if self.grouping().is_none() => tree.upcast(),
            _ => self.sort_model.clone().upcast(),
        }
    }

    /// Whether the items are grouped and the day has changed since they
    /// were, so "Today" and the other periods must count from the new day:
    /// setting the same grouping again groups them anew.
    pub(crate) fn day_changed(&self) -> bool {
        let Some((_, clocks)) = self.rules.options.get().grouping else {
            return false;
        };
        GroupClocks::now().is_some_and(|now| now != clocks)
    }

    /// What the items are grouped by, if they are grouped.
    pub(crate) fn grouping(&self) -> Option<Grouping> {
        self.rules.options.get().grouping.map(|(grouping, _)| grouping)
    }

    /// Whether what `column` says of the items decides their order or
    /// their groups.
    pub(crate) fn is_arranged_by(&self, column: SortColumn) -> bool {
        self.rules.use_column(column)
    }

    /// Names the group an item is in, while the items are grouped.
    pub(crate) fn group_titles(&self) -> GroupTitle {
        let options = Rc::clone(&self.rules.options);
        Rc::new(move |item| {
            let (grouping, clocks) = options.get().grouping?;
            Some(groups::group_in(grouping, item, &clocks).title.clone())
        })
    }

    /// Expands every collapsed group while `store` is the one shown, as
    /// it is about to list another folder.
    pub(crate) fn expand_groups_of(&self, store: &gio::ListStore) {
        let shown = self.store.borrow().as_ref().and_then(glib::WeakRef::upgrade);
        if shown.as_ref() == Some(store) {
            self.collapsed.borrow_mut().clear();
        }
    }

    /// The titles of the groups collapsed under their headings.
    pub(crate) fn collapsed_groups(&self) -> &CollapsedGroups {
        &self.collapsed
    }

    /// Whether sizes decide where an item is: the items are grouped by
    /// size, or a column they are sorted by, the first or one that breaks
    /// its ties, is Size.
    pub(crate) fn orders_by_size(&self) -> bool {
        let size = SortBy::Column(SortColumn::Size);
        let groups = self.grouping().is_some_and(|grouping| match grouping.by {
            GroupBy::SortKey => grouping.sort.by == size,
            by => by == GroupBy::Size,
        });
        groups || self.rules.keys().iter().any(|(by, _)| *by == size)
    }

    /// Applies `change` to the sort options and sorts again once when they
    /// changed.
    fn change_item_sort_options(&self, change: impl FnOnce(&mut SortOptions)) {
        let mut options = self.rules.options.get();
        change(&mut options);
        if options == self.rules.options.get() {
            return;
        }
        self.rules.options.set(options);
        // Not before the details view's sorter arrived.
        if let Some(sorter) = self.item_sorter.borrow().as_ref() {
            self.sort_model.sort();
            sorter.changed(gtk::SorterChange::Different);
        }
    }

    /// The selection model both views display.
    pub(crate) fn selection(&self) -> &gtk::MultiSelection {
        &self.selection
    }

    /// The sorted, filtered items in display order, without the contents
    /// of expanded folders.
    #[cfg(test)]
    pub(crate) fn sorted(&self) -> &SortedItems {
        &self.sort_model
    }

    /// The list models behind the views, from the store shown to the
    /// selection, and the sorter of expanded folders' contents.
    #[cfg(test)]
    pub(crate) fn parts(&self) -> Vec<glib::Object> {
        let store = self.store.borrow().as_ref().and_then(glib::WeakRef::upgrade);
        let mut parts: Vec<glib::Object> = store.into_iter().map(Cast::upcast).collect();
        parts.extend(
            self.item_sorter
                .borrow()
                .iter()
                .map(|sorter| sorter.clone().upcast()),
        );
        parts.extend([
            self.filter_model.clone().upcast(),
            self.sort_model.clone().upcast(),
            self.selection.clone().upcast(),
        ]);
        parts
    }

    /// The folders that expand in place in the details view.
    pub(crate) fn tree(&self) -> &FolderTree {
        &self.tree
    }

    /// Whether the model shows the items of `store` now.
    pub(crate) fn shows_store(&self, store: &gio::ListStore) -> bool {
        self.store
            .borrow()
            .as_ref()
            .and_then(glib::WeakRef::upgrade)
            .is_some_and(|shown| shown == *store)
    }

    /// Shows another tab's items, with no folder expanded and, unless the
    /// store is the one shown, no group collapsed: Windows keeps groups
    /// collapsed only while the folder stays open.
    pub(crate) fn set_store(&self, store: Option<&gio::ListStore>) {
        let shown = self.store.borrow().as_ref().and_then(glib::WeakRef::upgrade);
        if shown.as_ref() != store {
            self.collapsed.borrow_mut().clear();
            self.store.replace(store.map(ObjectExt::downgrade));
        }
        self.tree.collapse_all();
        let watched = self
            .hidden_watch
            .borrow()
            .as_ref()
            .and_then(|(store, _)| store.upgrade());
        if watched.as_ref() != store {
            self.watch_hidden(store);
        }
        self.filter_model.set_model(store);
    }

    /// Follows whether `store` holds a hidden item, giving the filter model
    /// its filter when one arrives ([`needs_filter`]).
    ///
    /// Whether the new store needs the filter is settled before the filter
    /// model takes it, so its items are filtered once. The handler is
    /// connected after the filter model took the store, so it runs after
    /// the filter model's own: giving the filter while the filter model and
    /// the models over it were still taking in new items crashed GTK.
    fn watch_hidden(&self, store: Option<&gio::ListStore>) {
        if let Some((old, handler)) = self.hidden_watch.take() {
            if let Some(old) = old.upgrade() {
                old.disconnect(handler);
            }
        }
        let has_hidden = store.is_some_and(|store| any_hidden(store, 0, store.n_items()));
        self.hidden.set(has_hidden);
        let needed = needs_filter(&self.filter_state.borrow(), has_hidden);
        if needed != self.filter_model.filter().is_some() {
            // Let go of the old store first, so it is not filtered again
            // on its way out.
            self.filter_model.set_model(None::<&gio::ListStore>);
            self.apply_filter_need();
        }
        let Some(store) = store else { return };
        // The filter model takes the store first, so its handler runs
        // before this one.
        self.filter_model.set_model(Some(store));
        let hidden = Rc::clone(&self.hidden);
        let state = Rc::clone(&self.filter_state);
        // Weak: the filter model holds the store, which holds this handler,
        // so a strong one kept every item listed after the window closed.
        // This model holds the filter model for as long as it shows items.
        let filter_model = self.filter_model.downgrade();
        let filter = self.filter.clone();
        let handler = store.connect_items_changed(move |store, position, _, added| {
            let Some(filter_model) = filter_model.upgrade() else {
                return;
            };
            if !hidden.get() && any_hidden(store, position, added) {
                hidden.set(true);
                if needs_filter(&state.borrow(), true) {
                    filter_model.set_filter(Some(&filter));
                }
            } else if hidden.get() && store.n_items() == 0 {
                // Emptied to list another folder in the same tab.
                hidden.set(false);
                if !needs_filter(&state.borrow(), false) {
                    filter_model.set_filter(None::<&gtk::Filter>);
                }
            }
        });
        self.hidden_watch.replace(Some((store.downgrade(), handler)));
    }

    /// Gives the items the filter before hidden items are added to
    /// `store`, while it is the store shown, so they are never handed
    /// through even for a moment. The listing and the merge of a reload
    /// call this; the store's own handler catches the rest after the fact.
    pub(crate) fn expect_hidden_items(&self, store: &gio::ListStore) {
        let watched = self
            .hidden_watch
            .borrow()
            .as_ref()
            .and_then(|(store, _)| store.upgrade());
        if watched.as_ref() == Some(store) && !self.hidden.get() {
            self.hidden.set(true);
            self.apply_filter_need();
        }
    }

    /// Whether the items pass through a filter now.
    #[cfg(test)]
    pub(crate) fn is_filtering(&self) -> bool {
        self.filter_model.filter().is_some()
    }

    /// Gives the filter model its filter while items must be left out, and
    /// none while every item is shown.
    fn apply_filter_need(&self) {
        let needed = needs_filter(&self.filter_state.borrow(), self.hidden.get());
        if needed != self.filter_model.filter().is_some() {
            self.filter_model.set_filter(needed.then_some(&self.filter));
        }
    }

    /// Items shown (after filtering), expanded folders' contents included.
    pub(crate) fn n_items(&self) -> u32 {
        self.selection.n_items()
    }

    /// How many of `store`'s items the folder lists, searched or not: the
    /// hidden ones count only while hidden files are shown, as the Python
    /// backend lists them (`enumerate_folder(uri, showHidden)`).
    pub(crate) fn listed_count(&self, store: &gio::ListStore) -> u32 {
        let filter = self.filter_state.borrow();
        let hides_nothing = filter.shows_hidden() || (self.shows_store(store) && !self.hidden.get());
        if hides_nothing && filter.passes_every_entry() {
            return store.n_items();
        }
        let listed = store
            .iter::<FileItem>()
            .filter_map(Result::ok)
            .filter(|item| filter.lists(item.visibility()) && filter.passes_chooser(item.entry()))
            .count();
        u32::try_from(listed).unwrap_or(u32::MAX)
    }

    /// The item at a display position.
    pub(crate) fn item(&self, position: u32) -> Option<FileItem> {
        self.selection.item(position).and_downcast::<FileItem>()
    }

    /// Runs `read` with the shown items in display order. While folders
    /// may not expand they are read where the sorted list keeps them:
    /// looking 100,000 of them up one by one takes longer than most of
    /// what is done with them.
    pub(crate) fn with_shown_items<R>(&self, read: impl FnOnce(&[FileItem]) -> R) -> R {
        if self.selection.model().as_ref() == Some(self.sort_model.upcast_ref()) {
            return self.sort_model.with_items(read);
        }
        let items: Vec<FileItem> = (0..self.n_items())
            .filter_map(|position| self.item(position))
            .collect();
        read(&items)
    }

    /// The display position of the item at `uri`, if it is shown.
    pub(crate) fn position_of_uri(&self, uri: &str) -> Option<u32> {
        let position =
            self.with_shown_items(|items| items.iter().position(|item| item.entry().uri == uri))?;
        u32::try_from(position).ok()
    }

    /// The display name at a position, or `None` past the end.
    pub(crate) fn name_at(&self, position: u32) -> Option<String> {
        let item = self.item(position)?;
        Some(item.entry().name.clone())
    }

    /// Sets the search text; returns true when the shown items changed.
    pub(crate) fn set_query(&self, query: &str) -> bool {
        self.update_filter(|state| state.set_query(query))
    }

    /// Sets the search options chosen (SRCH-037, SRCH-043) and typed
    /// (SRCH-044); returns true when they changed.
    pub(crate) fn set_facets(&self, facets: SearchFacets, typed: SearchFacets) -> bool {
        self.update_filter(|state| state.set_facets(facets, typed))
    }

    /// Whether hidden items are shown.
    pub(crate) fn shows_hidden(&self) -> bool {
        self.filter_state.borrow().shows_hidden()
    }

    /// Shows or hides hidden items; returns true when that changed.
    pub(crate) fn set_show_hidden(&self, show: bool) -> bool {
        self.update_filter(|state| state.set_show_hidden(show))
    }

    /// Narrows the items as a file dialog asks (INT-032); returns true
    /// when the shown items changed.
    pub(crate) fn set_chooser_listing(&self, listing: ChooserListing) -> bool {
        self.update_filter(|state| state.set_chooser(listing))
    }

    /// Applies `update` to the filter state and, when it reports a change,
    /// filters the items again. Returns what `update` returned.
    fn update_filter(&self, update: impl FnOnce(&mut FilterState) -> bool) -> bool {
        // The borrow ends with this statement: filtering again calls the
        // filter's callback, which borrows the state too.
        let changed = update(&mut self.filter_state.borrow_mut());
        if changed {
            let was_filtering = self.filter_model.filter().is_some();
            self.apply_filter_need();
            // A filter just given has filtered the items; expanded
            // folders' contents are filtered by the same filter, so it is
            // still told when folders are expanded.
            let is_filtering = self.filter_model.filter().is_some();
            if (was_filtering && is_filtering) || self.tree.model().is_some() {
                self.filter.changed(gtk::FilterChange::Different);
            }
        }
        changed
    }

    /// Display positions of the selected items, ascending.
    ///
    /// Walks the selection's bitset once: asking it for each nth member
    /// instead searched the bitset again for every one, which with 100,000
    /// items selected took most of a second.
    pub(crate) fn selected_positions(&self) -> Vec<u32> {
        positions_in(&self.selection.selection())
    }

    /// The selected items in display order.
    ///
    /// Many parts of the window ask after each change of the selection
    /// (the status bar, the details pane, the commands), so the items are
    /// looked up once and kept until the selection or the items change.
    pub(crate) fn selected_items(&self) -> SelectedItemsRef {
        SelectedItemsRef(self.selected())
    }

    /// The selected items and their summary, looked up again only after
    /// the selection or the items changed.
    fn selected(&self) -> Rc<SelectedItems> {
        if let Some(selected) = self.selected.borrow().as_ref() {
            return Rc::clone(selected);
        }
        #[cfg(test)]
        tests::LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        let positions = self.selected_positions();
        let items: Vec<FileItem> = self.with_shown_items(|items| {
            let at = |position: u32| items.get(usize::try_from(position).ok()?).cloned();
            positions.into_iter().filter_map(at).collect()
        });
        let selected = Rc::new(SelectedItems {
            summary: SelectionSummary::of(&items),
            items,
            address_facts: OnceCell::new(),
        });
        self.selected.replace(Some(Rc::clone(&selected)));
        selected
    }

    /// The first selected position, if any.
    pub(crate) fn first_selected(&self) -> Option<u32> {
        let bitset = self.selection.selection();
        if bitset.is_empty() {
            return None;
        }
        Some(bitset.minimum())
    }

    /// Count and size of the selection.
    pub(crate) fn summary(&self) -> SelectionSummary {
        self.selected().summary
    }

    /// Selects only `position`.
    pub(crate) fn select_only(&self, position: u32) {
        self.selection.select_item(position, true);
    }

    /// Selects exactly the items at `positions`.
    pub(crate) fn select_positions(&self, positions: &[u32]) {
        let selected = gtk::Bitset::new_empty();
        for &position in positions {
            selected.add(position);
        }
        let everything = gtk::Bitset::new_range(0, self.n_items());
        self.selection.set_selection(&selected, &everything);
    }

    /// Selects every shown item.
    pub(crate) fn select_all(&self) {
        self.selection.select_all();
    }

    /// Clears the selection.
    pub(crate) fn select_none(&self) {
        self.selection.unselect_all();
    }

    /// Selects exactly the items that were not selected.
    pub(crate) fn invert_selection(&self) {
        let count = self.n_items();
        let everything = gtk::Bitset::new_range(0, count);
        let inverted = gtk::Bitset::new_range(0, count);
        inverted.subtract(&self.selection.selection());
        self.selection.set_selection(&inverted, &everything);
    }

    /// URIs of the selected items, in display order.
    pub(crate) fn selected_uris(&self) -> Vec<String> {
        self.selected_items()
            .iter()
            .map(|item| item.entry().uri.clone())
            .collect()
    }

    /// Selects exactly the items whose URIs are in `uris` (after a tab
    /// switch or a reload). URIs that are not listed are ignored.
    ///
    /// One pass over the rows with a set lookup: a whole selected folder of
    /// 20,000 photos is restored in milliseconds, not seconds.
    pub(crate) fn select_uris(&self, uris: &[String]) {
        if uris.is_empty() {
            self.select_none();
            return;
        }
        let mut wanted: HashSet<&str> = uris.iter().map(String::as_str).collect();
        let selected = gtk::Bitset::new_empty();
        self.with_shown_items(|items| {
            let mut found: HashSet<&str> = HashSet::with_capacity(wanted.len());
            for (position, item) in (0..).zip(items) {
                let uri = item.entry().uri.as_str();
                if wanted.contains(uri) {
                    selected.add(position);
                    found.insert(uri);
                }
            }
            wanted.retain(|uri| !found.contains(uri));
            if wanted.is_empty() {
                return;
            }
            // `ox-core` operations return canonical `file_uri` strings where
            // sub-delimiters such as `(` and `)` are percent-encoded, whereas
            // `Entry::uri` comes from `gio::File::uri()` with them literal.
            // Only an item with the name of one not found is worth writing
            // that way.
            let names: HashSet<Vec<u8>> = wanted.iter().map(|uri| last_name(uri)).collect();
            for (position, item) in (0..).zip(items) {
                let may_be_wanted = names.contains(&last_name(&item.entry().uri));
                if may_be_wanted && wanted.contains(item.canonical_uri()) {
                    selected.add(position);
                }
            }
        });
        let count = self.n_items();
        let everything = gtk::Bitset::new_range(0, count);
        self.selection.set_selection(&selected, &everything);
    }
}

impl Default for FolderModel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_view::item::store_of_files;
    use crate::test_support::file_entry;

    /// A model showing a tab's store of files called `names`, and the store.
    fn model_with(names: &[&str]) -> (FolderModel, gio::ListStore) {
        let store = store_of_files(names);
        let model = FolderModel::new();
        model.set_store(Some(&store));
        (model, store)
    }

    fn uri(name: &str) -> String {
        file_entry(name).uri
    }

    fn sorted_selection(model: &FolderModel) -> Vec<String> {
        let mut selected = model.selected_uris();
        selected.sort();
        selected
    }

    /// parity: NAV-014
    #[gtk::test]
    fn restoring_a_selection_selects_exactly_the_listed_uris() {
        let (model, _store) = model_with(&["a.txt", "b.txt", "c.txt"]);
        let saved = [uri("c.txt"), uri("a.txt"), uri("gone.txt"), uri("a.txt")];
        model.select_uris(&saved);
        assert_eq!(sorted_selection(&model), [uri("a.txt"), uri("c.txt")]);
    }

    #[gtk::test]
    fn restoring_an_empty_selection_clears_it() {
        let (model, _store) = model_with(&["a.txt", "b.txt"]);
        model.select_all();
        model.select_uris(&[]);
        assert!(model.selected_uris().is_empty());
    }

    #[gtk::test]
    fn select_uris_matches_canonical_uris_with_parentheses() {
        let (model, _store) = model_with(&["Notes 2.txt", "Notes 2 (2).txt"]);
        let canonical = ox_core::location::file_uri(std::path::Path::new("/tmp/ox-test/Notes 2 (2).txt"));
        assert_ne!(canonical, uri("Notes 2 (2).txt"));

        model.select_uris(&[canonical]);

        assert_eq!(model.selected_uris(), [uri("Notes 2 (2).txt")]);
    }

    #[gtk::test]
    fn the_folder_counts_hidden_items_only_while_they_are_shown() {
        let (model, store) = model_with(&["a.txt", "b.txt"]);
        let mut cache = file_entry(".cache");
        cache.is_hidden = true;
        store.append(&FileItem::new(cache));
        model.set_query("a.txt");
        assert_eq!(
            model.listed_count(&store),
            2,
            "a search does not change the count"
        );
        model.set_show_hidden(true);
        assert_eq!(model.listed_count(&store), 3);
    }

    /// GTK's filter and sort models keep their result: setting the same
    /// words or hidden flag again recomputes nothing, as app.js memoised
    /// `filtered()`, and only a real change filters again.
    ///
    /// parity: PERF-004
    #[gtk::test]
    fn the_shown_items_are_recomputed_only_when_their_inputs_change() {
        let (model, _store) = model_with(&["a.txt", "b.txt", "report.txt"]);
        model.set_query("report");
        let changes = Rc::new(std::cell::Cell::new(0));
        let counter = Rc::clone(&changes);
        model
            .sorted()
            .connect_items_changed(move |_, _, _, _| counter.set(counter.get() + 1));
        let first = model.item(0);

        assert!(!model.set_query("  Report "), "the same words");
        assert!(!model.set_show_hidden(false), "the same hidden flag");
        assert_eq!(changes.get(), 0);
        assert_eq!(model.item(0), first, "the kept rows are reused");

        assert!(model.set_query("a"));
        assert!(changes.get() > 0);
        assert_eq!(model.n_items(), 1);
    }

    #[gtk::test]
    fn a_position_past_the_end_has_no_name() {
        let (model, _store) = model_with(&["a.txt", "b.txt"]);
        assert_eq!(model.name_at(1).as_deref(), Some("b.txt"));
        assert_eq!(model.name_at(2), None);
    }

    /// While folders may not expand (the default), the selection shows the
    /// sorted items themselves, so a batch of a large folder's listing is
    /// not copied into a tree of every item; while they may, it shows the
    /// tree, and the selection survives each switch.
    ///
    /// parity: PERF-002
    #[gtk::test]
    fn the_selection_shows_a_tree_only_while_folders_may_expand() {
        let (model, store) = model_with(&["a.txt", "b.txt"]);
        let shows_sorted =
            |model: &FolderModel| model.selection().model().and_downcast::<SortedItems>().is_some();
        assert!(shows_sorted(&model));
        model.select_uris(&[uri("b.txt")]);

        model.set_expandable(true);
        assert!(model
            .selection()
            .model()
            .and_downcast::<gtk::TreeListModel>()
            .is_some());
        assert_eq!(model.selected_uris(), [uri("b.txt")]);
        store.append(&FileItem::new(file_entry("c.txt")));
        assert_eq!(model.n_items(), 3);

        model.set_expandable(false);
        assert!(shows_sorted(&model));
        assert_eq!(model.selected_uris(), [uri("b.txt")]);
        assert_eq!(model.n_items(), 3);
    }

    thread_local! {
        /// How often the model looked the selected items up.
        pub(super) static LOOKUPS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    fn lookups() -> u32 {
        LOOKUPS.with(std::cell::Cell::get)
    }

    /// The status bar, the details pane and the commands each ask for the
    /// selection after it changes; with 100,000 items selected each asking
    /// looked every item up again. Now one change costs one lookup.
    ///
    /// parity: PERF-004
    #[gtk::test]
    fn the_selected_items_are_looked_up_once_per_change() {
        let names: Vec<String> = (0..3000).map(|number| format!("file {number}.txt")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (model, store) = model_with(&names);
        model.select_all();
        let before = lookups();
        for _ in 0..5 {
            assert_eq!(model.summary().count, 3000);
            assert_eq!(model.selected_items().len(), 3000);
            assert_eq!(model.selected_uris().len(), 3000);
        }
        assert_eq!(lookups() - before, 1);
        assert!(
            std::ptr::eq(model.selected_items().as_ptr(), model.selected_items().as_ptr()),
            "readers share the items rather than copy them"
        );

        model.select_only(1);
        assert_eq!(model.summary().count, 1, "a new selection is looked up again");
        assert_eq!(model.selected_items()[0].entry().name, "file 1.txt");
        store.remove(1);
        assert_eq!(model.summary().count, 0, "so are changed items");
        assert_eq!(lookups() - before, 3);
    }

    /// The positions of a selection come from one walk over it, in order.
    #[gtk::test]
    fn selected_positions_are_ascending_and_complete() {
        let selected = gtk::Bitset::new_empty();
        selected.add_range(5, 3);
        selected.add(66_000);
        assert_eq!(positions_in(&selected), [5, 6, 7, 66_000]);
        assert!(positions_in(&gtk::Bitset::new_empty()).is_empty());
    }

    /// The items pass GTK's filter model untouched while nothing is left
    /// out, so looking them up costs no bitset search; a search, or a
    /// hidden item while hidden files are not shown, brings the filter
    /// back.
    ///
    /// parity: PERF-004
    #[gtk::test]
    fn the_items_are_filtered_only_while_something_is_left_out() {
        let (model, store) = model_with(&["a.txt", "b.txt", "report.txt"]);
        let filtering = |model: &FolderModel| model.filter_model.filter().is_some();
        assert!(!filtering(&model));
        assert_eq!(model.n_items(), 3);

        model.set_query("report");
        assert!(filtering(&model));
        assert_eq!(model.n_items(), 1);
        model.set_query("");
        assert!(!filtering(&model));
        assert_eq!(model.n_items(), 3);

        let mut cache = file_entry(".cache");
        cache.is_hidden = true;
        store.append(&FileItem::new(cache));
        assert!(filtering(&model), "a hidden item arrived");
        assert_eq!(model.n_items(), 3, "and is left out");
        model.set_show_hidden(true);
        assert!(!filtering(&model));
        assert_eq!(model.n_items(), 4);
        model.set_show_hidden(false);
        assert_eq!(model.n_items(), 3);

        let (other, _store) = model_with(&["c.txt"]);
        other.set_store(Some(&store));
        assert!(
            filtering(&other),
            "a store with hidden items is filtered when shown"
        );
        assert_eq!(other.n_items(), 3);
    }

    /// Grouping the items another way sorts them into the new groups at
    /// once. Going through no groups first showed the items sorted by name
    /// under headings of the new grouping, so each item headed a group of
    /// its own: thousands of headings, which with 100,000 items froze the
    /// window and overran the weak references one object may have.
    ///
    /// parity: VIEW-022
    #[gtk::test]
    fn grouping_another_way_never_heads_each_item_on_its_own() {
        use crate::folder_view::grid::GroupedSelection;
        use crate::folder_view::sort_roles::{SortBy, SortState};
        use ox_core::grouping::GroupBy;

        let store = gio::ListStore::new::<FileItem>();
        for number in 0..3000_i64 {
            let mut entry = file_entry(&format!(
                "f{number:04}.{}",
                ["txt", "png", "pdf"][usize::try_from(number % 3).unwrap()]
            ));
            entry.modified = Some(1_600_000_000 + number * 86_400);
            store.append(&FileItem::new(entry));
        }
        let model = FolderModel::new();
        model.attach_column_sorter(&column_sorter(SortColumn::Name).upcast());
        model.set_store(Some(&store));
        let sort = SortState {
            by: SortBy::Column(SortColumn::Name),
            direction: SortDirection::Ascending,
        };
        model.set_grouping(Grouping::of(GroupBy::Modified, sort));
        let grouped = GroupedSelection::new(
            model.selection(),
            model.group_titles(),
            model.collapsed_groups(),
            1,
        );
        let most = Rc::new(std::cell::Cell::new(0));
        let seen = Rc::clone(&most);
        grouped.connect_items_changed(move |grouped, _, _, _| {
            let groups = grouped.layout().map_or(0, |layout| layout.groups().len());
            seen.set(seen.get().max(groups));
        });

        model.set_grouping(Grouping::of(GroupBy::Type, sort));
        assert_eq!(grouped.layout().map(|layout| layout.groups().len()), Some(3));
        assert!(most.get() <= 30, "{} groups were headed at once", most.get());
        assert_eq!(model.n_items(), 3000);
    }

    /// parity: NAV-014
    #[gtk::test]
    fn a_whole_selected_folder_is_restored() {
        let names: Vec<String> = (0..2000).map(|number| format!("photo {number}.jpg")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (model, _store) = model_with(&names);
        let everything: Vec<String> = names.iter().map(|name| uri(name)).collect();
        model.select_uris(&everything);
        assert_eq!(model.summary().count, 2000);
    }
}
