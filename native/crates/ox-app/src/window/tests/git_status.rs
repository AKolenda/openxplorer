// SPDX-License-Identifier: AGPL-3.0-only
//! Git status in a folder of a Git repository: the Details view's column
//! and the status bar's branch, and `git` never run while Settings has it
//! off.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::folder_view::sorting::SortColumn;
use crate::test_support::harness::{settle, wait_for, wait_until, Fixture, TestWindow};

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
