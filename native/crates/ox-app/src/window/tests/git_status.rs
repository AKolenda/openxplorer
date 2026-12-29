// SPDX-License-Identifier: AGPL-3.0-only
//! Git status in a folder of a Git repository: the Details view's column
//! and the status bar's branch, and `git` never run while Settings has it
//! off.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::group_by::headings;
use crate::folder_view::sorting::{SortColumn, SortDirection, SortOrder};
use crate::test_support::harness::{settle, wait_for, wait_until, Fixture, TestWindow};
use crate::window::folder_pane::FolderPane;

/// Runs `git` with `arguments` in `folder`, as a fixture's author would.
fn git(folder: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=Demo", "-c", "user.email=demo@example.invalid"])
        .args(["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(arguments)
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {arguments:?}");
}

/// A repository with one edited file, one new file and one unchanged
/// file, or `None` where `git` is not installed.
fn repository() -> Option<Fixture> {
    Command::new("git").arg("--version").output().ok()?;
    let fixture = Fixture::empty();
    let root = fixture.root();
    git(root, &["init", "-q"]);
    for name in ["Edited.txt", "Unchanged.txt"] {
        fs::write(root.join(name), "first").expect("a file");
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "First"]);
    fs::write(root.join("Edited.txt"), "second").expect("an edit");
    fs::write(root.join("New.txt"), "new").expect("a new file");
    Some(fixture)
}

/// The Git status column's text for each listed name.
fn git_cells(test: &TestWindow) -> Vec<(String, String)> {
    let details = test.window.folder_pane().details();
    test.names()
        .into_iter()
        .zip(details.cell_texts(SortColumn::GitStatus, 100))
        .collect()
}

#[gtk::test]
fn a_repository_shows_each_items_status_and_its_branch() {
    let Some(fixture) = repository() else { return };
    let test = TestWindow::open(&fixture.uri());
    let details = test.window.folder_pane().details();
    wait_until("the Git status column", || details.shows_git_status_column());

    let cells = git_cells(&test);
    let status_of = |name: &str| {
        cells
            .iter()
            .find(|(shown, _)| shown == name)
            .map(|(_, status)| status.as_str())
    };
    assert_eq!(status_of("Edited.txt"), Some("Modified"));
    assert_eq!(status_of("New.txt"), Some("Untracked"));
    assert_eq!(status_of("Unchanged.txt"), Some(""));
    assert_eq!(
        test.window.status_bar().git_branch_text().as_deref(),
        Some("main")
    );
}

#[gtk::test]
fn git_never_runs_while_settings_has_git_status_off() {
    let Some(fixture) = repository() else { return };
    let test = TestWindow::open(&fixture.uri());
    let details = test.window.folder_pane().details();
    wait_until("the Git status column", || details.shows_git_status_column());

    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        show_git_status: Some(false),
        ..Default::default()
    });
    assert!(!details.shows_git_status_column());
    assert_eq!(test.window.status_bar().git_branch_text(), None);
    // A read that had already begun may still start git.
    wait_until("the reads under way to end", || {
        let before = ox_core::git::runs();
        wait_for(Duration::from_millis(300));
        ox_core::git::runs() == before
    });
    let runs = ox_core::git::runs();
    test.activate("refresh", None);
    test.wait_for_listing("the folder listed again");
    settle();
    fs::write(fixture.root().join("Another.txt"), "x").expect("a change the watch sees");
    wait_until("the new file", || {
        test.names().iter().any(|name| name == "Another.txt")
    });
    settle();
    assert_eq!(ox_core::git::runs(), runs, "git ran while Git status was off");
    assert!(!details.shows_git_status_column());

    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        show_git_status: Some(true),
        ..Default::default()
    });
    wait_until("the Git status column again", || {
        details.shows_git_status_column()
    });
}

/// A repository of `count` new files, or `None` where `git` is not
/// installed.
fn new_files(count: usize) -> Option<Fixture> {
    Command::new("git").arg("--version").output().ok()?;
    let fixture = Fixture::with_files(count);
    git(fixture.root(), &["init", "-q"]);
    Some(fixture)
}

fn show_git_status(test: &TestWindow, on: bool) {
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        show_git_status: Some(on),
        ..Default::default()
    });
}

/// Keeps each change `pane`'s sorted items report from now on: its
/// position, and how many items it took out and put in.
fn changes_of(pane: &FolderPane) -> Rc<RefCell<Vec<(u32, u32, u32)>>> {
    let changes: Rc<RefCell<Vec<_>>> = Rc::default();
    let kept = Rc::clone(&changes);
    pane.model()
        .sorted()
        .connect_items_changed(move |_, position, removed, added| {
            kept.borrow_mut().push((position, removed, added));
        });
    changes
}

/// How many of the rows `pane` has drawn say `status`, and how many it
/// has drawn.
fn drawn_rows(pane: &FolderPane, status: &str) -> (usize, usize) {
    let rows = pane.details().bound_row_descriptions();
    let saying = rows
        .iter()
        .filter(|(_, description)| description.contains(status));
    (saying.count(), rows.len())
}

/// Every file of a folder may get a status at once. The views are not told
/// of each: that took a pass over all items for every one of them, and
/// held the window for seconds. In another order they are told nothing,
/// and the rows drawn still say the new status.
#[gtk::test]
fn a_status_for_every_item_leaves_the_rows_alone() {
    let Some(fixture) = new_files(60) else { return };
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    wait_until("the Git status column", || {
        pane.details().shows_git_status_column()
    });
    show_git_status(&test, false);
    settle();
    let names = test.names();
    assert!(test.window.select_named(&names[30]));
    let changes = changes_of(pane);

    show_git_status(&test, true);
    wait_until("the statuses drawn", || {
        let (untracked, drawn) = drawn_rows(pane, "Untracked");
        drawn > 0 && untracked == drawn
    });

    assert_eq!(*changes.borrow(), [], "the views are told of no change");
    assert!(git_cells(&test).iter().all(|(_, status)| status == "Untracked"));
    assert_eq!(test.names(), names);
    assert_eq!(test.selected_names(), [names[30].clone()]);
}

/// While the items are sorted or grouped by Git status, new statuses put
/// them in their new order and groups in one change, not one for each
/// item, and what is selected stays selected.
#[gtk::test]
fn items_sorted_by_git_status_follow_it_together() {
    let Some(fixture) = new_files(40) else { return };
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    let details = pane.details();
    wait_until("the Git status column", || details.shows_git_status_column());
    details.sort_by(SortOrder {
        column: SortColumn::GitStatus,
        direction: SortDirection::Ascending,
    });
    test.activate("group-by", Some("sort"));
    assert_eq!(headings(&test), ["Untracked (40)"]);
    let names = test.names();
    assert!(test.window.select_named(&names[2]));

    // Staging changes only what Git says of the files.
    git(fixture.root(), &["add", &names[0], &names[2]]);
    test.activate("refresh", None);
    // "Added" is grouped before "Untracked".
    wait_until("the staged files first", || {
        test.names()[..2] == [names[0].clone(), names[2].clone()]
    });
    assert_eq!(headings(&test), ["Added (2)", "Untracked (38)"]);
    let sorted = test.names();
    assert_eq!(sorted[2], names[1]);
    assert_eq!(sorted[3..], names[3..]);
    assert_eq!(test.selected_names(), [names[2].clone()]);

    // The same order, but every item in another group. Git read the files,
    // so the refresh may list them anew with a later date of access: a few
    // changes more, whatever the number of files.
    let changes = changes_of(pane);
    git(fixture.root(), &["add", "."]);
    test.activate("refresh", None);
    wait_until("the other files staged", || {
        git_cells(&test).iter().all(|(_, status)| status == "Added")
    });
    assert_eq!(headings(&test), ["Added (40)"]);
    assert!(changes.borrow().len() < 10, "{:?}", changes.borrow());
    assert_eq!(test.names(), names);
    assert_eq!(test.selected_names(), [names[2].clone()]);
}

/// A tab out of sight keeps its rows: a status that comes meanwhile shows
/// in them too, without the folder being listed again.
#[gtk::test]
fn a_tab_out_of_sight_gets_its_status() {
    let Some(fixture) = new_files(20) else { return };
    let elsewhere = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let first = test.window.folder_pane().clone();
    wait_until("the statuses drawn", || {
        let (untracked, drawn) = drawn_rows(&first, "Untracked");
        drawn > 0 && untracked == drawn
    });
    let active = test.window.imp().session.borrow().active_id();
    let tab = active.expect("the repository's tab");
    test.window.add_tab(&elsewhere.uri()).expect("a local folder");
    test.wait_for_listing("the other tab");
    settle();
    assert_ne!(*test.window.folder_pane(), first, "each tab has its pane");

    git(fixture.root(), &["add", "."]);
    test.window.read_git_status(tab);
    wait_until("the new statuses drawn", || {
        let (added, drawn) = drawn_rows(&first, "Added");
        drawn > 0 && added == drawn
    });
}
