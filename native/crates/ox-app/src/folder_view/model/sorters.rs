// SPDX-License-Identifier: AGPL-3.0-only
//! The sorters of the folder model: folders first, a further sort key
//! (VIEW-019), the details column, names as the tie-break, and the groups
//! (VIEW-022) the items are sorted into first.

use std::cell::Cell;
use std::cmp::Ordering;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::folder_view::groups::{self, GroupClocks, Grouping};
use crate::folder_view::item::FileItem;
use crate::folder_view::sort_roles::SortRole;
use crate::folder_view::sorting::{self, SortColumn, SortDirection};

/// The item a folder model hands to its filter or sorters.
pub(super) fn as_item(object: &glib::Object) -> &FileItem {
    object
        .downcast_ref::<FileItem>()
        .expect("folder models hold FileItems")
}

/// Compares two items by one column, without folders-first or tie-breaks.
/// Sizes that are not known, and folders never measured, count as 0, as
/// in app.js.
pub(super) fn compare_column(column: SortColumn, a: &FileItem, b: &FileItem) -> Ordering {
    match column {
        SortColumn::Name => a.sort_name().key.natural_cmp(b.sort_name().key),
        SortColumn::Modified => a.entry().modified.cmp(&b.entry().modified),
        SortColumn::FolderPath => a.folder_path().key.natural_cmp(&b.folder_path().key),
        SortColumn::OriginalLocation => {
            let (a, b) = (a.original_location(), b.original_location());
            a.key.natural_cmp(&b.key)
        }
        SortColumn::Deleted => a.entry().trash_deletion_date.cmp(&b.entry().trash_deletion_date),
        SortColumn::Type => a.type_sort_key().natural_cmp(b.type_sort_key()),
        SortColumn::Size => a.sort_size().cmp(&b.sort_size()),
        SortColumn::Created => SortRole::Created.compare(a, b),
        SortColumn::Extension => SortRole::Extension.compare(a, b),
        SortColumn::Owner => SortRole::Owner.compare(a, b),
        SortColumn::Permissions => SortRole::Permissions.compare(a, b),
        // Clean items first, then from ignored to conflicted.
        SortColumn::GitStatus => a.git_status().cmp(&b.git_status()),
        // By the colours in their order, untagged items first.
        SortColumn::Tags => tag_sort_key(a).cmp(&tag_sort_key(b)),
    }
}

/// What the Tags column sorts by: the colours of the item in their order,
/// so items with the first colour come together.
fn tag_sort_key(item: &FileItem) -> Vec<ox_core::tags::TagColour> {
    item.entry()
        .meta
        .colour_tags
        .map(|colours| colours.iter().collect())
        .unwrap_or_default()
}

/// The sorter a details column uses; the column view applies the
/// direction.
pub(crate) fn column_sorter(column: SortColumn) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| {
        let order = compare_column(column, as_item(a), as_item(b));
        order.into()
    })
}

/// How the model sorts beyond the details view's column: folders first or
/// not, a further sort key (VIEW-019) and groups (VIEW-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SortOptions {
    pub(super) folders_first: bool,
    pub(super) folder_shortcuts_with_folders: bool,
    pub(super) role: Option<(SortRole, SortDirection)>,
    pub(super) grouping: Option<(Grouping, GroupClocks)>,
}

impl Default for SortOptions {
    fn default() -> Self {
        Self {
            folders_first: true,
            folder_shortcuts_with_folders: false,
            role: None,
            grouping: None,
        }
    }
}

/// Shared with the sorters' callbacks, which GTK calls with no access to
/// the model.
pub(super) type SharedOptions = Rc<Cell<SortOptions>>;

/// Sorts folders before files, whichever way the column sorts, while
/// folders come first.
pub(super) fn folders_first(options: &SharedOptions) -> gtk::CustomSorter {
    let options = Rc::clone(options);
    gtk::CustomSorter::new(move |a, b| {
        let options = options.get();
        let (a, b) = (as_item(a).entry(), as_item(b).entry());
        let folders = if options.folders_first {
            sorts_as_folder(b, options.folder_shortcuts_with_folders)
                .cmp(&sorts_as_folder(a, options.folder_shortcuts_with_folders))
        } else {
            Ordering::Equal
        };
        folders.into()
    })
}

/// Whether `entry` sorts among the folders: a folder, and a shortcut
/// to one only when `shortcuts_with_folders` is on (off matches
/// Windows 11, which sorts folder shortcuts among the files).
fn sorts_as_folder(entry: &ox_core::entry::Entry, shortcuts_with_folders: bool) -> bool {
    entry.is_dir && (shortcuts_with_folders || !entry.is_shortcut())
}

/// Sorts by the further key while one is chosen; the column view is then
/// unsorted.
pub(super) fn role_sorter(options: &SharedOptions) -> gtk::CustomSorter {
    let options = Rc::clone(options);
    gtk::CustomSorter::new(move |a, b| {
        let Some((role, direction)) = options.get().role else {
            return gtk::Ordering::Equal;
        };
        let order = role.compare(as_item(a), as_item(b));
        directed(order, direction).into()
    })
}

/// Sorts the items into their groups, in the groups' order.
pub(super) fn group_sorter(options: &SharedOptions) -> gtk::CustomSorter {
    let options = Rc::clone(options);
    gtk::CustomSorter::new(move |a, b| {
        let Some((grouping, clocks)) = options.get().grouping else {
            return gtk::Ordering::Equal;
        };
        let a = groups::group_in(grouping, as_item(a), &clocks);
        let b = groups::group_in(grouping, as_item(b), &clocks);
        groups::compare_groups(grouping, &a, &b).into()
    })
}

/// `order` for an ascending sort, reversed for a descending one.
fn directed(order: Ordering, direction: SortDirection) -> Ordering {
    match direction {
        SortDirection::Ascending => order,
        SortDirection::Descending => order.reverse(),
    }
}

/// Breaks ties by name, always ascending.
pub(super) fn names_ascending() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| {
        let order = sorting::compare_names(as_item(a).sort_name(), as_item(b).sort_name());
        order.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::file_entry;

    /// A shortcut to a folder sorts among the files, as in Windows 11; a
    /// folder sorts first.
    ///
    /// parity: VIEW-074
    #[gtk::test]
    fn a_folder_shortcut_sorts_among_the_files() {
        let options: SharedOptions = Rc::default();
        let sorter = folders_first(&options);
        let folder = FileItem::new(crate::test_support::folder_entry("Reports"));
        let mut link = crate::test_support::folder_entry("Projects - Shortcut");
        link.is_symlink = true;
        let shortcut = FileItem::new(link);
        let file = FileItem::new(file_entry("agenda.txt"));

        let order = |a: &FileItem, b: &FileItem| gtk::prelude::SorterExt::compare(&sorter, a, b);
        assert_eq!(order(&folder, &shortcut), gtk::Ordering::Smaller);
        assert_eq!(
            order(&shortcut, &file),
            gtk::Ordering::Equal,
            "sorted with the files by name"
        );
    }

    #[gtk::test]
    fn a_folder_shortcut_sorts_with_folders_when_enabled() {
        let options: SharedOptions = Rc::new(Cell::new(SortOptions {
            folder_shortcuts_with_folders: true,
            ..SortOptions::default()
        }));
        let sorter = folders_first(&options);
        let folder = FileItem::new(crate::test_support::folder_entry("Reports"));
        let mut link = crate::test_support::folder_entry("Projects - Shortcut");
        link.is_symlink = true;
        let shortcut = FileItem::new(link);
        let file = FileItem::new(file_entry("agenda.txt"));

        let order = |a: &FileItem, b: &FileItem| gtk::prelude::SorterExt::compare(&sorter, a, b);
        assert_eq!(order(&folder, &shortcut), gtk::Ordering::Equal);
        assert_eq!(order(&shortcut, &file), gtk::Ordering::Smaller);
        assert_eq!(order(&folder, &file), gtk::Ordering::Smaller);

        options.set(SortOptions {
            folders_first: false,
            folder_shortcuts_with_folders: true,
            ..SortOptions::default()
        });
        assert_eq!(order(&folder, &shortcut), gtk::Ordering::Equal);
        assert_eq!(order(&shortcut, &file), gtk::Ordering::Equal);
    }

    /// Sizes sort by value; folders never measured and files of unknown
    /// size count as 0.
    ///
    /// parity: VIEW-015
    #[gtk::test]
    fn unmeasured_folders_and_unknown_sizes_sort_as_nothing() {
        let mut big = file_entry("big.bin");
        big.size = Some(10);
        let big = FileItem::new(big);
        let folder = FileItem::new(crate::test_support::folder_entry("Photos"));
        let unknown = FileItem::new(file_entry("unknown.bin"));
        assert_eq!(compare_column(SortColumn::Size, &folder, &big), Ordering::Less);
        assert_eq!(compare_column(SortColumn::Size, &unknown, &big), Ordering::Less);
        assert_eq!(
            compare_column(SortColumn::Size, &folder, &unknown),
            Ordering::Equal
        );
    }
}
