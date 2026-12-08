// SPDX-License-Identifier: AGPL-3.0-only
//! Analyze disk usage…: the app's own analyzer window, its list and
//! treemap, and where the menus offer it.

use std::fs;

use gtk::prelude::*;

use super::command_bar::menu_of;
use crate::disk_usage::DiskUsageWindow;
use crate::test_support::harness::{settle, wait_until, Fixture, TestWindow};
use crate::window::menu_popover::MenuAction;
use crate::window::window_action::WindowAction;

/// A folder of a holiday's videos and a note, with sizes that order them.
fn holiday_fixture() -> Fixture {
    let fixture = Fixture::empty();
    fs::create_dir_all(fixture.path("Videos/Trips")).expect("fixture folders");
    fs::write(fixture.path("Videos/Trips/beach.mp4"), vec![0; 60_000]).expect("fixture file");
    fs::write(fixture.path("Videos/intro.mp4"), vec![0; 20_000]).expect("fixture file");
    fs::write(fixture.path("notes.txt"), vec![0; 5_000]).expect("fixture file");
    fixture
}

/// The analyzer window showing `uri`, once its scan finished.
fn analyzer_of(uri: &str) -> DiskUsageWindow {
    wait_until("the analyzer window", || {
        !DiskUsageWindow::open_windows().is_empty()
    });
    let analyzer = DiskUsageWindow::open_windows().pop().expect("an analyzer window");
    wait_until("the scan of the folder", || !analyzer.is_scanning());
    assert!(
        analyzer.status_text().is_empty(),
        "{uri}: {}",
        analyzer.status_text()
    );
    analyzer
}

/// The analyzer opens at 920 × 620, lists the folder biggest first beside
/// its treemap, and the treemap's clicks select the item under the
/// pointer and open a folder, which the list follows; Up goes back.
///
/// parity: PROP-039
#[gtk::test]
fn the_treemap_selects_and_opens_what_is_under_the_pointer() {
    let fixture = holiday_fixture();
    let test = TestWindow::open(&fixture.uri());

    test.activate("analyze-disk-usage-of", Some(&fixture.uri()));
    let analyzer = analyzer_of(&fixture.uri());

    assert_eq!(analyzer.default_size(), (920, 620));
    assert_eq!(analyzer.row_names(), ["Videos", "notes.txt"]);
    let total = format!("{} · 5 items", ox_core::format::short_size(85_000));
    assert_eq!(analyzer.total_text(), total);
    let treemap = analyzer.treemap();
    wait_until("the treemap's tiles", || !treemap.tiles().is_empty());
    let videos = treemap
        .tiles()
        .into_iter()
        .find(|tile| tile.path == [0])
        .expect("Videos has a tile");
    // Inside the folder's padding, the folder itself is under the pointer.
    let (x, y) = (videos.rect.x + 1.0, videos.rect.y + 1.0);
    assert_eq!(treemap.path_at(x, y), Some(vec![0]));

    treemap.press(gtk::gdk::BUTTON_PRIMARY, 1, x, y);
    settle();
    assert_eq!(analyzer.selected_row(), Some(0), "the list selects Videos");

    treemap.press(gtk::gdk::BUTTON_PRIMARY, 2, x, y);
    settle();
    assert_eq!(analyzer.shown_path(), [0]);
    assert_eq!(analyzer.row_names(), ["Trips", "intro.mp4"]);
    assert_eq!(analyzer.title().as_deref(), Some("Disk usage of Videos"));

    analyzer.go_up();
    assert!(analyzer.shown_path().is_empty());
    assert_eq!(analyzer.row_names(), ["Videos", "notes.txt"]);
    analyzer.close();
}

/// The list's Enter opens a folder in the treemap too, and the deepest
/// tile under the pointer is the file itself.
///
/// parity: PROP-039
#[gtk::test]
fn opening_a_folder_in_the_list_shows_its_treemap() {
    let fixture = holiday_fixture();
    let test = TestWindow::open(&fixture.uri());
    test.activate("analyze-disk-usage-of", Some(&fixture.uri()));
    let analyzer = analyzer_of(&fixture.uri());

    analyzer.open_path(&[0, 0]);
    settle();

    assert_eq!(analyzer.shown_path(), [0, 0]);
    assert_eq!(analyzer.row_names(), ["beach.mp4"]);
    let treemap = analyzer.treemap();
    wait_until("the treemap's tiles", || {
        treemap
            .tiles()
            .iter()
            .map(|tile| tile.path.clone())
            .collect::<Vec<_>>()
            == [vec![0]]
    });
    let beach = treemap.tiles()[0].rect;
    let centre = (beach.x + beach.width / 2.0, beach.y + beach.height / 2.0);
    assert_eq!(treemap.path_at(centre.0, centre.1), Some(vec![0]));
    analyzer.close();
}

/// "…" offers Analyze disk usage… in a folder, and Settings' switch, which
/// Pure Windows mode turns off, takes it out of the menus and stops its
/// action, as Windows 11 File Explorer has no analyzer.
///
/// parity: PROP-039, CMD-041
#[gtk::test]
fn the_setting_takes_analyze_disk_usage_out_of_the_menus() {
    let fixture = holiday_fixture();
    let test = TestWindow::open(&fixture.uri());
    let offered = |test: &TestWindow| {
        menu_of(test, "See more")
            .items()
            .iter()
            .any(|item| item.action == MenuAction::Window(WindowAction::AnalyzeDiskUsage))
    };
    assert!(offered(&test), "on by default");
    assert!(test.window.offers_disk_usage(&fixture.uri_of("Videos")));

    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        disk_usage_analyzer: Some(false),
        ..ox_core::settings::PreferencesUpdate::default()
    });

    assert!(!offered(&test));
    assert!(!test.window.offers_disk_usage(&fixture.uri_of("Videos")));
    let before = DiskUsageWindow::open_windows().len();
    test.activate("analyze-disk-usage", None);
    settle();
    assert_eq!(DiskUsageWindow::open_windows().len(), before, "no window opens");
}
