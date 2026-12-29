// SPDX-License-Identifier: AGPL-3.0-only
//! Changing the navigation pane's rows without making them all again.
//!
//! The places are drawn again for every change: a folder expanded, a pin,
//! a drive that comes or goes. With a large folder expanded in the pane
//! that is a thousand rows and more, so the rows whose entry is the same
//! as before stay as they are, one that only expanded or collapsed turns
//! its chevron, and only the others are taken out, made and put in
//! ([`kept_rows`]). A row is drawn from its entry, the pane's
//! [`RowLook`](super::row::RowLook) and whether its section is collapsed,
//! and nothing else, so a kept row is what a new one would be; a change of
//! the look makes every row again, and `collapsing.rs` updates the rows of
//! a section it collapses.

use std::collections::HashMap;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use super::entries::{RowExpander, RowTarget, SidebarEntry};
use super::{row, HiddenRow, Sidebar, HIDDEN_ROW_CLASS};
use crate::window::landing::measure_capacity;
use crate::window::widget_tree::toggle_class;

/// What a row's target is found by: the same for two equal targets.
fn key(target: &RowTarget) -> &str {
    match target {
        RowTarget::Location(uri) => uri,
        RowTarget::MountVolume(id) => id,
        RowTarget::PinDropTail => "",
        RowTarget::SavedSearch(search) => &search.folder,
        RowTarget::TagSearch(colour) => colour.key(),
        RowTarget::ToggleSection(key) => key,
    }
}

/// Whether the row of `old` can show `new`: the same entry, or one that
/// only expanded or collapsed, whose chevron turns.
fn can_show(old: &SidebarEntry, new: &SidebarEntry) -> bool {
    let turned = |(old, new): (&RowExpander, &RowExpander)| old.expanded != new.expanded;
    if !old
        .expander
        .as_ref()
        .zip(new.expander.as_ref())
        .is_some_and(turned)
    {
        return old == new;
    }
    let mut turned = new.clone();
    if let Some(expander) = &mut turned.expander {
        expander.expanded = !expander.expanded;
    }
    *old == turned
}

/// For each entry of `new`, the row of `old` that shows it already and can
/// stay, in rising order: a row that moved up or down past others is made
/// again, as are the changed ones.
fn kept_rows(old: &[SidebarEntry], new: &[SidebarEntry]) -> Vec<Option<usize>> {
    let same = |(old, new): &(&SidebarEntry, &SidebarEntry)| can_show(old, new);
    let start = old.iter().zip(new).take_while(same).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let end = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(same)
        .count();
    let old_middle = &old_rest[..old_rest.len() - end];
    let new_middle = &new_rest[..new_rest.len() - end];

    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, entry) in old_middle.iter().enumerate() {
        places.entry(key(&entry.target)).or_default().push(index);
    }
    let mut next = 0;
    let middle = new_middle.iter().map(|entry| {
        let found = places
            .get(key(&entry.target))?
            .iter()
            .copied()
            .find(|index| *index >= next && can_show(&old_middle[*index], entry))?;
        next = found + 1;
        Some(start + found)
    });
    (0..start)
        .map(Some)
        .chain(middle)
        .chain((old.len() - end..old.len()).map(Some))
        .collect()
}

/// Up to how many new rows [`insert_styled`] is quicker for.
const FEW_ROWS: usize = 16;

/// Inserts `row` into `list` so that GTK does not style every row after it
/// again, as it does after a row that shows before it has a style: the row
/// has its own by the time it shows. That takes most of the time of a pin
/// or a drive that appears above a large folder's rows.
fn insert_styled(list: &gtk::ListBox, row: &gtk::ListBoxRow, position: i32) {
    let shows = row.get_visible();
    row.set_visible(false);
    list.insert(row, position);
    // Asking for any part of its style makes GTK work it out.
    let _ = row.color();
    row.set_visible(shows);
}

/// Whether `hidden` marks the row at `index` as showing something hidden.
fn is_dimmed(hidden: &[HiddenRow], index: usize) -> bool {
    hidden.get(index).is_some_and(|row| *row != HiddenRow::Shown)
}

/// The entry of `entries` that takes the keyboard from the row of `entry`:
/// the same place in the tree, else the first row that goes there.
fn same_place(entries: &[SidebarEntry], entry: &SidebarEntry) -> Option<usize> {
    entries
        .iter()
        .position(|new| {
            new.target == entry.target && new.section == entry.section && new.level == entry.level
        })
        .or_else(|| entries.iter().position(|new| new.target == entry.target))
}

impl Sidebar {
    /// Shows `entries`, dimming the rows `hidden` marks (none past its
    /// end), and keeps the rows that can show them.
    pub(super) fn show_entries(&self, entries: Vec<SidebarEntry>, hidden: Vec<HiddenRow>) {
        let imp = self.imp();
        let list = self.list();
        let look = self.row_look();
        let same_look = imp.drawn_look.replace(Some(look)) == Some(look);
        // The row with the keyboard keeps it when it is made again, as when
        // a drive's folders arrive after it was expanded from the keyboard.
        let focused = list
            .focus_child()
            .and_downcast::<gtk::ListBoxRow>()
            .filter(WidgetExt::has_focus);
        let focused_entry = focused.as_ref().and_then(|row| self.entry_of(row));
        let kept = if same_look {
            kept_rows(&imp.entries.borrow(), &entries)
        } else {
            vec![None; entries.len()]
        };
        let made: Vec<Option<gtk::ListBoxRow>> = kept
            .iter()
            .zip(&entries)
            .map(|(kept, entry)| {
                kept.is_none()
                    .then(|| row::sidebar_row(entry, look, self.is_collapsed(entry.section)))
            })
            .collect();
        let new_rows = made.iter().flatten().count();

        // The header function reads the entries as the rows are added.
        let old_entries = imp.entries.replace(entries);
        let old_hidden = imp.hidden_rows.replace(hidden);
        // Every row before `position` is as it should be; from there on
        // come the old rows from `next_old`.
        let mut next_old = 0;
        let mut position = 0;
        for (index, (kept, made)) in kept.iter().zip(&made).enumerate() {
            if let Some(row) = made {
                if new_rows <= FEW_ROWS {
                    insert_styled(list, row, position);
                } else {
                    list.insert(row, position);
                }
                toggle_class(row, HIDDEN_ROW_CLASS, is_dimmed(&imp.hidden_rows.borrow(), index));
            } else if let Some(old) = *kept {
                self.remove_rows(position, old - next_old);
                next_old = old + 1;
                let was_dimmed = is_dimmed(&old_hidden, old);
                self.update_kept_row(index, position, &old_entries[old], was_dimmed);
            }
            position += 1;
        }
        self.remove_rows(position, old_entries.len() - next_old);
        if old_entries.len() != kept.len() || kept.contains(&None) {
            // While the rows changed, a row's index was not its entry's.
            list.invalidate_headers();
            // Another row may be under a drag now; its next movement
            // highlights where a drop goes.
            self.show_drop_spot(None);
        }
        // A row taken out still says it has the keyboard. It may not be
        // asked for its index: GTK 4.14 reads that from freed memory.
        let is_taken_out = focused.is_some_and(|row| row.parent().is_none());
        if let Some(entry) = focused_entry.filter(|_| is_taken_out) {
            let index = same_place(&imp.entries.borrow(), &entry);
            let row = index
                .and_then(|index| i32::try_from(index).ok())
                .and_then(|index| list.row_at_index(index));
            if let Some(row) = row {
                row.grab_focus();
            }
        }
        self.measure_drives();
    }

    /// Brings the kept row at `position`, which showed `old`, dimmed when
    /// it `was_dimmed`, up to its entry at `index`.
    fn update_kept_row(&self, index: usize, position: i32, old: &SidebarEntry, was_dimmed: bool) {
        let imp = self.imp();
        let dimmed = is_dimmed(&imp.hidden_rows.borrow(), index);
        let entries = imp.entries.borrow();
        let entry = &entries[index];
        let turned = entry.expander.as_ref().filter(|_| old.expander != entry.expander);
        if turned.is_none() && dimmed == was_dimmed {
            return;
        }
        let Some(row) = self.list().row_at_index(position) else {
            return;
        };
        toggle_class(&row, HIDDEN_ROW_CLASS, dimmed);
        if let Some(expander) = turned {
            row::show_expanded(&row, &entry.label, expander.expanded);
        }
    }

    /// Takes out the `count` rows from `position` on.
    fn remove_rows(&self, position: i32, count: usize) {
        for _ in 0..count {
            if let Some(row) = self.list().row_at_index(position) {
                self.list().remove(&row);
            }
        }
    }

    /// What `row` shows.
    fn entry_of(&self, row: &gtk::ListBoxRow) -> Option<SidebarEntry> {
        let index = usize::try_from(row.index()).ok()?;
        self.imp().entries.borrow().get(index).cloned()
    }

    /// Measures the drives and shares whose rows show how full they are,
    /// new rows and kept ones, and shows it once GIO has answered. An
    /// answer that comes after the rows were drawn again is left to the
    /// measuring that started then.
    fn measure_drives(&self) {
        let imp = self.imp();
        let drawing = imp.drawing.get().wrapping_add(1);
        imp.drawing.set(drawing);
        let look = self.row_look();
        let entries = imp.entries.borrow();
        for (index, entry) in entries.iter().enumerate() {
            let row = i32::try_from(index)
                .ok()
                .filter(|_| row::measured_location(entry, look).is_some())
                .and_then(|index| self.list().row_at_index(index));
            let (Some(row), Some(uri)) = (row, row::measured_location(entry, look)) else {
                continue;
            };
            let file = gio::File::for_uri(uri);
            // Held weakly until GIO answers, so measuring never keeps a
            // row that was replaced meanwhile.
            let (sidebar, row) = (self.downgrade(), row.downgrade());
            glib::spawn_future_local(async move {
                let capacity = measure_capacity(&file).await;
                let (Some(sidebar), Some(row)) = (sidebar.upgrade(), row.upgrade()) else {
                    return;
                };
                if sidebar.imp().drawing.get() == drawing {
                    row::show_capacity(&row, capacity);
                }
            });
        }
    }

    /// A pane that shows the same as this one, with every row made anew,
    /// for tests.
    #[cfg(test)]
    pub(in crate::window) fn made_anew(&self) -> Self {
        let (new, imp) = (glib::Object::new::<Self>(), self.imp());
        new.imp().collapsed.replace(imp.collapsed.borrow().clone());
        new.imp().icon_size.set(imp.icon_size.get());
        new.imp().capacity_bars.set(imp.capacity_bars.get());
        new.show_entries(imp.entries.borrow().clone(), imp.hidden_rows.borrow().clone());
        if let Some(location) = imp.location.borrow().as_deref() {
            new.select(location);
        }
        new
    }

    /// The row that takes the keyboard from one that showed `entry`, for
    /// tests.
    #[cfg(test)]
    pub(in crate::window) fn row_in_place_of(&self, entry: &SidebarEntry) -> Option<gtk::ListBoxRow> {
        let index = same_place(&self.imp().entries.borrow(), entry)?;
        self.list().row_at_index(i32::try_from(index).ok()?)
    }

    /// Whether this pane was given the same to show as `other`, for tests.
    #[cfg(test)]
    pub(in crate::window) fn is_to_show_as(&self, other: &Self) -> bool {
        let (own, other) = (self.imp(), other.imp());
        own.entries == other.entries
            && own.hidden_rows == other.hidden_rows
            && own.collapsed == other.collapsed
            && own.location == other.location
            && self.row_look() == other.obj().row_look()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::{Art, Icon};
    use crate::window::sidebar::entries::{RowLevel, Section};

    fn entry(name: u64) -> SidebarEntry {
        SidebarEntry {
            section: Section::ThisPc,
            level: RowLevel::Grandchild,
            // A place shown with two labels, as after a rename.
            label: (name % 24).to_string(),
            icon: Art::Glyph(Icon::Folder),
            target: RowTarget::Location(format!("file:///{}", name % 12)),
            tooltip: String::new(),
            pinned: false,
            menu: None,
            eject: None,
            expander: None,
        }
    }

    fn entries(names: &[u64]) -> Vec<SidebarEntry> {
        names.iter().copied().map(entry).collect()
    }

    /// parity: SIDE-033, PERF-001
    #[test]
    fn only_the_rows_that_changed_are_made_again() {
        let kept = |old: &[u64], new: &[u64]| kept_rows(&entries(old), &entries(new));
        assert_eq!(kept(&[1, 2, 3], &[1, 2, 3]), [Some(0), Some(1), Some(2)]);
        assert_eq!(kept(&[1, 2], &[1, 5, 6, 2]), [Some(0), None, None, Some(1)]);
        assert_eq!(kept(&[1, 5, 6, 2], &[1, 2]), [Some(0), Some(3)]);
        // 13 is the place of 1 under another label.
        assert_eq!(
            kept(&[1, 2, 3, 4], &[13, 2, 15, 4]),
            [None, Some(1), None, Some(3)]
        );
        assert_eq!(
            kept(&[1, 2, 3, 4], &[2, 3, 1, 4]),
            [Some(1), Some(2), None, Some(3)]
        );
        assert_eq!(kept(&[7, 7, 7], &[7, 7]), [Some(0), Some(1)]);
        assert_eq!(kept(&[], &[1]), [None]);
        assert_eq!(kept(&[1], &[]), []);
    }

    /// Whatever changed, a row is kept only for the very same entry, once,
    /// and in the order of the rows.
    ///
    /// parity: SIDE-033
    #[test]
    fn kept_rows_show_the_same_entry_in_the_same_order() {
        // A small deterministic generator (xorshift).
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        for _ in 0..2000 {
            let old: Vec<u64> = (0..next(10)).map(|_| next(24)).collect();
            let mut new = old.clone();
            for _ in 0..next(5) {
                let at = usize::try_from(next(new.len() as u64 + 1)).expect("small");
                match next(3) {
                    0 => new.insert(at, next(24)),
                    1 if at < new.len() => new[at] = next(24),
                    _ if at < new.len() => drop(new.remove(at)),
                    _ => {}
                }
            }
            let kept = kept_rows(&entries(&old), &entries(&new));
            assert_eq!(kept.len(), new.len());
            for (new, kept) in new.iter().zip(&kept) {
                assert!(kept.is_none_or(|kept| old[kept] == *new), "{old:?} {kept:?}");
            }
            let kept: Vec<usize> = kept.into_iter().flatten().collect();
            assert!(kept.is_sorted_by(|a, b| a < b), "{old:?} to {new:?}: {kept:?}");
        }
    }
}
