// SPDX-License-Identifier: AGPL-3.0-only
//! The file organizer in the window: "…" offers Organize folder… in a local
//! folder, a rule that asks suggests a run when its folder opens, and
//! neither shows once Settings' "File organizer rules" is off, as Pure
//! Windows mode sets it.

use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use ox_core::ops::organizer::{ConflictChoice, OrganizerRule, RuleAction, RuleCondition};
use ox_core::settings::PreferencesUpdate;

use super::command_bar::menu_of;
use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};

const ORGANIZE: &str = "Organize folder…";

/// Writes `name` into the fixture, last modified a day ago.
fn write_old(fixture: &Fixture, name: &str) {
    let path = fixture.path(name);
    std::fs::write(&path, name).expect("written");
    let file = std::fs::File::options().write(true).open(&path).expect("opened");
    file.set_modified(SystemTime::now() - Duration::from_secs(86_400))
        .expect("dated");
}

/// parity: ORG-001
#[gtk::test]
fn the_organizer_is_offered_and_suggested_only_where_asked_and_never_in_pure_windows_mode() {
    let fixture = Fixture::empty();
    std::fs::create_dir(fixture.path("Documents")).expect("made");
    write_old(&fixture, "report.pdf");
    write_old(&fixture, "draft.pdf.crdownload");
    let rule = OrganizerRule {
        id: "documents".into(),
        name: "Documents".into(),
        enabled: true,
        source_folder: fixture.uri(),
        match_all: true,
        conditions: vec![RuleCondition::Extension {
            extensions: "pdf, crdownload".into(),
        }],
        action: RuleAction::MoveTo {
            folder: fixture.uri_of("Documents"),
        },
        conflict: ConflictChoice::Skip,
        suggest_on_open: true,
    };
    let test = TestWindow::open_prepared(&fixture.uri(), |context| {
        context.save_organizer_rules(vec![rule]).expect("saved");
    });
    wait_for_frames(&test.window, 3);
    let offers = || {
        menu_of(&test, "See more")
            .row_labels()
            .iter()
            .any(|row| row == ORGANIZE)
    };
    let bar = test.window.organizer_bar().bar.clone();

    assert!(offers(), "{:?}", menu_of(&test, "See more").row_labels());
    wait_until("the suggestion", || bar.is_visible());
    assert_eq!(
        test.window.organizer_bar().text.text(),
        "1 file matches your organizer rules",
        "the unfinished download is not counted"
    );

    test.change_preferences(&PreferencesUpdate {
        file_organizer: Some(false),
        ..PreferencesUpdate::default()
    });

    wait_until("the suggestion to go", || !bar.is_visible());
    assert!(!offers(), "{:?}", menu_of(&test, "See more").row_labels());
    assert!(fixture.path("report.pdf").exists(), "nothing moved by itself");

    // On again, the menu offers it; Dismiss hides the bar for the folder.
    test.change_preferences(&PreferencesUpdate {
        file_organizer: Some(true),
        ..PreferencesUpdate::default()
    });
    wait_until("the suggestion again", || bar.is_visible());
    assert!(offers());
    test.activate("dismiss-organizer-suggestion", None);
    assert!(!bar.is_visible());
    crate::test_support::harness::wait_for(Duration::from_millis(300));
    assert!(!bar.is_visible(), "dismissed for this folder");
    assert!(fixture.path("report.pdf").exists());
}
