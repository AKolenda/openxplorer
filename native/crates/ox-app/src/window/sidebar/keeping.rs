// SPDX-License-Identifier: AGPL-3.0-only
//! Which rows of the navigation pane stay when it is drawn again.
//!
//! Every change draws the places again: a folder expanded, a pin, a drive
//! that comes or goes. With a large folder expanded in the pane that made
//! a thousand rows and more again each time, which froze the window. Its
//! folders' rows are plain: a name, an icon and a chevron that open and
//! expand their folder. So those that show the very same entry as before
//! stay, once there are enough of them to matter; every other row, such as
//! a pin's, a drive's or a share's, is made again.

use std::collections::HashMap;

use super::entries::{RowTarget, SidebarEntry};
use crate::icons::Art;

/// Fewer rows than this are all made again: that takes a few milliseconds.
const FEWEST_KEPT: usize = 50;

/// The folder `entry` stands for, when it is one listed in a drive's or a
/// share's tree, with nothing on its row but its name, icon and chevron.
fn listed_folder(entry: &SidebarEntry) -> Option<(&str, u8)> {
    let is_plain =
        entry.icon == Art::Folder && entry.menu.is_none() && entry.eject.is_none() && !entry.pinned;
    match &entry.target {
        RowTarget::Location(uri) if is_plain && entry.level.depth() > 1 => Some((uri, entry.level.depth())),
        _ => None,
    }
}

/// The rows of `old` that stay for `new`, each with its place in both,
/// both rising: folders whose entry is the same and that have not moved
/// past each other. None when they are few.
pub(super) fn kept_rows(old: &[SidebarEntry], new: &[SidebarEntry]) -> Vec<(usize, usize)> {
    let folders = |(index, entry)| Some((listed_folder(entry)?, index));
    let places: HashMap<(&str, u8), usize> = old.iter().enumerate().filter_map(folders).collect();
    let mut next = 0;
    let kept: Vec<(usize, usize)> = new
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let was = *places.get(&listed_folder(entry)?)?;
            let stays = was >= next && old[was] == *entry;
            stays.then(|| {
                next = was + 1;
                (was, index)
            })
        })
        .collect();
    if kept.len() < FEWEST_KEPT {
        return Vec::new();
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::sidebar::entries::{RowLevel, Section};

    /// A folder listed in a tree; two names 100 apart are one place under
    /// two labels, as after a rename.
    fn folder(name: usize) -> SidebarEntry {
        SidebarEntry {
            section: Section::ThisPc,
            level: RowLevel::Grandchild,
            label: name.to_string(),
            icon: Art::Folder,
            target: RowTarget::Location(format!("file:///{}", name % 100)),
            tooltip: String::new(),
            pinned: false,
            menu: None,
            eject: None,
            expander: None,
        }
    }

    fn folders(names: impl IntoIterator<Item = usize>) -> Vec<SidebarEntry> {
        names.into_iter().map(folder).collect()
    }

    /// parity: SIDE-033, PERF-001
    #[test]
    fn unchanged_folders_stay_once_there_are_many() {
        let many = folders(0..60);
        let all: Vec<(usize, usize)> = (0..60).map(|index| (index, index)).collect();
        assert_eq!(kept_rows(&many, &many), all);
        assert_eq!(kept_rows(&folders(0..49), &folders(0..49)), [], "few");

        // The third renamed, one more after it, and the last gone.
        let changed = folders([0, 1, 102, 70].into_iter().chain(3..59));
        let expected: Vec<(usize, usize)> = [(0, 0), (1, 1)]
            .into_iter()
            .chain((3..59).map(|index| (index, index + 1)))
            .collect();
        assert_eq!(kept_rows(&many, &changed), expected);

        let mut pinned = many.clone();
        pinned[5].pinned = true;
        assert!(
            !kept_rows(&pinned, &pinned).contains(&(5, 5)),
            "only a tree's folders stay"
        );
    }

    /// Whatever moved, rows stay only for the same entry and in order.
    ///
    /// parity: SIDE-033
    #[test]
    fn rows_that_moved_past_others_are_made_again() {
        let old = folders(0..90);
        for turn in 0..90 {
            let mut new = old.clone();
            new[20..].rotate_left(turn % 70);
            new.swap(turn, 0);
            let kept = kept_rows(&old, &new);
            assert!(kept.iter().all(|(was, is)| old[*was] == new[*is]), "{turn}");
            assert!(
                kept.windows(2)
                    .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1),
                "{turn}: {kept:?}"
            );
        }
    }
}
