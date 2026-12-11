// SPDX-License-Identifier: AGPL-3.0-only
//! The sort keys beyond the details columns, and the one name the Sort menu
//! gives every key.
//!
//! Dolphin sorts by any of its item roles (`sort_by_*` in
//! `dolphinviewactionhandler.cpp`), shown as a column or not. The details
//! view sorts by its column titles ([`SortColumn`]); the further keys here
//! ([`SortRole`]) sort the folder model directly while the titles show no
//! arrow, as Dolphin's header does for a role it does not show.

use std::cmp::Ordering;

use crate::folder_view::item::FileItem;
use crate::folder_view::sorting::{SortColumn, SortDirection, SortKey};
use ox_core::i18n::gettext_static;

/// A sort key that is not a details column (VIEW-019).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortRole {
    /// When the item was created.
    Created,
    /// When the item was last opened.
    Accessed,
    /// The name's extension, `pdf` in `report.pdf`.
    Extension,
    /// The permission bits.
    Permissions,
    /// The owner's user name.
    Owner,
    /// The owning group.
    Group,
    /// Where a symbolic link points.
    LinkTarget,
    /// When a photo was taken, else when it was modified: Gallery's sort
    /// ([`photo_date`]), not offered in the Sort menu.
    Taken,
    /// How much room a drive has left: This PC's Free Space, as Windows
    /// 11 sorts its drives by it; no file has any, so it leaves the
    /// folders' order to the name. This and the next three are This PC's
    /// own, offered in its Sort menu only.
    FreeSpace,
    /// A drive's file system, such as NTFS or ext4.
    FileSystem,
    /// How full a drive is.
    PercentFull,
    /// A saved network location's address.
    NetworkLocation,
}

impl SortRole {
    /// The keys only This PC sorts by.
    pub(crate) const PLACE_ONLY: [SortRole; 4] = [
        SortRole::FreeSpace,
        SortRole::FileSystem,
        SortRole::PercentFull,
        SortRole::NetworkLocation,
    ];
}

impl SortRole {
    /// Every role, in the order the Sort menu lists them.
    pub(crate) const ALL: [SortRole; 7] = [
        SortRole::Created,
        SortRole::Accessed,
        SortRole::Extension,
        SortRole::Permissions,
        SortRole::Owner,
        SortRole::Group,
        SortRole::LinkTarget,
    ];

    /// Key used in action targets and saved view styles.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            SortRole::Created => "created",
            SortRole::Accessed => "accessed",
            SortRole::Extension => "extension",
            SortRole::Permissions => "permissions",
            SortRole::Owner => "owner",
            SortRole::Group => "group",
            SortRole::LinkTarget => "linkTarget",
            SortRole::Taken => "taken",
            SortRole::FreeSpace => "freeSpace",
            SortRole::FileSystem => "fileSystem",
            SortRole::PercentFull => "percentFull",
            SortRole::NetworkLocation => "networkLocation",
        }
    }

    /// The Sort menu's label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            SortRole::Created => gettext_static("Date created"),
            SortRole::Accessed => gettext_static("Date accessed"),
            SortRole::Extension => gettext_static("File extension"),
            SortRole::Permissions => gettext_static("Permissions"),
            SortRole::Owner => gettext_static("Owner"),
            SortRole::Group => gettext_static("User group"),
            SortRole::LinkTarget => gettext_static("Link destination"),
            SortRole::Taken => gettext_static("Date taken"),
            SortRole::FreeSpace => gettext_static("Free Space"),
            SortRole::FileSystem => gettext_static("File System"),
            SortRole::PercentFull => gettext_static("Percent Full"),
            SortRole::NetworkLocation => gettext_static("Network Location"),
        }
    }

    /// Compares two items by this role, ascending; unknown values first.
    pub(crate) fn compare(self, a: &FileItem, b: &FileItem) -> Ordering {
        let (a, b) = (a.entry(), b.entry());
        let text = |value: Option<&str>| value.map(SortKey::new);
        let natural = |a: Option<SortKey>, b: Option<SortKey>| match (a, b) {
            (Some(a), Some(b)) => a.natural_cmp(&b),
            (a, b) => a.is_some().cmp(&b.is_some()),
        };
        match self {
            SortRole::Created => a.meta.created.cmp(&b.meta.created),
            SortRole::Accessed => accessed_date(a).cmp(&accessed_date(b)),
            SortRole::Extension => natural(
                text(extension(&a.name, a.is_dir)),
                text(extension(&b.name, b.is_dir)),
            ),
            SortRole::Permissions => a.meta.permissions.cmp(&b.meta.permissions),
            SortRole::Owner => natural(text(a.meta.owner.as_deref()), text(b.meta.owner.as_deref())),
            SortRole::Group => natural(text(a.meta.group.as_deref()), text(b.meta.group.as_deref())),
            SortRole::LinkTarget => natural(
                text(a.meta.link_target.as_deref()),
                text(b.meta.link_target.as_deref()),
            ),
            SortRole::Taken => photo_date(a).cmp(&photo_date(b)),
            SortRole::FreeSpace
            | SortRole::FileSystem
            | SortRole::PercentFull
            | SortRole::NetworkLocation => Ordering::Equal,
        }
    }
}

/// 最近使用视图用“最近使用时间”作为访问时间，普通目录则回退到文件系统的访问时间。
pub(crate) fn accessed_date(entry: &ox_core::entry::Entry) -> Option<i64> {
    entry.meta.recent_used.or(entry.meta.accessed)
}

/// The date Gallery files a photo under: when it was taken, from its
/// EXIF, else when it was last modified.
pub(crate) fn photo_date(entry: &ox_core::entry::Entry) -> Option<i64> {
    let taken = entry.meta.taken.and_then(|seconds| i64::try_from(seconds).ok());
    taken.or(entry.modified)
}

/// The extension of a file called `name`; folders and names without a dot
/// past their first character have none.
pub(crate) fn extension(name: &str, is_dir: bool) -> Option<&str> {
    if is_dir {
        return None;
    }
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then_some(extension)
}

/// Any key the Sort menu offers: a details column or a further role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortBy {
    /// A details column, sorted by its title.
    Column(SortColumn),
    /// A key without a column.
    Role(SortRole),
}

impl SortBy {
    /// Key used in action targets and saved view styles.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            SortBy::Column(column) => column.as_str(),
            SortBy::Role(role) => role.as_str(),
        }
    }

    /// The key for an action target or a saved style.
    pub(crate) fn from_key(key: &str) -> Option<SortBy> {
        if let Some(column) = SortColumn::from_key(key) {
            return Some(SortBy::Column(column));
        }
        SortRole::ALL
            .into_iter()
            .chain([SortRole::Taken])
            .chain(SortRole::PLACE_ONLY)
            .find(|role| role.as_str() == key)
            .map(SortBy::Role)
    }
}

/// A sort key and the way it sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SortState {
    /// The key.
    pub by: SortBy,
    /// Which way it sorts.
    pub direction: SortDirection,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::file_entry;

    fn item_owned_by(name: &str, owner: Option<&str>, created: Option<i64>) -> FileItem {
        let mut entry = file_entry(name);
        entry.meta.owner = owner.map(str::to_owned);
        entry.meta.created = created;
        FileItem::new(entry)
    }

    /// The further keys compare their values, unknown values first, and
    /// every key round-trips through its name.
    ///
    /// parity: VIEW-019
    #[gtk::test]
    fn further_sort_keys_compare_their_values() {
        let ada = item_owned_by("b.txt", Some("ada"), Some(20));
        let bob = item_owned_by("a.PDF", Some("bob"), Some(10));
        let nobody = item_owned_by("c", None, None);
        assert_eq!(SortRole::Owner.compare(&ada, &bob), Ordering::Less);
        assert_eq!(SortRole::Owner.compare(&nobody, &ada), Ordering::Less);
        assert_eq!(SortRole::Created.compare(&ada, &bob), Ordering::Greater);
        assert_eq!(
            SortRole::Extension.compare(&bob, &ada),
            Ordering::Less,
            "pdf before txt"
        );
        assert_eq!(extension(".bashrc", false), None);
        for role in SortRole::ALL {
            let canonical = SortColumn::from_key(role.as_str()).map_or(SortBy::Role(role), SortBy::Column);
            assert_eq!(SortBy::from_key(role.as_str()), Some(canonical));
        }
        assert_eq!(SortBy::from_key("size"), Some(SortBy::Column(SortColumn::Size)));
    }
}
