// SPDX-License-Identifier: AGPL-3.0-only
//! Many scattered changes to the folder shown, made at once, leave the view
//! as the same changes made one by one do.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::Entry;

use crate::folder_view::item::FileItem;
use crate::folder_view::reconcile;
use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};

/// Files in the folder, whose every second one changes.
const FILES: usize = 400;

/// How the changes are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    OneByOne,
    AtOnce,
}

/// What becomes of every second file.
#[derive(Debug, Clone, Copy)]
enum Change {
    Deleted,
    Grown,
    Renamed,
}

/// What the view shows.
#[derive(Debug, PartialEq)]
struct Shown {
    names: Vec<String>,
    /// The rows on screen: the item and how far from the view's top.
    on_screen: Vec<(String, i32)>,
    selected: Vec<String>,
    /// The item with the keyboard.
    focused: Option<String>,
}

fn name_at(test: &TestWindow, position: u32) -> Option<String> {
    Some(test.window.folder_model().item(position)?.entry().name.clone())
}

fn shown(test: &TestWindow) -> Shown {
    let pane = test.window.folder_pane();
    let view = pane.view_widget();
    let rows = pane.owners().shown_items(&view);
    let focus = gtk::prelude::GtkWindowExt::focus(&test.window);
    let focused = rows.iter().find(|(_, row)| {
        focus
            .as_ref()
            .is_some_and(|focus| focus == row || focus.is_ancestor(row) || row.is_ancestor(focus))
    });
    let focused = focused.and_then(|(position, _)| name_at(test, *position));
    let mut on_screen: Vec<(String, i32)> = rows
        .iter()
        .filter_map(|(position, row)| {
            let bounds = row.compute_bounds(&view)?;
            #[expect(clippy::cast_possible_truncation, reason = "a screen is small")]
            let top = bounds.y() as i32;
            let is_seen = top + 1 >= 0 && top < view.height();
            is_seen
                .then(|| name_at(test, *position))
                .flatten()
                .map(|name| (name, top))
        })
        .collect();
    on_screen.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    Shown {
        names: test.names(),
        on_screen,
        selected: test.selected_names(),
        focused,
    }
}

/// The listing after `change` to every second of `items`.
fn changed(items: &[FileItem], change: Change) -> Vec<Entry> {
    let entries = items.iter().enumerate().filter_map(|(index, item)| {
        let mut entry = item.entry().clone();
        if index % 2 == 0 {
            return Some(entry);
        }
        match change {
            Change::Deleted => return None,
            Change::Grown => entry.size = Some(entry.size.unwrap_or_default() + 5000),
            Change::Renamed => {
                let name = format!("Trip {}", entry.name);
                call(&mut entry, name);
            }
        }
        Some(entry)
    });
    entries.collect()
}

/// Opens the folder in `view`, grouped or not, scrolls into it, changes
/// every second file and tells what shows, and in how many changes the view
/// was told.
fn outcome(fixture: &Fixture, view: &str, group: Option<&str>, change: Change, made: Made) -> (Shown, u32) {
    let test = TestWindow::open(&fixture.uri());
    test.activate("view", Some(view));
    if let Some(group) = group {
        test.activate("group-by", Some(group));
    }
    let pane = test.window.folder_pane();
    let model = pane.model();
    wait_for_frames(&test.window, 5);
    let middle = u32::try_from(FILES / 2).expect("a position");
    model.select_only(middle);
    pane.focus_view();
    pane.reveal(middle);
    wait_until("the item to be reached", || {
        pane.owners()
            .widget_at(middle)
            .is_some_and(|cell| cell.is_mapped())
    });
    wait_for_frames(&test.window, 5);

    let id = test.window.imp().session.borrow().active_id();
    let store = test.window.tab_store(id.expect("a tab")).expect("a store");
    let items: Vec<FileItem> = store
        .iter::<FileItem>()
        .map(|item| item.expect("an item"))
        .collect();
    let entries = changed(&items, change);
    let told = Rc::new(Cell::new(0));
    let count = Rc::clone(&told);
    let handler = model
        .selection()
        .connect_items_changed(move |_, _, _, _| count.set(count.get() + 1));
    match made {
        Made::OneByOne => test
            .window
            .change_model(|| reconcile::update_in_place(&store, entries)),
        Made::AtOnce => test.window.update_shown_rows(&store, entries),
    }
    model.selection().disconnect(handler);
    wait_for_frames(&test.window, 5);
    (shown(&test), told.get())
}

/// The rows on screen, the keyboard and the selection are where the same
/// changes made one by one leave them, in each view, in far fewer changes.
fn assert_as_one_by_one(view: &str, group: Option<&str>, changes: &[Change]) {
    let fixture = Fixture::with_files(FILES);
    for change in changes.iter().copied() {
        let (expected, one_by_one) = outcome(&fixture, view, group, change, Made::OneByOne);
        let (found, at_once) = outcome(&fixture, view, group, change, Made::AtOnce);
        let what = format!("{view}, grouped by {group:?}, {change:?}");
        assert!(expected.focused.is_some(), "{what}: an item has the keyboard");
        assert!(expected.on_screen.len() > 4, "{what}: rows are on screen");
        assert_eq!(found, expected, "{what}");
        assert!(at_once < one_by_one, "{what}: {at_once} of {one_by_one} changes");
    }
}

/// parity: VIEW-055, PERF-006
#[gtk::test]
fn many_changes_at_once_leave_details_as_one_by_one() {
    assert_as_one_by_one(
        "details",
        None,
        &[Change::Deleted, Change::Grown, Change::Renamed],
    );
}

/// parity: VIEW-055, PERF-006, VIEW-022
#[gtk::test]
fn many_changes_at_once_leave_grouped_details_as_one_by_one() {
    assert_as_one_by_one("details", Some("size"), &[Change::Deleted]);
}

/// parity: VIEW-055, PERF-006
#[gtk::test]
fn many_changes_at_once_leave_icons_as_one_by_one() {
    assert_as_one_by_one("large", None, &[Change::Deleted]);
}

/// parity: VIEW-055, PERF-006, VIEW-022
#[gtk::test]
fn many_changes_at_once_leave_grouped_tiles_as_one_by_one() {
    assert_as_one_by_one("tiles", Some("size"), &[Change::Deleted]);
}

/// parity: VIEW-055, PERF-006
#[gtk::test]
fn many_changes_at_once_leave_the_list_as_one_by_one() {
    assert_as_one_by_one("list", None, &[Change::Grown]);
}

/// Random numbers that are the same in every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).expect("31 bits fit") % limit
    }
}

fn active_store(test: &TestWindow) -> gtk::gio::ListStore {
    let id = test.window.imp().session.borrow().active_id();
    test.window.tab_store(id.expect("a tab")).expect("a store")
}

/// Gives `entry` another name.
fn call(entry: &mut Entry, name: String) {
    let folder = entry.uri.rsplit_once('/').expect("a file in a folder").0;
    entry.uri = format!("{folder}/{}", name.replace(' ', "%20"));
    entry.name = name;
}

/// `entries` after some of them, few or many, went, grew or were renamed
/// and others came, some of them hidden.
fn after_some_changes(entries: &[Entry], numbers: &mut Numbers, step: usize) -> Vec<Entry> {
    let share = [2, 30, 60, 90][numbers.below(4)];
    let mut next = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if numbers.below(100) >= share {
            next.push(entry.clone());
            continue;
        }
        let mut entry = entry.clone();
        match numbers.below(5) {
            0 => continue,
            1 => call(&mut entry, format!("moved {step}-{index}")),
            2 => {
                next.push(entry.clone());
                let name = format!("{}new {step}-{index}", [".", ""][numbers.below(2)]);
                entry.is_hidden = name.starts_with('.');
                call(&mut entry, name);
            }
            _ => entry.size = Some(u64::try_from(numbers.below(200_000)).expect("a size")),
        }
        next.push(entry);
    }
    next
}

/// After any changes in a row, sorted, grouped and filtered in any way, the
/// folder shows what listing it anew shows, and selects what the same
/// changes made one by one leave selected. An item with the keyboard keeps
/// it while it stays.
///
/// parity: VIEW-055, PERF-006
#[gtk::test]
fn any_changes_in_a_row_show_what_a_new_listing_shows() {
    let fixture = Fixture::with_files(FILES);
    let [at_once, one_by_one, anew] = [(); 3].map(|()| TestWindow::open(&fixture.uri()));
    let all = [&at_once, &one_by_one, &anew];
    let mut numbers = Numbers(3);
    let mut entries: Vec<Entry> = active_store(&at_once)
        .iter::<FileItem>()
        .map(|item| item.expect("an item").entry().clone())
        .collect();
    // How many changes each view was told of.
    let told = [&at_once, &one_by_one].map(|test| {
        let told = Rc::new(Cell::new(0));
        let count = Rc::clone(&told);
        let selection = test.window.folder_model().selection().clone();
        selection.connect_items_changed(move |_, _, _, _| count.set(count.get() + 1));
        told
    });
    for step in 0..12 {
        match numbers.below(6) {
            0 => {
                let sort = ["name", "size", "modified"][numbers.below(3)];
                for test in all {
                    test.activate("sort", Some(sort));
                }
            }
            1 => {
                let group = ["none", "size", "name"][numbers.below(3)];
                for test in all {
                    test.activate("group-by", Some(group));
                }
            }
            2 => {
                let view = ["details", "large", "list", "tiles"][numbers.below(4)];
                for test in all {
                    test.activate("view", Some(view));
                }
            }
            _ => {}
        }
        let count = at_once.window.folder_model().n_items();
        if count > 0 {
            let selected = numbers.below(usize::try_from(count).expect("a count"));
            let selected = u32::try_from(selected).expect("a position");
            for test in [&at_once, &one_by_one] {
                test.window.folder_model().select_only(selected);
                test.window.folder_pane().focus_view();
                test.window.folder_pane().reveal(selected);
            }
        }
        wait_for_frames(&at_once.window, 2);
        let before = shown(&at_once);

        entries = after_some_changes(&entries, &mut numbers, step);
        at_once
            .window
            .update_shown_rows(&active_store(&at_once), entries.clone());
        let store = active_store(&one_by_one);
        one_by_one
            .window
            .change_model(|| reconcile::update_in_place(&store, entries.clone()));
        let items: Vec<FileItem> = entries.iter().cloned().map(FileItem::new).collect();
        let store = active_store(&anew);
        anew.window.change_model(|| {
            store.remove_all();
            store.extend_from_slice(&items);
        });
        wait_for_frames(&at_once.window, 2);

        assert_eq!(at_once.names(), anew.names(), "step {step}: what is listed");
        assert_eq!(
            at_once.selected_names(),
            one_by_one.selected_names(),
            "step {step}: what is selected"
        );
        let after = shown(&at_once);
        let stays = before
            .focused
            .filter(|name| before.selected.contains(name) && after.selected.contains(name));
        if let Some(name) = stays {
            assert_eq!(after.focused, Some(name), "step {step}: what has the keyboard");
        }
    }
    // As many, had no step changed enough at once.
    let [at_once, one_by_one] = told.map(|told| told.get());
    assert!(
        at_once < one_by_one,
        "some changes were told together: {at_once} of {one_by_one}"
    );
}
