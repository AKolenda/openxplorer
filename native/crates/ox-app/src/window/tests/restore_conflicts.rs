// SPDX-License-Identifier: AGPL-3.0-only
//! Restore from the Recycle Bin onto a name taken again in the original
//! folder, as Windows 11 asks it: the progress window's "Replace or Skip
//! Files" question, under "Moving 1 item to <folder>", never the
//! 1.x app's "Operation result" dialog, which is gone (OPS-041, OPS-026,
//! OPS-028, OPS-023). Undo of a delete asks the same (OPS-029). Every file is a
//! fictional one of the fixture, in the test run's private Recycle Bin.

use std::fs;
use std::path::Path;
use std::time::Duration;

use gtk::gio;
use gtk::prelude::*;
use ox_core::location::TRASH_URI;
use ox_core::ops::{delete_from_recycle_bin, list_recycle_bin};
use ox_core::settings::PreferencesUpdate;
use ox_core::transfer::Cancellation;

use super::file_ops_support::{dialog_over, failure_question, require_private_trash, select_names};
use super::name_conflicts::{button, question_window, texts};
use crate::test_support::harness::{
    capture, capture_dialog, captured_themes, wait_for, wait_until, Fixture, TestWindow, ThemeGuard,
};

/// What a fixture file holds; the file trashed and restored.
const TRASHED: &[u8] = b"Synthetic test data\n";
/// What the newer file of the same name holds.
const NEWER: &[u8] = b"A newer fictional file\n";

/// Moves `path` to the Trash, as another file manager would.
fn trash(path: &Path) {
    gio::File::for_path(path)
        .trash(None::<&gio::Cancellable>)
        .expect("the private Trash takes the file");
}

/// Writes each of `names` into the fixture, trashes it, and writes a newer
/// file under its name; then opens the Recycle Bin listing them.
fn trash_and_take_names(fixture: &Fixture, names: &[&str]) -> TestWindow {
    for name in names {
        fixture.write(name);
        trash(&fixture.path(name));
        fs::write(fixture.path(name), NEWER).expect("the newer file is written");
    }
    let test = TestWindow::open(TRASH_URI);
    wait_until("the trashed files to be listed", || {
        let shown = test.names();
        names.iter().all(|name| shown.contains(&(*name).to_owned()))
    });
    test
}

/// What Tab focuses in the question `window`, from no focus, `presses`
/// times: each focused widget, or the button it is in.
fn focus_after_tabs(window: &impl IsA<gtk::Window>, presses: usize) -> Vec<gtk::Widget> {
    let window = window.upcast_ref::<gtk::Window>();
    GtkWindowExt::set_focus(window, None::<&gtk::Widget>);
    (0..presses)
        .map(|_| {
            window.child_focus(gtk::DirectionType::TabForward);
            let focused = GtkWindowExt::focus(window).expect("Tab focuses a widget");
            focused.ancestor(gtk::Button::static_type()).unwrap_or(focused)
        })
        .collect()
}

/// Deletes the Recycle Bin items that came from `fixture`, so the next
/// pass finds only its own.
fn forget_trashed_items_of(fixture: &Fixture) {
    let context = gtk::glib::MainContext::default();
    let items = context
        .block_on(list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin");
    let uris: Vec<String> = items
        .into_iter()
        .filter(|item| {
            item.original_path
                .as_ref()
                .is_some_and(|path| path.starts_with(fixture.root()))
        })
        .map(|item| item.uri)
        .collect();
    context
        .block_on(delete_from_recycle_bin(
            &uris,
            &ox_core::ops::OperationContext::default(),
        ))
        .expect("the test's own items are deleted");
}

/// Waits for the action to end, then checks that nothing was said over
/// the browsing window.
fn ends_without_a_report(test: &TestWindow) {
    wait_until("the action to end", || test.context.progress_window().is_none());
    wait_for(Duration::from_millis(300));
    assert!(dialog_over(test).is_none(), "nothing is said afterwards");
}

/// Restore onto a taken name asks in the progress window, as a move
/// into the original folder; Skip leaves the item in the Recycle Bin and
/// says nothing; Restore again and Replace puts it back in place.
///
/// parity: OPS-041, OPS-026, OPS-028
#[gtk::test]
fn restoring_onto_a_taken_name_asks_replace_or_skip_files() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Quarterly report.txt";
    let test = trash_and_take_names(&fixture, &[name]);
    select_names(&test, &[name]);

    test.activate("restore", None);
    let window = question_window(&test);
    let shown = texts(&window);

    assert!(
        shown.contains(&"Moving 1 item to Example projects".to_owned()),
        "{shown:?}"
    );
    assert!(
        shown.contains(&format!("The destination already has a file named \"{name}\"")),
        "{shown:?}"
    );
    for row in [
        "Replace the file in the destination",
        "Skip this file",
        "Compare info for both files",
    ] {
        let row = button(&window, row);
        assert!(row.is_focusable() && row.can_focus(), "keyboard reachable");
    }
    assert!(
        dialog_over(&test).is_none(),
        "nothing is asked over the browsing window"
    );
    // Tab goes to the destination's link first, then down the answers.
    let order = focus_after_tabs(&window, 4);
    assert!(order[0].has_css_class("link"), "{order:?}");
    let answers = [
        "Replace the file in the destination",
        "Skip this file",
        "Compare info for both files",
    ]
    .map(|text| button(&window, text).upcast::<gtk::Widget>());
    assert_eq!(order[1..], answers);

    button(&window, "Skip this file").emit_clicked();
    ends_without_a_report(&test);
    assert_eq!(fs::read(fixture.path(name)).unwrap(), NEWER);
    test.window.refresh();
    wait_until("the skipped item to be listed still", || {
        !test.window.is_loading() && test.names().contains(&name.to_owned())
    });

    select_names(&test, &[name]);
    let trashed_at = fs::metadata(fixture.path(name)).unwrap().modified().unwrap();
    let restored_uri = test.window.folder_model().selected_uris()[0].clone();
    test.activate("restore", None);
    let window = question_window(&test);
    button(&window, "Replace the file in the destination").emit_clicked();
    ends_without_a_report(&test);
    // The restored file is in its place, with its own date, and has left
    // the Recycle Bin; the file it replaced is the one there now.
    assert_eq!(fs::read(fixture.path(name)).unwrap(), TRASHED);
    let modified = fs::metadata(fixture.path(name)).unwrap().modified().unwrap();
    assert!(modified <= trashed_at, "the restored file keeps its older date");
    assert!(
        !gio::File::for_uri(&restored_uri).query_exists(None::<&gio::Cancellable>),
        "the restored item left the Recycle Bin"
    );
    let left = gtk::glib::MainContext::default()
        .block_on(list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin")
        .into_iter()
        .filter(|item| item.original_path.as_deref() == Some(fixture.path(name).as_path()))
        .collect::<Vec<_>>();
    assert_eq!(left.len(), 1, "only the replaced file: {left:?}");
    let (replaced, _) = gio::File::for_uri(&left[0].uri)
        .load_contents(None::<&gio::Cancellable>)
        .expect("the replaced file is readable in the Recycle Bin");
    assert_eq!(replaced.as_ref(), NEWER, "the file it replaced");
    test.window.refresh();
    wait_until("the listing to show only the replaced file", || {
        !test.window.is_loading() && test.names().iter().filter(|shown| *shown == name).count() == 1
    });
    forget_trashed_items_of(&fixture);
}

/// Two Recycle Bin items deleted from the same place, restored together:
/// the second finds its name taken by the first and asks "Replace or Skip
/// Files" in the progress window, as Windows does, never the 1.x app's
/// "Operation result"; Skip leaves it in the Recycle Bin without a word.
///
/// parity: OPS-041, OPS-026, OPS-023
#[gtk::test]
fn restoring_two_items_from_the_same_place_asks_about_the_second() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Twin.txt";
    fixture.write(name);
    trash(&fixture.path(name));
    fs::write(fixture.path(name), NEWER).expect("the newer file is written");
    trash(&fixture.path(name));
    let test = TestWindow::open(TRASH_URI);
    wait_until("both trashed files to be listed", || {
        test.names().iter().filter(|shown| *shown == name).count() == 2
    });
    // Both rows read "Twin.txt"; any other item stays unselected.
    let model = test.window.folder_model();
    model.select_none();
    for position in 0..model.n_items() {
        if model.name_at(position).as_deref() == Some(name) {
            model.selection().select_item(position, false);
        }
    }
    assert_eq!(test.selected_names(), [name, name]);

    test.activate("restore", None);
    let window = question_window(&test);
    let shown = texts(&window);

    assert!(
        shown.contains(&format!("The destination already has a file named \"{name}\"")),
        "{shown:?}"
    );
    assert!(dialog_over(&test).is_none(), "nothing over the browsing window");
    // The first went back before the question, as Windows restores the
    // free names first.
    let first_back = fs::read(fixture.path(name)).expect("one of them is back");
    button(&window, "Skip this file").emit_clicked();
    ends_without_a_report(&test);
    assert_eq!(
        fs::read(fixture.path(name)).unwrap(),
        first_back,
        "the first stays restored"
    );
    wait_until("the second to stay in the Recycle Bin", || {
        recycled_from_fixture(&fixture) == 1
    });
    forget_trashed_items_of(&fixture);
}

/// Restore all items with two taken names asks once, in the plural, and
/// Replace the files in the destination puts both back.
///
/// parity: OPS-041, OPS-026, OPS-028
#[gtk::test]
fn restore_all_items_asks_once_about_every_taken_name() {
    require_private_trash();
    let fixture = Fixture::standard();
    let names = ["Budget plan.txt", "Meeting notes.txt"];
    let test = trash_and_take_names(&fixture, &names);

    test.activate("restore-all-items", None);
    let window = question_window(&test);
    let shown = texts(&window);

    assert!(
        shown.contains(&"The destination has 2 files with the same names".to_owned()),
        "{shown:?}"
    );
    button(&window, "Skip these files");
    button(&window, "Let me decide for each file");
    button(&window, "Replace the files in the destination").emit_clicked();
    ends_without_a_report(&test);
    for name in names {
        assert_eq!(fs::read(fixture.path(name)).unwrap(), TRASHED);
    }
}

/// The question, the File Conflict window and the result, in both
/// themes while pictures are taken, for review against Windows 11: one
/// taken name, then Restore all items with two. Saves `native-restore-question-*.png`,
/// `native-restore-file-conflict-*.png`, `native-restore-result-*.png`,
/// `native-restore-all-question-*.png` and
/// `native-restore-all-result-*.png` into `$OX_NATIVE_CAPTURE_DIR`.
#[gtk::test]
fn restore_conflicts_are_captured_light_and_dark() {
    require_private_trash();
    let _theme = ThemeGuard::keep();
    for &theme in captured_themes() {
        let fixture = Fixture::standard();
        let one = "Report.txt - Shortcut";
        let test = trash_and_take_names(&fixture, &[one]);
        test.activate("theme", Some(theme));
        select_names(&test, &[one]);
        test.activate("restore", None);
        let window = question_window(&test);
        capture_dialog(&window, &format!("native-restore-question-{theme}.png"));
        if theme == "light" {
            focus_after_tabs(&window, 2);
            window.set_focus_visible(true);
            capture_dialog(&window, "native-restore-question-focus-light.png");
        }
        button(&window, "Compare info for both files").emit_clicked();
        let conflicts = super::name_conflicts::conflict_window(&window);
        if std::env::var_os("OX_NATIVE_CAPTURE_DIR").is_some() {
            // The picture shows both files' details once they have loaded.
            wait_for(Duration::from_millis(1500));
        }
        capture_dialog(&conflicts, &format!("native-restore-file-conflict-{theme}.png"));
        // Closing it goes back to the question, as in Windows 11.
        conflicts.close();
        wait_until("the question again", || {
            window.conflict_window().is_none() && window.actions()[0].waits_for_a_row()
        });
        button(&window, "Replace the file in the destination").emit_clicked();
        ends_without_a_report(&test);
        test.activate("go-to", Some(&fixture.uri()));
        test.wait_for_listing("the original folder");
        select_names(&test, &[one]);
        capture(&test.window, &format!("native-restore-result-{theme}.png"));
        drop(test);
        // The replaced file is in the Recycle Bin now, and its name taken.
        forget_trashed_items_of(&fixture);

        let names = ["Budget plan.txt", "Meeting notes.txt"];
        let test = trash_and_take_names(&fixture, &names);
        test.activate("theme", Some(theme));
        test.activate("restore-all-items", None);
        let window = question_window(&test);
        capture_dialog(&window, &format!("native-restore-all-question-{theme}.png"));
        button(&window, "Skip these files").emit_clicked();
        ends_without_a_report(&test);
        test.window.refresh();
        wait_until("the skipped items to be listed still", || {
            let shown = test.names();
            !test.window.is_loading() && names.iter().all(|name| shown.contains(&(*name).to_owned()))
        });
        capture(&test.window, &format!("native-restore-all-result-{theme}.png"));
        test.activate("restore-all-items", None);
        button(&question_window(&test), "Replace the files in the destination").emit_clicked();
        ends_without_a_report(&test);
        drop(test);
        forget_trashed_items_of(&fixture);
    }
}

/// While Replace or Skip Files shows, the toggle is greyed, as in
/// Windows, with the details remembered open: it still reads "Fewer
/// details", as Windows' greyed toggle does, Tab passes it, and the
/// details stay hidden, so nothing compares the files under the
/// question; "Compare info for both files" still opens the File Conflict
/// window. Saves `replace-skip-details-*.png`.
///
/// parity: OPS-021, OPS-026
#[gtk::test]
fn the_question_greys_more_details_and_compares_the_files_only_in_the_file_conflict_window() {
    require_private_trash();
    let _theme = ThemeGuard::keep();
    for &theme in captured_themes() {
        let fixture = Fixture::standard();
        let name = "Report.txt - Shortcut";
        let test = trash_and_take_names(&fixture, &[name]);
        test.activate("theme", Some(theme));
        test.context.remember_preferences(PreferencesUpdate {
            progress_details: Some(true),
            ..PreferencesUpdate::default()
        });
        wait_until("the details to be remembered as open", || {
            test.context.settings_data().preferences.progress_details
        });
        select_names(&test, &[name]);
        let compared = [
            format!("Name: {name}"),
            "From Recycle Bin".to_owned(),
            "Already in Example projects".to_owned(),
            "20 bytes".to_owned(),
            "23 bytes".to_owned(),
        ];

        test.activate("restore", None);
        let window = question_window(&test);

        assert!(window.shows_details(), "the remembered choice is kept");
        assert!(!window.offers_details(), "the toggle is greyed");
        assert_eq!(window.details_text(), "Fewer details");
        let shown = texts(&window);
        assert!(!shown.iter().any(|text| compared.contains(text)), "{shown:?}");
        let tabbed = focus_after_tabs(&window, 8);
        assert!(
            !tabbed
                .iter()
                .any(|widget| widget.has_css_class("progress-details-toggle")),
            "Tab passes the greyed toggle"
        );
        GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        window.set_focus_visible(false);
        capture_dialog(&window, &format!("replace-skip-details-{theme}.png"));

        button(&window, "Compare info for both files").emit_clicked();
        let conflicts = super::name_conflicts::conflict_window(&window);
        conflicts.cancel();
        let window = question_window(&test);
        wait_until("the question again", || {
            window.conflict_window().is_none() && window.actions()[0].waits_for_a_row()
        });
        button(&window, "Skip this file").emit_clicked();
        ends_without_a_report(&test);
        drop(test);
        forget_trashed_items_of(&fixture);
    }
}

/// The user's steps: in a folder, Twin.txt is created and deleted, then
/// created again and deleted; in the Recycle Bin both Twin.txt items are
/// selected and restored. The second is asked about, and:
///
/// - Replace restores it over the first, which goes back to the Recycle
///   Bin, with no Operation result report;
/// - Compare info, both kept, restores it as "Twin (2).txt".
///
/// Skip is `restoring_two_items_from_the_same_place_asks_about_the_second`.
///
/// parity: OPS-041, OPS-026, OPS-028
#[gtk::test]
fn replace_restores_the_second_of_two_twins_over_the_first() {
    require_private_trash();
    let name = "Twin.txt";
    let first: &[u8] = b"The first fictional twin\n";
    let second: &[u8] = b"The second fictional twin, longer\n";
    for answer in ["Replace", "Keep both"] {
        let fixture = Fixture::standard();
        for contents in [first, second] {
            fs::write(fixture.path(name), contents).expect("Twin.txt is written");
            trash(&fixture.path(name));
        }
        let test = TestWindow::open(TRASH_URI);
        wait_until("both twins to be listed", || {
            test.names().iter().filter(|shown| *shown == name).count() == 2
        });
        let model = test.window.folder_model();
        model.select_none();
        for position in 0..model.n_items() {
            if model.name_at(position).as_deref() == Some(name) {
                model.selection().select_item(position, false);
            }
        }
        assert_eq!(test.selected_names(), [name, name]);

        test.activate("restore", None);
        let window = question_window(&test);
        let shown = texts(&window);
        assert!(
            shown.contains(&format!("The destination already has a file named \"{name}\"")),
            "{shown:?}"
        );
        // The first twin went back before the question, as Windows
        // restores the free names first; the second meets it.
        let first_back = fs::read(fixture.path(name)).expect("the first twin is back");
        assert!(first_back == first || first_back == second);
        let other = if first_back == first { second } else { first };
        let kept_both = fixture.path("Twin (2).txt");
        if answer == "Replace" {
            button(&window, "Replace the file in the destination").emit_clicked();
        } else {
            button(&window, "Compare info for both files").emit_clicked();
            let conflicts = super::name_conflicts::conflict_window(&window);
            let (incoming, existing) = conflicts.row_checks(0);
            incoming.set_active(true);
            existing.set_active(true);
            button(&conflicts, "Continue").emit_clicked();
            wait_until("both versions", || kept_both.is_file());
        }
        ends_without_a_report(&test);

        let restored = fs::read(fixture.path(name)).expect("Twin.txt is restored");
        let in_bin = |count: usize| {
            let context = gtk::glib::MainContext::default();
            context
                .block_on(list_recycle_bin(&Cancellation::new()))
                .expect("a readable Recycle Bin")
                .into_iter()
                .filter(|item| item.original_path.as_deref() == Some(fixture.path(name).as_path()))
                .count()
                == count
        };
        if answer == "Replace" {
            assert_eq!(restored, other, "the second replaced the first");
            assert!(!kept_both.exists());
            wait_until("the first twin to be in the Recycle Bin", || in_bin(1));
        } else {
            assert_eq!(restored, first_back);
            assert_eq!(fs::read(&kept_both).unwrap(), other, "the second is numbered");
            wait_until("the Recycle Bin to hold neither twin", || in_bin(0));
        }
        drop(test);
        forget_trashed_items_of(&fixture);
    }
}

/// How many Recycle Bin items came from `fixture`.
fn recycled_from_fixture(fixture: &Fixture) -> usize {
    let context = gtk::glib::MainContext::default();
    context
        .block_on(list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin")
        .iter()
        .filter(|item| {
            item.original_path
                .as_ref()
                .is_some_and(|path| path.starts_with(fixture.root()))
        })
        .count()
}

/// Turns off Settings > Files & folders > "When replacing a file, move
/// the old one to the Recycle Bin", as the switch does.
pub(super) fn overwrite_replaced_files(test: &TestWindow) {
    let update = PreferencesUpdate {
        recycle_replaced_files: Some(false),
        ..PreferencesUpdate::default()
    };
    ox_core::settings::Settings::open(test.settings_directory())
        .update_preferences(&update)
        .expect("the settings file takes the choice");
    test.context.reload_settings();
    wait_until("the window to read the choice", || {
        !test.context.settings_data().preferences.recycle_replaced_files
    });
}

/// With the switch off, Replace restores the item over the newer file,
/// as Windows overwrites it: the newer file is gone, not in the Recycle
/// Bin, and nothing is reported.
///
/// parity: OPS-041, OPS-028
#[gtk::test]
fn restore_replace_overwrites_the_newer_file_when_the_switch_is_off() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Overwritten report.txt";
    let test = trash_and_take_names(&fixture, &[name]);
    overwrite_replaced_files(&test);

    select_names(&test, &[name]);
    test.activate("restore", None);
    button(&question_window(&test), "Replace the file in the destination").emit_clicked();
    ends_without_a_report(&test);

    assert_eq!(fs::read(fixture.path(name)).unwrap(), TRASHED);
    assert_eq!(
        recycled_from_fixture(&fixture),
        0,
        "the newer file was not recycled"
    );
}

/// By default Replace keeps the newer file in the Recycle Bin, as the
/// owner chose.
///
/// parity: OPS-041, OPS-028
#[gtk::test]
fn restore_replace_recycles_the_newer_file_by_default() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Recycled report.txt";
    let test = trash_and_take_names(&fixture, &[name]);
    assert!(test.context.settings_data().preferences.recycle_replaced_files);

    select_names(&test, &[name]);
    test.activate("restore", None);
    button(&question_window(&test), "Replace the file in the destination").emit_clicked();
    ends_without_a_report(&test);

    assert_eq!(fs::read(fixture.path(name)).unwrap(), TRASHED);
    wait_until("the newer file to be in the Recycle Bin", || {
        recycled_from_fixture(&fixture) == 1
    });
    drop(test);
    forget_trashed_items_of(&fixture);
}

/// Deletes `name` in the window as the Delete key does and waits until it
/// is gone, then has another program make `newer` under its name.
fn delete_and_take_name(test: &TestWindow, fixture: &Fixture, name: &str, newer: impl FnOnce(&Path)) {
    select_names(test, &[name]);
    test.activate("trash", None);
    wait_until("the item to be deleted", || {
        !fixture.path(name).exists() && test.context.progress_window().is_none()
    });
    newer(&fixture.path(name));
}

/// What the file at `path` holds.
fn holds(path: &Path) -> Vec<u8> {
    fs::read(path).expect("a readable file")
}

/// Undo of a delete whose name another file has now asks "Replace or Skip
/// Files", as Restore does, and never mentions an error. Cancel changes
/// nothing and keeps the step to undo; Skip leaves both files; Replace puts
/// the deleted file back and the newer one into the Recycle Bin, and Redo
/// and Undo exchange the two again.
///
/// parity: OPS-029, OPS-031, OPS-041
#[gtk::test]
fn undoing_a_delete_onto_a_taken_name_asks_replace_or_skip_files() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Notes 2.txt";
    let before = holds(&fixture.path(name));
    let test = TestWindow::open(&fixture.uri());
    let newer = |path: &Path| fs::write(path, NEWER).expect("the newer file is written");

    delete_and_take_name(&test, &fixture, name, newer);
    test.activate("undo", None);
    let window = question_window(&test);
    let shown = texts(&window);
    assert!(
        shown.contains(&format!("The destination already has a file named \"{name}\"")),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|text| text.contains("error")), "{shown:?}");
    window.close();
    ends_without_a_report(&test);
    assert_eq!(holds(&fixture.path(name)), NEWER, "Cancel changes nothing");
    assert_eq!(recycled_from_fixture(&fixture), 1);

    // The step is still there to undo.
    test.activate("undo", None);
    button(&question_window(&test), "Replace the file in the destination").emit_clicked();
    ends_without_a_report(&test);
    assert_eq!(holds(&fixture.path(name)), before, "the deleted file is back");
    wait_until("the newer file to be in the Recycle Bin", || {
        recycled_from_fixture(&fixture) == 1
    });

    test.activate("redo", None);
    wait_until("Redo to bring the newer file back", || {
        fixture.path(name).exists() && holds(&fixture.path(name)) == NEWER
    });
    ends_without_a_report(&test);
    assert_eq!(
        recycled_from_fixture(&fixture),
        1,
        "the deleted file is deleted again"
    );
    test.activate("undo", None);
    wait_until("Undo to exchange them again", || {
        fixture.path(name).exists() && holds(&fixture.path(name)) == before
    });
    ends_without_a_report(&test);

    // A second delete, answered Skip.
    delete_and_take_name(&test, &fixture, name, newer);
    test.activate("undo", None);
    button(&question_window(&test), "Skip this file").emit_clicked();
    ends_without_a_report(&test);
    assert_eq!(holds(&fixture.path(name)), NEWER);
    assert_eq!(recycled_from_fixture(&fixture), 2, "both older files are kept");
    drop(test);
    forget_trashed_items_of(&fixture);
}

/// The same for a folder: Replace moves the whole newer folder to the
/// Recycle Bin, and nothing in either is lost.
///
/// parity: OPS-029, OPS-041
#[gtk::test]
fn undoing_a_deleted_folder_onto_a_taken_name_asks_too() {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Reports";
    fs::create_dir(fixture.path(name)).expect("a folder");
    fs::write(fixture.path(name).join("plan.txt"), TRASHED).expect("a file in it");
    let test = TestWindow::open(&fixture.uri());
    delete_and_take_name(&test, &fixture, name, |path| {
        fs::create_dir(path).expect("the newer folder");
        fs::write(path.join("new.txt"), NEWER).expect("a file in it");
    });

    test.activate("undo", None);
    let window = question_window(&test);
    let shown = texts(&window);
    assert!(!shown.iter().any(|text| text.contains("error")), "{shown:?}");
    let replace = shown
        .iter()
        .find(|text| text.starts_with("Replace the "))
        .expect("Replace is offered");
    button(&window, replace).emit_clicked();
    ends_without_a_report(&test);

    assert_eq!(holds(&fixture.path(name).join("plan.txt")), TRASHED);
    assert!(!fixture.path(name).join("new.txt").exists());
    wait_until("the newer folder to be in the Recycle Bin", || {
        recycled_from_fixture(&fixture) == 1
    });
    drop(test);
    forget_trashed_items_of(&fixture);
}

/// What the other fictional file, deleted from another folder, holds.
const OTHER: &[u8] = b"Another fictional file of the same name\n";

/// The Recycle Bin items that came from `path`.
fn recycled_from(path: &Path) -> Vec<String> {
    let context = gtk::glib::MainContext::default();
    context
        .block_on(list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin")
        .into_iter()
        .filter(|item| item.original_path.as_deref() == Some(path))
        .map(|item| item.uri)
        .collect()
}

/// Undo of a delete onto a taken name, with the Recycle Bin item taken
/// out of it while "Replace or Skip Files" shows, as another program
/// emptying it would; with `other`, a file of the same name deleted from
/// another folder then gets that item's address. `answer` is the row
/// clicked. Neither the newer file nor the other item is touched: the
/// newer file stays, the other item stays in the Recycle Bin, and Replace
/// says "Could not find this item", as for any item gone from it.
fn undo_meets_a_changed_recycle_bin_item(answer: &str, other: bool) {
    require_private_trash();
    let fixture = Fixture::standard();
    let name = "Notes 2.txt";
    let elsewhere = fixture.path("Elsewhere");
    fs::create_dir_all(&elsewhere).expect("the other folder is made");
    let test = TestWindow::open(&fixture.uri());
    let newer = |path: &Path| fs::write(path, NEWER).expect("the newer file is written");

    delete_and_take_name(&test, &fixture, name, newer);
    test.activate("undo", None);
    let window = question_window(&test);
    let found = recycled_from(&fixture.path(name));
    assert_eq!(found.len(), 1, "{found:?}");
    gio::File::for_uri(&found[0])
        .delete(None::<&gio::Cancellable>)
        .expect("the item leaves the Recycle Bin");
    if other {
        fs::write(elsewhere.join(name), OTHER).expect("the other file is written");
        trash(&elsewhere.join(name));
        wait_until("the other file to take the same address", || {
            recycled_from(&elsewhere.join(name)) == found
        });
    }

    button(&window, answer).emit_clicked();
    if answer.starts_with("Replace") {
        let failed = failure_question(&test);
        let texts = failed.failure_texts();
        assert!(
            texts[0].starts_with("Could not find this item\n\nThis is no longer located in Recycle Bin."),
            "{texts:?}"
        );
        assert!(texts.contains(&name.to_owned()), "{texts:?}");
        failed.press_failure("Skip");
    }
    wait_until("the Undo to end", || !test.window.is_writing_files());
    wait_for(Duration::from_millis(300));
    assert_eq!(holds(&fixture.path(name)), NEWER, "the newer file stays as it is");
    assert!(
        recycled_from(&fixture.path(name)).is_empty(),
        "the newer file is not moved to the Recycle Bin"
    );
    let left = recycled_from(&elsewhere.join(name));
    assert_eq!(
        left.len(),
        usize::from(other),
        "the other item stays in the Recycle Bin"
    );
    assert!(!elsewhere.join(name).exists(), "the other item is not restored");
    forget_trashed_items_of(&fixture);
}

/// Undo of a delete onto a taken name never restores another item that
/// got the deleted item's Recycle Bin address while "Replace or Skip
/// Files" showed: Replace says the item is gone and leaves the newer file.
///
/// parity: OPS-029, OPS-041
#[gtk::test]
fn replace_never_restores_another_item_under_the_same_address() {
    undo_meets_a_changed_recycle_bin_item("Replace the file in the destination", true);
}

/// The same, answered Skip: nothing changes.
///
/// parity: OPS-029, OPS-041
#[gtk::test]
fn skip_leaves_another_item_under_the_same_address_alone() {
    undo_meets_a_changed_recycle_bin_item("Skip this file", true);
}

/// Undo of a delete onto a taken name whose Recycle Bin item is gone while
/// "Replace or Skip Files" shows: Replace says so and leaves the newer
/// file as it is.
///
/// parity: OPS-029, OPS-041
#[gtk::test]
fn replace_leaves_the_newer_file_when_the_item_left_the_recycle_bin() {
    undo_meets_a_changed_recycle_bin_item("Replace the file in the destination", false);
}

/// Rewrites the `DeletionDate` line of the Recycle Bin description of the
/// item `name` with `rewrite`, as another program writing it otherwise
/// would, in one step: `GVfs` reads a description once, when it first meets
/// the item, and one it met half written would stay without a path.
fn rewrite_deletion_date(name: &str, rewrite: impl Fn(&str) -> String) {
    let bin = gtk::glib::user_data_dir().join("Trash");
    let path = bin.join("info").join(format!("{name}.trashinfo"));
    let text = fs::read_to_string(&path).expect("the description is readable");
    let text: Vec<String> = text
        .lines()
        .map(|line| match line.strip_prefix("DeletionDate=") {
            Some(date) => format!("DeletionDate={}", rewrite(date)),
            None => line.to_owned(),
        })
        .collect();
    let rewritten = bin.join("rewritten.trashinfo");
    fs::write(&rewritten, text.join("\n") + "\n").expect("the description is written");
    fs::rename(&rewritten, &path).expect("it takes the old one's place");
}

/// Restore puts back an item whose description the app cannot compare
/// with what the Recycle Bin shows, as Restore does without the check: a
/// `DeletionDate` with fractional seconds, which `GVfs` still reads, and one
/// that is no date at all.
///
/// parity: OPS-041
#[gtk::test]
fn restore_puts_back_items_whose_description_cannot_be_compared() {
    require_private_trash();
    let fixture = Fixture::standard();
    let names = ["Fraction date.txt", "No date.txt"];
    for name in names {
        fixture.write(name);
        trash(&fixture.path(name));
    }
    rewrite_deletion_date(names[0], |date| format!("{date}.250"));
    rewrite_deletion_date(names[1], |_| "someday".to_owned());
    let test = TestWindow::open(TRASH_URI);
    wait_until("the trashed files to be listed", || {
        let shown = test.names();
        names.iter().all(|name| shown.contains(&(*name).to_owned()))
    });
    select_names(&test, &names);

    test.activate("restore", None);
    ends_without_a_report(&test);
    for name in names {
        assert_eq!(holds(&fixture.path(name)), TRASHED, "{name} is restored");
    }
    assert_eq!(
        recycled_from_fixture(&fixture),
        0,
        "nothing is left in the Recycle Bin"
    );
}

/// Restore, and a drag into a folder, onto a taken name never moves another
/// item that took the chosen one's name in the Recycle Bin while "Replace
/// or Skip Files" showed: Replace says the item is gone, and the newer file
/// stays.
///
/// parity: OPS-041, OPS-046
#[gtk::test]
fn replace_restores_no_other_item_than_the_one_restore_was_chosen_for() {
    require_private_trash();
    for drags in [false, true] {
        let fixture = Fixture::standard();
        let name = "Notes 2.txt";
        let elsewhere = fixture.path("Elsewhere");
        fs::create_dir_all(&elsewhere).expect("the other folder is made");
        let test = trash_and_take_names(&fixture, &[name]);
        let item = recycled_from(&fixture.path(name));
        assert_eq!(item.len(), 1, "{item:?}");
        if drags {
            let (window, uris, folder) = (test.window.clone(), item.clone(), fixture.uri());
            gtk::glib::spawn_future_local(async move { window.move_out_of_recycle_bin(uris, folder).await });
        } else {
            select_names(&test, &[name]);
            test.activate("restore", None);
        }
        let window = question_window(&test);
        gio::File::for_uri(&item[0])
            .delete(None::<&gio::Cancellable>)
            .expect("the item leaves the Recycle Bin");
        fs::write(elsewhere.join(name), OTHER).expect("the other file is written");
        trash(&elsewhere.join(name));
        wait_until("the other file to take the same address", || {
            recycled_from(&elsewhere.join(name)) == item
        });

        button(&window, "Replace the file in the destination").emit_clicked();
        let failed = failure_question(&test);
        let texts = failed.failure_texts();
        assert!(
            texts[0].starts_with("Could not find this item"),
            "drags {drags}: {texts:?}"
        );
        failed.press_failure("Skip");
        wait_until("the restore to end", || !test.window.is_writing_files());
        assert_eq!(holds(&fixture.path(name)), NEWER, "drags {drags}: it stays");
        assert_eq!(
            recycled_from(&elsewhere.join(name)),
            item,
            "drags {drags}: left there"
        );
        assert!(!elsewhere.join(name).exists(), "drags {drags}: not restored");
        forget_trashed_items_of(&fixture);
    }
}
