// SPDX-License-Identifier: AGPL-3.0-only
//! The few changes that tell the views of many.
//!
//! GTK keeps a list where it is by the item at its edge, the one with the
//! keyboard and the one a selection extends from. It finds each again after
//! a change that takes the item out and puts it back, but guesses a place
//! for one that went, as far into what came as it was into what went. A
//! single change over thousands of items therefore made the list jump, and
//! made whoever counts positions lose its item.
//!
//! So the items a view has a row for, or follows, are never inside a larger
//! change ([`FileItem::is_held`]). The changes between two of them are told
//! as one, with the items that stay put back; then each of them that goes,
//! or gives way to a changed one, is told by itself. What follows it moves
//! to the item after it, as when every change is told by itself.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::address;
use crate::folder_view::item::FileItem;

/// When a [`Step`] is taken. Each kind goes from the end to the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// First: changes no view follows an item of.
    Between,
    /// Then the held items that go or change.
    Held,
    /// Last: new items right after a held one that went, so what followed
    /// that one goes on to the item that was after it, not to a new one.
    After,
}

/// One change of the list: `removed` of the old items from `at` give way to
/// the new items at `added`.
#[derive(Debug)]
struct Step {
    at: usize,
    removed: usize,
    added: Range<usize>,
    turn: Turn,
}

impl Step {
    /// The old position after what the step takes out.
    fn end(&self) -> usize {
        self.at + self.removed
    }

    /// Whether the step replaces each item by its changed self.
    fn replaces(&self) -> bool {
        self.removed == self.added.len()
    }
}

/// The steps from the old list to the new one, in the order of the list.
#[derive(Debug, Default)]
struct Steps {
    steps: Vec<Step>,
    /// Whether the last step takes in the next change too: no held item
    /// lies between them.
    is_open: bool,
}

impl Steps {
    /// Takes in that the items of `old` at `removed` give way to the new
    /// ones at `added`: some go, some come, or each one changes.
    fn change(&mut self, old: &[FileItem], removed: Range<usize>, added: Range<usize>) {
        if removed.is_empty() && added.is_empty() {
            return;
        }
        let (at, count) = (removed.start, removed.len());
        let is_held = old[removed].iter().any(FileItem::is_held);
        let last = self.steps.last_mut();
        let turn = match last {
            Some(last) if !is_held && self.is_open => {
                last.removed = at + count - last.at;
                last.added.end = added.end;
                return;
            }
            Some(last)
                if is_held
                    && last.turn == Turn::Held
                    && last.end() == at
                    && last.replaces()
                    && count == added.len() =>
            {
                last.removed += count;
                last.added.end = added.end;
                return;
            }
            Some(last)
                if count == 0 && last.turn == Turn::Held && last.end() == at && last.added.is_empty() =>
            {
                Turn::After
            }
            _ if is_held => Turn::Held,
            _ => Turn::Between,
        };
        self.is_open = turn == Turn::Between;
        self.steps.push(Step {
            at,
            removed: count,
            added,
            turn,
        });
    }

    /// The steps in the order they are taken, each with the position it is
    /// at once the ones before it are.
    fn in_turn(self) -> Vec<(usize, usize, Range<usize>)> {
        let mut taken: Vec<(usize, usize, Range<usize>)> = Vec::with_capacity(self.steps.len());
        let mut done = vec![false; self.steps.len()];
        for turn in [Turn::Between, Turn::Held, Turn::After] {
            for (index, step) in self.steps.iter().enumerate().rev() {
                if step.turn != turn {
                    continue;
                }
                let before = self.steps[..index].iter().zip(&done);
                let (went, came) = before
                    .filter(|(_, done)| **done)
                    .fold((0, 0), |(went, came), (before, _)| {
                        (went + before.removed, came + before.added.len())
                    });
                taken.push((step.at + came - went, step.removed, step.added.clone()));
                done[index] = true;
            }
        }
        taken
    }
}

/// The changes that lead from `old` to `new`, each as the position it is
/// at, how many items it takes out there and which of `new` it puts in.
/// `gone` are the addresses of the items only `old` has. `None` when the
/// items in both are in another order.
pub(super) fn between(
    old: &[FileItem],
    new: &[FileItem],
    gone: &HashSet<*const std::ffi::c_void>,
    came: &HashSet<*const std::ffi::c_void>,
) -> Option<Vec<(usize, usize, Range<usize>)>> {
    let goes = |item: &&FileItem| gone.contains(&address(item));
    let comes = |item: &&FileItem| came.contains(&address(item));
    let by_uri: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .filter(|(_, item)| goes(item))
        .map(|(position, item)| (item.entry().uri.as_str(), position))
        .collect();
    let mut steps = Steps::default();
    let (mut at, mut at_new) = (0, 0);
    loop {
        // Everything up to the next item that stays.
        let end = at + old[at..].iter().take_while(goes).count();
        let end_new = at_new + new[at_new..].iter().take_while(comes).count();
        // An item that changed and sorts where it did gives way to its
        // changed self, apart from its neighbors that went or came.
        let changed = |from: usize, from_new: usize| {
            (from_new..end_new).find_map(|position| {
                let was = *by_uri.get(new[position].entry().uri.as_str())?;
                (from..end).contains(&was).then_some((was, position))
            })
        };
        while let Some((was, now)) = changed(at, at_new) {
            steps.change(old, at..was, at_new..at_new);
            steps.change(old, was..was, at_new..now);
            steps.change(old, was..was + 1, now..now + 1);
            (at, at_new) = (was + 1, now + 1);
        }
        steps.change(old, at..end, at_new..at_new);
        steps.change(old, end..end, at_new..end_new);
        (at, at_new) = (end, end_new);
        match (old.get(at), new.get(at_new)) {
            (None, None) => return Some(steps.in_turn()),
            (Some(stays), Some(same)) if stays == same => {
                if stays.is_held() {
                    steps.is_open = false;
                }
                (at, at_new) = (at + 1, at_new + 1);
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::file_entry;

    /// Numbers that look random and are the same in every run.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, end: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % end
        }
    }

    fn file(number: u64, size: u64) -> FileItem {
        let mut entry = file_entry(&format!("Report {number:04}.txt"));
        entry.size = Some(size);
        FileItem::new(entry)
    }

    fn addresses(items: &[FileItem], besides: &[FileItem]) -> HashSet<*const std::ffi::c_void> {
        let besides: HashSet<_> = besides.iter().map(address).collect();
        let addresses = items.iter().map(address);
        addresses.filter(|item| !besides.contains(item)).collect()
    }

    /// Where a view that keeps to the item at `kept` is after a change, as
    /// GTK moves its scroll position and its keyboard focus when the item
    /// went. A list that empties starts again at its first item.
    fn followed(kept: usize, (at, removed, added): (usize, usize, usize), len: usize) -> usize {
        if len == 0 || (len == added && removed == 0) {
            0
        } else if kept < at {
            kept
        } else if kept >= at + removed {
            kept - removed + added
        } else {
            (at + (kept - at) * added / removed).min(len - 1)
        }
    }

    /// Whatever goes, comes and changes, the steps lead to the new list,
    /// and a view that keeps to a held item is at that item after them, or
    /// at its changed self, or, when it went, at the next item that stays.
    /// No held item that stays is ever taken out, even to be put back.
    #[test]
    fn a_view_keeps_its_place_through_any_changes() {
        let mut numbers = Numbers(7);
        for round in 0..400_u64 {
            let count = 1 + numbers.below(120);
            let churn = 1 + numbers.below(9);
            let old: Vec<FileItem> = (0..count).map(|number| file(2 * number, 1)).collect();
            let (first, page) = (numbers.below(count), numbers.below(20));
            for (number, item) in (0..count).zip(&old) {
                item.set_held((first..first + page).contains(&number) || numbers.below(40) == 0);
            }
            let mut new = Vec::new();
            for (number, item) in (0..count).zip(&old) {
                match numbers.below(10) {
                    fate if fate >= churn => new.push(item.clone()),
                    fate if fate % 2 == 0 => new.push(file(2 * number, 2)),
                    _ => {}
                }
                if numbers.below(10) < churn / 2 {
                    new.push(file(2 * number + 1, 1));
                }
            }

            let (gone, came) = (addresses(&old, &new), addresses(&new, &old));
            let steps = between(&old, &new, &gone, &came).expect("the order is the same");
            let held: Vec<usize> = (0..old.len()).filter(|at| old[*at].is_held()).collect();
            let mut places = held.clone();
            let mut now = old.clone();
            for (at, removed, added) in steps {
                for item in &now[at..at + removed] {
                    assert!(
                        !item.is_held() || gone.contains(&address(item)),
                        "round {round}: a held item that stays is left alone"
                    );
                }
                let change = (at, removed, added.len());
                now.splice(at..at + removed, new[added].iter().cloned());
                for place in &mut places {
                    *place = followed(*place, change, now.len());
                }
            }
            assert_eq!(now, new, "round {round}");
            if new.is_empty() {
                continue;
            }
            for (at, place) in held.into_iter().zip(places) {
                let changed = new.iter().find(|item| item.entry().uri == old[at].entry().uri);
                let next = || {
                    let listed_before =
                        |item: &&FileItem| new.iter().any(|new| new.entry().uri == item.entry().uri);
                    old[at..].iter().find(listed_before)
                };
                let expected = changed.or_else(next).map_or_else(
                    // Nothing after it stays: the last item, or a new one
                    // that came right there.
                    || new[place].entry().uri.clone(),
                    |item| item.entry().uri.clone(),
                );
                assert_eq!(new[place].entry().uri, expected, "round {round}: from {at}");
            }
        }
    }

    /// Changes away from the rows held are told in one change on each side
    /// of them, however many there are.
    #[test]
    fn changes_away_from_the_held_rows_are_told_together() {
        let old: Vec<FileItem> = (0..1000).map(|number| file(number, 1)).collect();
        for item in &old[500..520] {
            item.set_held(true);
        }
        let new: Vec<FileItem> = old.iter().step_by(2).cloned().collect();
        let (gone, came) = (addresses(&old, &new), addresses(&new, &old));
        let steps = between(&old, &new, &gone, &came).expect("the order is the same");
        assert_eq!(steps.len(), 2 + 10, "each side, and the ten held rows that went");
        assert_eq!(steps[0].0, 521, "the end first");
        assert_eq!(steps[1], (1, 499, 1..250));
    }

    /// Items that stay but moved are not told of in steps.
    #[test]
    fn another_order_has_no_steps() {
        let old: Vec<FileItem> = (0..4).map(|number| file(number, 1)).collect();
        let new = vec![old[1].clone(), old[0].clone(), old[3].clone()];
        let (gone, came) = (addresses(&old, &new), addresses(&new, &old));
        assert!(between(&old, &new, &gone, &came).is_none());
    }
}
