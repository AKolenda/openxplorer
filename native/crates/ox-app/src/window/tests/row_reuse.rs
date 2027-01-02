// SPDX-License-Identifier: AGPL-3.0-only
//! Rows that are kept for the next folder's items (`folder_view/row_reuse.rs`)
//! show those items and nothing of the ones before.

use std::fs;

use gtk::prelude::*;

use crate::folder_view::row_reuse::RowModel;
use crate::test_support::harness::{shown_texts, wait_for_frames, wait_until, Fixture, TestWindow};

/// How many items each folder holds: fewer than a screen shows, about as
/// many, and more than GTK builds rows for.
const FOLDERS: [usize; 6] = [0, 2, 17, 60, 230, 400];

/// How often the folder, the view or something else changes.
const STEPS: u32 = 50;

/// Where the numbers start: one of the few whose [`STEPS`] steps show, in
/// each of the six views, three folders or more, one of them with more
/// items than GTK builds rows for, and use every sort and group, and
/// select, refresh and hurry three times each.
const SEED: u64 = 23_251;

/// Numbers that look random and are the same in every run.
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

/// Fills each folder with files whose names and sizes no other shares, and
/// folders among them.
fn fill(fixture: &Fixture) {
    for (folder, count) in FOLDERS.iter().enumerate() {
        fs::create_dir(fixture.path(&format!("folder {folder}"))).expect("a folder");
        for item in 0..*count {
            let path = fixture.path(&format!("folder {folder}/{folder}-item {item}"));
            if item % 7 == 3 {
                fs::create_dir(path).expect("a folder in it");
            } else {
                let size = 1024 * (folder * 1000 + item + 1);
                let file = fs::File::create(path.with_extension(["txt", "png", "zip"][item % 3]));
                file.and_then(|file| file.set_len(u64::try_from(size).expect("a small size")))
                    .expect("a file");
            }
        }
    }
}

/// Every row or tile on hand shows the item the folder lists at its
/// position, once, and is lit up only while that is selected.
fn check_rows(test: &TestWindow, step: &str) {
    let pane = test.window.folder_pane();
    let model = pane.model();
    let owners = pane.owners();
    let shown = owners.shown_items(&pane.view_widget());
    assert_eq!(shown.is_empty(), model.n_items() == 0, "{step}: rows are shown");
    for (position, row) in shown {
        let item = model
            .item(position)
            .unwrap_or_else(|| panic!("{step}: a row for item {position}, which there is not"));
        let texts: Vec<String> = shown_texts(&row).into_iter().map(|(_, text)| text).collect();
        let name = owners.shown_name(&item);
        assert!(
            texts.contains(&name),
            "{step}: row {position} is {name}: {texts:?}"
        );
        let entry = item.entry();
        if let Some(size) = texts.iter().find(|text| text.ends_with(" KB")) {
            let kilobytes: String = size.chars().filter(char::is_ascii_digit).collect();
            assert_eq!(
                kilobytes.parse::<u64>().ok().map(|size| size * 1024),
                Some(entry.size.unwrap_or_default()),
                "{step}: the size of {name}"
            );
        }
        let widget = owners.widget_at(position).expect("it has a cell");
        let lit = std::iter::successors(Some(widget), WidgetExt::parent)
            .any(|widget| widget.state_flags().contains(gtk::StateFlags::SELECTED));
        assert_eq!(
            lit,
            model.selection().is_selected(position),
            "{step}: {name} is lit up while selected"
        );
    }
}

/// Going from folder to folder, in every view, sorted, grouped, selected
/// and refreshed in between, never leaves a row showing another item than
/// the folder lists there.
///
/// parity: PERF-001
#[gtk::test]
fn rows_kept_for_the_next_folder_show_its_items() {
    let fixture = Fixture::empty();
    fill(&fixture);
    let uri = |folder: usize| fixture.uri_of(&format!("folder {folder}"));
    let test = TestWindow::open(&uri(2));
    let mut numbers = Numbers(SEED);
    for step in 0..STEPS {
        let pick = numbers.below(12);
        let what = match pick {
            0..=5 => {
                let folder = numbers.below(FOLDERS.len());
                test.window.navigate(&uri(folder)).expect("a folder");
                format!("folder {folder}")
            }
            6 => {
                let view = ["details", "large", "list", "tiles", "content", "small"][numbers.below(6)];
                test.activate("view", Some(view));
                format!("view {view}")
            }
            7 => {
                let count = usize::try_from(test.window.folder_model().n_items()).expect("a count");
                if count > 0 {
                    let at = u32::try_from(numbers.below(count)).expect("a position");
                    test.window.folder_model().select_only(at);
                    test.window.folder_pane().focus_view();
                    test.window.folder_pane().reveal(at);
                }
                "selected".to_owned()
            }
            8 => {
                let sort = ["name", "size", "type", "modified"][numbers.below(4)];
                test.activate("sort", Some(sort));
                format!("sort {sort}")
            }
            9 => {
                let group = ["none", "type", "name"][numbers.below(3)];
                test.activate("group-by", Some(group));
                format!("group {group}")
            }
            10 => {
                // Another folder before the last one's rows are drawn.
                for _ in 0..3 {
                    let folder = numbers.below(FOLDERS.len());
                    test.window.navigate(&uri(folder)).expect("a folder");
                    wait_for_frames(&test.window, u32::try_from(numbers.below(2)).expect("0 or 1"));
                }
                "folders in a hurry".to_owned()
            }
            _ => {
                test.activate("refresh", None);
                "refresh".to_owned()
            }
        };
        wait_until("the listing", || !test.window.is_loading());
        wait_for_frames(&test.window, 3);
        check_rows(&test, &format!("step {step}, {what}"));
    }
}

/// A window closed before it has drawn the folder it just opened leaves its
/// frame clock alone once its rows go: GDK has dropped their handler by then,
/// and `GLib` complains of one that is not there, which ends a test.
#[gtk::test]
fn a_window_closed_before_its_first_rows_are_drawn_goes_quietly() {
    let (none, many) = (Fixture::empty(), Fixture::with_files(300));
    let test = TestWindow::open(&none.uri());
    test.activate("view", Some("details"));
    wait_for_frames(&test.window, 3);
    let view = test.window.folder_pane().details().column_view().clone();
    let rows = view.model().and_downcast::<RowModel>().expect("its row model");

    test.window.navigate(&many.uri()).expect("a folder");
    let context = gtk::glib::MainContext::default();
    let started = std::time::Instant::now();
    while !rows.waits_for_a_frame() {
        assert!(started.elapsed().as_secs() < 30, "the folder was not listed");
        context.iteration(true);
    }

    test.window.destroy();

    assert!(!rows.waits_for_a_frame());
    drop((view, rows, test));
    crate::test_support::harness::settle();
}
