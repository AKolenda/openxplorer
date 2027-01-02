// SPDX-License-Identifier: AGPL-3.0-only
//! Calculate folder sizes over many folders: every row of every tab ends
//! with what was measured, in the order sizes give it, whatever happens
//! while the run goes on.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::format::pretty_bytes;

use crate::folder_view::item::FileItem;
use crate::folder_view::sorting::SortColumn;
use crate::test_support::harness::{settle, wait_until, Fixture, TestWindow};
use crate::window::session::{PaneSide, TabId};

/// How many folders the fixture holds besides the three special ones.
const FOLDERS: usize = 60;

/// "Project 00" and on, each holding one file of a size that does not
/// follow the names, "Empty", "Linked" with a link in it, which makes its
/// total a lower bound, "Locked", which cannot be read, and a file.
fn projects() -> Fixture {
    let fixture = Fixture::empty();
    for number in 0..FOLDERS {
        let folder = fixture.path(&format!("Project {number:02}"));
        fs::create_dir(&folder).expect("a folder");
        let bytes = 1 + (number * 37) % FOLDERS * 1000;
        fs::write(folder.join("Plan.txt"), vec![b'x'; bytes]).expect("a file");
    }
    for name in ["Empty", "Linked", "Locked"] {
        fs::create_dir(fixture.path(name)).expect("a folder");
    }
    fs::write(fixture.path("Linked/Notes.txt"), b"0123456789").expect("a file");
    symlink("Notes.txt", fixture.path("Linked/Link.txt")).expect("a link");
    fixture.write("Read me.txt");
    lock(&fixture, 0o000);
    fixture
}

/// Gives "Locked" the permissions `mode`.
fn lock(fixture: &Fixture, mode: u32) {
    fs::set_permissions(fixture.path("Locked"), fs::Permissions::from_mode(mode)).expect("the folder's mode");
}

fn wait_for_the_end(test: &TestWindow) {
    let strip = test.window.size_strip();
    wait_until("the run to end", || strip.button_label() == "Dismiss");
}

/// The items of every pane of every tab.
fn stores(test: &TestWindow) -> Vec<gio::ListStore> {
    let session = test.window.imp().session.borrow();
    session.panes().map(|tab| tab.store.clone()).collect()
}

fn items(store: &gio::ListStore) -> Vec<FileItem> {
    store
        .iter::<FileItem>()
        .map(|item| item.expect("nothing changes the store now"))
        .collect()
}

/// The Size text of each folder of `store`, by name; empty for one never
/// measured.
fn sizes(store: &gio::ListStore) -> HashMap<String, String> {
    items(store)
        .iter()
        .filter(|item| item.entry().is_dir)
        .map(|item| {
            let size = item.folder_size().map(|size| size.size_text());
            (item.entry().name.clone(), size.unwrap_or_default())
        })
        .collect()
}

/// Every row says what the window measured for its folder, and none is
/// still being measured.
fn assert_rows_say_what_was_measured(test: &TestWindow, stores: &[gio::ListStore]) {
    for store in stores {
        for item in items(store).iter().filter(|item| item.entry().is_dir) {
            let measured = test.window.measured_folder_size(&item.entry().uri);
            assert_eq!(item.folder_size(), measured, "{}", item.entry().name);
            let text = measured.map(|size| size.size_text());
            assert_ne!(text.as_deref(), Some("Scanning…"), "{}", item.entry().name);
        }
    }
}

/// The names `side` lists, in order, and the text of each in Size.
fn listed(test: &TestWindow, side: PaneSide) -> Vec<(String, String)> {
    let pane = test.window.pane_on(side);
    let model = pane.model();
    let names = (0..model.n_items()).filter_map(|position| model.name_at(position));
    names
        .zip(pane.details().cell_texts(SortColumn::Size, u32::MAX))
        .collect()
}

/// `store`'s items as sorting by size, smallest first, orders them.
fn names_by_size(store: &gio::ListStore) -> Vec<String> {
    let mut items = items(store);
    items.sort_by_key(|item| {
        let entry = item.entry();
        (!entry.is_dir, item.sort_size(), entry.name.clone())
    });
    items.iter().map(|item| item.entry().name.clone()).collect()
}

/// The first tab's id.
fn first_tab(test: &TestWindow) -> TabId {
    test.window.imp().session.borrow().tabs()[0].id
}

/// With the folder in both panes of a split tab and in a tab out of
/// sight, sorted by size, every row ends with its size and in its place,
/// the partial and the failed one too, and the selection and the keyboard
/// stay on their item.
///
/// parity: PROP-026, PROP-027
#[gtk::test]
fn every_tab_and_pane_ends_with_each_folders_size_in_the_order_of_sizes() {
    let fixture = projects();
    let test = TestWindow::open(&fixture.uri());
    test.activate("sort", Some("size"));
    test.window.add_tab(&fixture.uri()).expect("a second tab");
    test.wait_for_listing("the second tab");
    test.activate("sort", Some("size"));
    test.activate("split-view", None);
    test.wait_for_listing("the pane beside");
    let kept = "Project 07";
    test.window
        .folder_pane()
        .select_and_reveal(test.position_of(kept));
    wait_until("the keyboard on the folder", || {
        test.window.folder_pane().focused_position() == Some(test.position_of(kept))
    });

    test.activate("calculate-folder-sizes", None);
    wait_for_the_end(&test);

    let stores = stores(&test);
    assert_eq!(stores.len(), 3);
    assert_rows_say_what_was_measured(&test, &stores);
    let expected = sizes(&stores[0]);
    assert_eq!(expected["Empty"], "0 bytes");
    assert_eq!(expected["Linked"], "≥ 10 bytes");
    assert_eq!(expected["Locked"], "Unavailable");
    assert_eq!(expected["Project 59"], pretty_bytes(23_001));
    for (store, side) in [(&stores[1], PaneSide::Start), (&stores[2], PaneSide::End)] {
        assert_eq!(sizes(store), expected);
        let rows = listed(&test, side);
        let names: Vec<String> = rows.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, names_by_size(store), "{side:?}");
        for (name, text) in rows.iter().filter(|(name, _)| name != "Read me.txt") {
            assert_eq!(text, &expected[name], "{side:?}, {name}");
        }
    }
    assert_eq!(test.selected_names(), [kept]);
    let position = test.position_of(kept);
    wait_until("the keyboard still on the folder", || {
        test.window.folder_pane().focused_position() == Some(position)
    });

    test.window.show_tab(first_tab(&test));
    settle();
    assert_eq!(test.names(), names_by_size(&stores[0]), "the tab out of sight");
    lock(&fixture, 0o755);
}

/// Grouped by size, every folder ends in the group of its size.
///
/// parity: PROP-026, VIEW-022
#[gtk::test]
fn folders_move_to_the_group_of_their_size() {
    let fixture = projects();
    let test = TestWindow::open(&fixture.uri());
    test.activate("group-by", Some("size"));
    let titles = test.window.folder_model().group_titles();
    let model = test.window.folder_model();
    let groups = || -> Vec<(String, String)> {
        (0..model.n_items())
            .filter_map(|position| model.item(position))
            .filter(|item| item.entry().is_dir)
            .map(|item| {
                let title = titles(&item).expect("a grouped listing");
                (title.to_string(), item.entry().name.clone())
            })
            .collect()
    };
    assert!(groups().iter().all(|(title, _)| title == "Folders"));

    test.activate("calculate-folder-sizes", None);
    wait_for_the_end(&test);

    let ended = groups();
    assert_eq!(ended.len(), FOLDERS + 3);
    let empty = ended
        .iter()
        .filter(|(title, _)| title.starts_with("Empty"))
        .map(|(_, name)| name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(empty, ["Empty", "Locked"]);
    assert!(ended.iter().all(|(title, _)| title != "Folders"));
    // Each group is in one piece.
    let mut titles: Vec<&str> = ended.iter().map(|(title, _)| title.as_str()).collect();
    titles.dedup();
    let pieces = titles.len();
    titles.sort_unstable();
    titles.dedup();
    assert_eq!(titles.len(), pieces);
    lock(&fixture, 0o755);
}

/// While the run goes on the tab goes to another folder and back, and the
/// folder is listed again with a folder gone, one new and one changed: the
/// rows there at the end say what was measured.
///
/// parity: PROP-026
#[gtk::test]
fn folders_listed_again_during_a_run_end_with_their_sizes() {
    let fixture = projects();
    let test = TestWindow::open(&fixture.uri());
    test.activate("sort", Some("size"));

    test.activate("calculate-folder-sizes", None);
    wait_until("the first size", || {
        test.window
            .measured_folder_size(&fixture.uri_of("Empty"))
            .is_some()
    });
    test.window.navigate_or_report(&fixture.uri_of("Project 01"));
    test.wait_for_listing("another folder");
    test.window.navigate_or_report(&fixture.uri());
    test.wait_for_listing("the folder again");
    fs::remove_dir_all(fixture.path("Project 02")).expect("a folder removed");
    fs::create_dir(fixture.path("Archive")).expect("a new folder");
    fixture.write("Project 03/More.txt");
    test.activate("refresh", None);
    wait_for_the_end(&test);
    wait_until("the changed listing", || {
        let names = test.names();
        names.contains(&"Archive".to_owned()) && !names.contains(&"Project 02".to_owned())
    });
    test.wait_for_listing("the folder listed again");

    let stores = stores(&test);
    assert_rows_say_what_was_measured(&test, &stores);
    assert_eq!(test.names(), names_by_size(&stores[0]));
    let sizes = sizes(&stores[0]);
    assert_eq!(sizes["Archive"], "", "never measured");
    assert_eq!(sizes["Project 59"], pretty_bytes(23_001));
    lock(&fixture, 0o755);
}

/// Cancel scan leaves no folder reading "Scanning…": what was measured
/// stays, and the rest is as if it had never been asked for.
///
/// parity: PROP-029
#[gtk::test]
fn a_cancelled_run_leaves_no_folder_being_measured() {
    let fixture = projects();
    let test = TestWindow::open(&fixture.uri());
    let mut cancelled = 0;
    for _ in 0..10 {
        test.activate("calculate-folder-sizes", None);
        let stores = stores(&test);
        let is_measuring = || sizes(&stores[0]).values().any(|size| size == "Scanning…");
        let strip = test.window.size_strip();
        // A fast run may end before this looks: then there is none to cancel.
        wait_until("a folder being measured, or the end", || {
            is_measuring() || strip.button_label() == "Dismiss"
        });
        if is_measuring() {
            test.activate("cancel-size-scan", None);
            wait_for_the_end(&test);
            assert!(strip.text().starts_with("Size scan cancelled"));
            cancelled += 1;
        }
        assert_rows_say_what_was_measured(&test, &stores);
    }
    assert!(cancelled > 0, "no run was cancelled");
    lock(&fixture, 0o755);
}

/// Sizes that do not decide the order change no item for the views: a
/// change of the items ends a selection being dragged and a rename about
/// to start. The sizes still show.
///
/// parity: PROP-026
#[gtk::test]
fn sizes_change_no_items_unless_they_decide_the_order() {
    let fixture = projects();
    let test = TestWindow::open(&fixture.uri());
    let changes = Rc::new(Cell::new(0));
    let counted = Rc::clone(&changes);
    test.window
        .folder_model()
        .selection()
        .connect_items_changed(move |_, _, _, _| counted.set(counted.get() + 1));

    test.activate("calculate-folder-sizes", None);
    wait_for_the_end(&test);

    assert_eq!(changes.get(), 0);
    assert_rows_say_what_was_measured(&test, &stores(&test));
    lock(&fixture, 0o755);
}
