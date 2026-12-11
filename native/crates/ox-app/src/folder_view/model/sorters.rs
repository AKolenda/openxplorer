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
/// not, the active column's direction, a further sort key (VIEW-019) and
/// groups (VIEW-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SortOptions {
    pub(super) folders_first: bool,
    pub(super) folder_shortcuts_with_folders: bool,
    pub(super) column_direction: SortDirection,
    pub(super) role: Option<(SortRole, SortDirection)>,
    pub(super) grouping: Option<(Grouping, GroupClocks)>,
}

impl Default for SortOptions {
    fn default() -> Self {
        Self {
            folders_first: true,
            folder_shortcuts_with_folders: false,
            column_direction: SortDirection::Ascending,
            role: None,
            grouping: None,
        }
    }
}

impl SortOptions {
    /// The active sort direction: the further sort key's while one is
    /// chosen, else the details column's.
    pub(super) fn direction(&self) -> SortDirection {
        self.role
            .map_or(self.column_direction, |(_, direction)| direction)
    }
}

/// Shared with the sorters' callbacks, which GTK calls with no access to
/// the model.
pub(super) type SharedOptions = Rc<Cell<SortOptions>>;

/// Separates folders from files while folders-first is on: folders before
/// files when sorting ascending, and files before folders when sorting
/// descending, matching Windows 11 File Explorer.
fn compare_folders(a: &FileItem, b: &FileItem, options: &SortOptions) -> Ordering {
    if !options.folders_first {
        return Ordering::Equal;
    }
    let order = sorts_as_folder(b.entry(), options.folder_shortcuts_with_folders)
        .cmp(&sorts_as_folder(a.entry(), options.folder_shortcuts_with_folders));
    directed(order, options.direction())
}

/// Whether `entry` sorts among the folders: a folder, and a shortcut
/// to one only when `shortcuts_with_folders` is on (off matches
/// Windows 11, which sorts folder shortcuts among the files).
fn sorts_as_folder(entry: &ox_core::entry::Entry, shortcuts_with_folders: bool) -> bool {
    entry.is_dir && (shortcuts_with_folders || !entry.is_shortcut())
}

/// Compares two items in full: folders separated from files (folders first
/// ascending, files first descending, as in Windows 11), then a further
/// sort key while one is chosen, else `column_sorter`, then names in the
/// active sort direction as a tie-break.
///
/// Doing every step in one `CustomSorter` ensures a sort or direction
/// change triggers a single sort pass instead of several.
pub(super) fn item_sorter(options: &SharedOptions, column_sorter: gtk::Sorter) -> gtk::CustomSorter {
    let options = Rc::clone(options);
    gtk::CustomSorter::new(move |a, b| {
        let options = options.get();
        let direction = options.direction();
        let (item_a, item_b) = (as_item(a), as_item(b));
        let folder_order = compare_folders(item_a, item_b, &options);
        if folder_order != Ordering::Equal {
            return folder_order.into();
        }
        if let Some((role, role_direction)) = options.role {
            let role_order = role.compare(item_a, item_b);
            if role_order != Ordering::Equal {
                return directed(role_order, role_direction).into();
            }
        } else {
            let column_order = column_sorter.compare(a, b);
            if column_order != gtk::Ordering::Equal {
                return column_order;
            }
        }
        let name_order = sorting::compare_names(item_a.sort_name(), item_b.sort_name());
        directed(name_order, direction).into()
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
        let options = SortOptions::default();
        let folder = FileItem::new(crate::test_support::folder_entry("Reports"));
        let mut link = crate::test_support::folder_entry("Projects - Shortcut");
        link.is_symlink = true;
        let shortcut = FileItem::new(link);
        let file = FileItem::new(file_entry("agenda.txt"));

        assert_eq!(compare_folders(&folder, &shortcut, &options), Ordering::Less);
        assert_eq!(
            compare_folders(&shortcut, &file, &options),
            Ordering::Equal,
            "sorted with the files by name"
        );
    }

    #[gtk::test]
    fn a_folder_shortcut_sorts_with_folders_when_enabled() {
        let options = SortOptions {
            folder_shortcuts_with_folders: true,
            ..SortOptions::default()
        };
        let folder = FileItem::new(crate::test_support::folder_entry("Reports"));
        let mut link = crate::test_support::folder_entry("Projects - Shortcut");
        link.is_symlink = true;
        let shortcut = FileItem::new(link);
        let file = FileItem::new(file_entry("agenda.txt"));

        assert_eq!(compare_folders(&folder, &shortcut, &options), Ordering::Equal);
        assert_eq!(compare_folders(&shortcut, &file, &options), Ordering::Less);
        assert_eq!(compare_folders(&folder, &file, &options), Ordering::Less);

        let mixed = SortOptions {
            folders_first: false,
            folder_shortcuts_with_folders: true,
            ..SortOptions::default()
        };
        assert_eq!(compare_folders(&folder, &shortcut, &mixed), Ordering::Equal);
        assert_eq!(compare_folders(&shortcut, &file, &mixed), Ordering::Equal);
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

    /// Sorting descending places files before folders and reverses name
    /// tie-breaks, matching Windows 11 File Explorer.
    #[gtk::test]
    fn descending_sort_places_files_before_folders_and_reverses_ties() {
        let options: SharedOptions = Rc::default();
        let equal_column = gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal).upcast();
        let sorter = item_sorter(&options, equal_column);
        let folder = FileItem::new(crate::test_support::folder_entry("Alpha"));
        let file = FileItem::new(file_entry("alpha.txt"));
        let other_file = FileItem::new(file_entry("beta.txt"));

        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &folder, &file),
            gtk::Ordering::Smaller
        );
        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &file, &other_file),
            gtk::Ordering::Smaller
        );

        options.set(SortOptions {
            column_direction: SortDirection::Descending,
            ..SortOptions::default()
        });
        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &folder, &file),
            gtk::Ordering::Larger,
            "files sort before folders when descending"
        );
        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &file, &other_file),
            gtk::Ordering::Larger,
            "name tie-break reverses when descending"
        );

        options.set(SortOptions {
            column_direction: SortDirection::Ascending,
            role: Some((SortRole::Created, SortDirection::Descending)),
            ..SortOptions::default()
        });
        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &folder, &file),
            gtk::Ordering::Larger,
            "descending sort role also places files before folders"
        );

        options.set(SortOptions {
            folders_first: false,
            column_direction: SortDirection::Descending,
            ..SortOptions::default()
        });
        assert_eq!(
            gtk::prelude::SorterExt::compare(&sorter, &folder, &file),
            gtk::Ordering::Larger,
            "turning Folders first off compares alpha.txt vs Alpha by descending name"
        );
    }
}
