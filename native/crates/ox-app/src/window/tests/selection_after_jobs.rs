// SPDX-License-Identifier: AGPL-3.0-only
//! What is selected once a job ends (SEL-016): what the user selected while
//! it ran, an open menu and a name being typed are left alone, so the next
//! Delete never takes what the job left. Inside an archive a delete is for
//! good. Each kind of job is held at its end while the user goes on.

use std::fs;

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt as _;
use ox_core::clipboard::ClipboardMode;
use ox_core::location::ArchiveLocation;
use ox_core::ops::organizer::{ConflictChoice, OrganizerRule, RuleAction, RuleCondition};

use super::archives::fixture_with_zip;
use super::context_menus::position_of;
use super::file_ops_support::{
    is_enabled, is_renaming_in_place, name_editor, open_dialog, require_private_trash, select_names,
};
use super::zip_folder::opening_zips_as_folders;
use crate::archive_view::ExtractionChoice;
use crate::test_support::harness::{wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::held::{hold, lookup_key, waits, Hold, ENDING};

/// The names of the selected items.
fn selected(test: &TestWindow) -> Vec<String> {
    let items = test.window.folder_pane().model().selected_items();
    items.iter().map(|item| item.entry().name.clone()).collect()
}

/// Starts a job with `start` and holds it before it ends.
fn hold_job(start: impl FnOnce()) -> Hold {
    hold_job_at(ENDING, start)
}

/// [`hold_job`] for one that waits at `key`.
fn hold_job_at(key: &str, start: impl FnOnce()) -> Hold {
    let held = hold(key);
    start();
    wait_until("the job to run", || waits(key) > 0);
    held
}

/// Lets the held job end, and waits until its result is shown.
fn finish(test: &TestWindow, held: Hold) {
    drop(held);
    wait_until("the job to end", || {
        !test.window.is_writing_files() && test.context.progress_window().is_none()
    });
    wait_for(std::time::Duration::from_millis(300));
    wait_until("the list", || !test.window.is_loading());
}

/// Runs the job of `start` while the user selects `name`, which stays
/// selected.
fn assert_keeps(test: &TestWindow, what: &str, name: &str, start: impl FnOnce()) {
    let held = hold_job(start);
    select_names(test, &[name]);
    finish(test, held);
    assert_eq!(selected(test), [name], "after {what}");
}

/// Puts `name` of the fixture's folder on the clipboard and shows the ZIP.
fn copy_a_file_and_show_the_zip(test: &TestWindow, fixture: &Fixture, name: &str) {
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || test.names().contains(&name.to_owned()));
    select_names(test, &[name]);
    test.window.copy_selection(ClipboardMode::Copy);
    wait_until("the copy on the clipboard", || is_enabled(test, "paste"));
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("the ZIP", || test.names().contains(&"readme.txt".to_owned()));
}

/// A window on the root of `Bundle.zip`, which may be changed.
fn inside_a_writable_zip(fixture: &Fixture) -> TestWindow {
    let writable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    fs::set_permissions(fixture.path("Bundle.zip"), writable).expect("the ZIP may be changed");
    let test = opening_zips_as_folders(fixture);
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("the ZIP's items", || test.names() == ["Docs", "readme.txt"]);
    test
}

///
/// parity: SEL-016, ARC-030
#[gtk::test]
fn an_add_to_a_zip_leaves_a_newer_selection_alone() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    copy_a_file_and_show_the_zip(&test, &fixture, "Notes 2.txt");

    assert_keeps(&test, "an add", "readme.txt", || test.activate("paste", None));
    assert!(test.names().contains(&"Notes 2.txt".to_owned()));
}

/// With nothing selected since, what was added is selected, as before.
///
/// parity: SEL-016, ARC-030
#[gtk::test]
fn an_add_to_a_zip_selects_what_it_added_when_nothing_was_done_since() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    copy_a_file_and_show_the_zip(&test, &fixture, "Notes 2.txt");

    test.activate("paste", None);
    wait_until("the item, selected", || selected(&test) == ["Notes 2.txt"]);
}

/// parity: SEL-016, ARC-030
#[gtk::test]
fn a_delete_in_a_zip_leaves_a_newer_selection_alone() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    select_names(&test, &["Docs"]);

    assert_keeps(&test, "a delete", "readme.txt", || {
        test.activate("trash", None);
        open_dialog(&test).press("Yes");
    });

    assert_eq!(test.names(), ["readme.txt"]);
}

/// parity: SEL-016, ARC-030
#[gtk::test]
fn a_rename_and_a_new_folder_in_a_zip_leave_a_newer_selection_alone() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    select_names(&test, &["Docs"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Papers");
    assert_keeps(&test, "a rename", "readme.txt", || field.emit_activate());
    assert_eq!(test.names(), ["Papers", "readme.txt"]);

    assert_keeps(&test, "a new folder", "readme.txt", || {
        test.activate("new-folder", None);
    });
    assert_eq!(test.names().len(), 3);
    assert!(!is_renaming_in_place(&test), "nor is anything renamed");
}

/// A menu that is open on the selected item as the job ends still acts on
/// that item, also when it was opened only while the list is read again.
///
/// parity: SEL-016, ARC-030
#[gtk::test]
fn an_open_menu_keeps_its_item_as_a_job_in_a_zip_ends() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    copy_a_file_and_show_the_zip(&test, &fixture, "Notes 2.txt");
    select_names(&test, &["readme.txt"]);

    let held = hold_job(|| test.activate("paste", None));
    test.window.right_click(Some(position_of(&test, "readme.txt")));
    wait_until("the menu", || test.window.has_open_menu());
    finish(&test, held);
    assert_eq!(selected(&test), ["readme.txt"]);
    test.window.context_menu().popdown();
    wait_until("the menu to close", || !test.window.has_open_menu());

    // The same, with the menu opened after the job ended.
    let start = test.window.operation_start();
    let shown = test.window.current_uri().expect("the ZIP");
    let root = ArchiveLocation::from_uri(&shown).expect("the ZIP");
    test.window
        .show_archive_result(vec![root.member("Notes 2.txt").uri()], &start);
    test.window.right_click(Some(position_of(&test, "readme.txt")));
    wait_until("the menu", || test.window.has_open_menu());
    wait_until("the list", || !test.window.is_loading());
    assert_eq!(selected(&test), ["readme.txt"]);
}

/// parity: SEL-016, ARC-030
#[gtk::test]
fn a_click_as_a_zip_is_listed_again_wins() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let start = test.window.operation_start();

    test.window
        .show_archive_result(vec![root.member("Docs/").uri()], &start);
    select_names(&test, &["readme.txt"]);
    wait_until("the list", || !test.window.is_loading());
    wait_for(std::time::Duration::from_millis(300));

    assert_eq!(selected(&test), ["readme.txt"]);
}

/// A name being typed keeps its field and its item.
///
/// parity: SEL-016, ARC-030
#[gtk::test]
fn a_name_being_typed_goes_on_as_a_job_in_a_zip_ends() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    copy_a_file_and_show_the_zip(&test, &fixture, "Notes 2.txt");
    select_names(&test, &["readme.txt"]);

    // The address bar's field stands for any text field.
    let held = hold_job(|| test.activate("paste", None));
    test.activate("location", None);
    wait_until("a text field", || test.window.focus_is_in_text_field());
    finish(&test, held);

    assert_eq!(selected(&test), ["readme.txt"]);
    assert!(test.window.focus_is_in_text_field());
}

/// Extracts `Bundle.zip` of `test`'s folder into the folder at `target`.
fn extract_into(test: &TestWindow, fixture: &Fixture, target: &str) {
    let archive = crate::archive_view::ArchiveTarget {
        uri: fixture.uri_of("Bundle.zip"),
        name: "Bundle.zip".to_owned(),
    };
    let choice = ExtractionChoice {
        target_uri: target.to_owned(),
        show_result: true,
    };
    let origin = test.window.imp().session.borrow().active_id();
    test.window.extract_archive(&archive, choice, origin);
}

/// Extract all into the folder shown, and into a new one, which then opens
/// in a tab behind.
///
/// parity: SEL-016, ARC-011
#[gtk::test]
fn an_extraction_leaves_a_newer_selection_alone() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder", || test.names().contains(&"Notes 2.txt".to_owned()));

    assert_keeps(&test, "Extract all here", "Notes 2.txt", || {
        extract_into(&test, &fixture, &fixture.uri());
    });
    assert!(fixture.path("readme.txt").exists());

    assert_keeps(&test, "Extract all", "Notes 2.txt", || {
        extract_into(&test, &fixture, &fixture.uri_of("Unpacked"));
    });
    assert!(fixture.path("Unpacked/readme.txt").exists());
    assert_eq!(test.window.current_uri(), Some(fixture.uri()), "still here");
    assert_eq!(test.window.tab_count(), 2, "the result, behind");
}

/// Items dragged out of a ZIP are taken out before they are copied: what
/// was selected in between counts too.
///
/// parity: SEL-016, ARC-026
#[gtk::test]
fn a_selection_made_while_items_leave_a_zip_counts() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder", || test.names().contains(&"Notes 2.txt".to_owned()));
    let start = test.window.operation_start();
    select_names(&test, &["Notes 2.txt"]);
    fs::create_dir(fixture.path("Documents/Out")).expect("a folder");
    fs::write(fixture.path("Documents/Out/new.txt"), "new").expect("a file");
    let items = vec![fixture.uri_of("Documents/Out/new.txt")];

    test.window.await_items(&items, start);
    let window = test.window.clone();
    let incoming = crate::window::file_ops::IncomingItems {
        mode: ox_core::transfer::TransferMode::Copy,
        uris: items,
        destination_folder: fixture.uri(),
    };
    gtk::glib::spawn_future_local(async move { window.transfer_with_conflicts(incoming).await });
    wait_until("the copy", || fixture.path("new.txt").exists());
    finish(&test, hold(ENDING));

    assert_eq!(selected(&test), ["Notes 2.txt"]);
}

/// The jobs of a folder on disk that run alone: Duplicate, Create shortcut,
/// Bulk rename, the organizer, and Undo.
///
/// parity: SEL-016
#[gtk::test]
fn the_other_jobs_leave_a_newer_selection_alone() {
    require_private_trash();
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Sorted")).expect("a folder");
    fs::write(fixture.path("a.pdf"), "a").expect("a file");
    let old = std::time::SystemTime::now() - std::time::Duration::from_hours(48);
    let file = fs::File::options().write(true).open(fixture.path("a.pdf"));
    file.expect("a file").set_modified(old).expect("dated");
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder", || test.names().contains(&"a.pdf".to_owned()));

    select_names(&test, &["Notes 2.txt"]);
    assert_keeps(&test, "Duplicate", "Documents", || {
        test.activate("duplicate", None);
    });
    assert_keeps(&test, "Undo", "Sorted", || test.activate("undo", None));
    select_names(&test, &["Notes 2.txt"]);
    assert_keeps(&test, "Create shortcut", "Documents", || {
        test.activate("create-shortcut", None);
    });

    select_names(&test, &["Notes 2.txt"]);
    let entries: Vec<_> = {
        let items = test.window.folder_pane().model().selected_items();
        items.iter().map(|item| item.entry().clone()).collect()
    };
    let dialog = test.window.open_bulk_rename(&entries);
    dialog.controls.find.set_text("Notes");
    dialog.controls.replace.set_text("Pages");
    wait_until("Rename to be offered", || dialog.rename.is_sensitive());
    assert_keeps(&test, "Bulk rename", "Documents", || dialog.rename.emit_clicked());
    assert!(fixture.path("Pages 2.txt").exists());

    let rule = OrganizerRule {
        id: "pdf".into(),
        name: "PDF".into(),
        enabled: true,
        source_folder: fixture.uri(),
        match_all: true,
        conditions: vec![RuleCondition::Extension {
            extensions: "pdf".into(),
        }],
        action: RuleAction::MoveTo {
            folder: fixture.uri_of("Sorted"),
        },
        conflict: ConflictChoice::Skip,
        suggest_on_open: false,
    };
    let preview = gtk::glib::MainContext::default()
        .block_on(ox_core::ops::organizer::preview_folder(
            &fixture.uri(),
            vec![rule],
            &ox_core::transfer::Cancellation::new(),
        ))
        .expect("a preview");
    assert_keeps(&test, "the organizer", "Documents", || {
        let window = test.window.clone();
        gtk::glib::spawn_future_local(async move { window.run_organizer_preview(&preview).await });
    });
    assert!(fixture.path("Sorted/a.pdf").exists());
}

/// A job that ends while another tab shows the same folder leaves that
/// tab's own selection alone.
///
/// parity: SEL-016
#[gtk::test]
fn a_job_of_one_tab_leaves_the_selection_of_another_alone() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder", || test.names().contains(&"Notes 2.txt".to_owned()));
    select_names(&test, &["Documents"]);
    test.window.add_tab(&fixture.uri()).expect("a second tab");
    test.wait_for_listing("the second tab");
    select_names(&test, &["Notes 2.txt"]);

    let held = hold_job(|| test.activate("duplicate", None));
    test.activate("previous-tab", None);
    test.wait_for_listing("the first tab");
    assert_eq!(selected(&test), ["Documents"]);
    finish(&test, held);

    assert_eq!(selected(&test), ["Documents"]);
}

/// Restore from the Recycle Bin's own window, and the job of another window
/// on the folder shown, change nothing in this one.
///
/// parity: SEL-016
#[gtk::test]
fn a_job_of_another_window_leaves_the_selection_alone() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let shown = test.window.current_uri().expect("the ZIP");
    let other = test.open_beside(&shown);
    other.wait_for_listing("the ZIP");
    copy_a_file_and_show_the_zip(&other, &fixture, "Notes 2.txt");

    let held = hold_job(|| other.activate("paste", None));
    select_names(&test, &["readme.txt"]);
    finish(&other, held);
    wait_until("the new item", || {
        test.names().contains(&"Notes 2.txt".to_owned())
    });

    assert_eq!(selected(&test), ["readme.txt"]);
    assert_eq!(selected(&other), ["Notes 2.txt"]);
}

/// Send to, a pasted picture, New folder on a slow drive, and a new name
/// given in Properties, whose window leaves the list free.
///
/// parity: SEL-016, CMD-038, CLIP-015, PROP-005
#[gtk::test]
fn items_made_or_renamed_leave_a_newer_selection_alone() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    wait_until("the folder", || test.names().contains(&"Notes 10.txt".to_owned()));

    assert_keeps(&test, "Send to", "Notes 10.txt", || {
        let window = test.window.clone();
        let sent = fixture.uri_of("Notes 2.txt");
        let incoming = crate::window::file_ops::IncomingItems {
            mode: ox_core::transfer::TransferMode::Copy,
            uris: vec![sent.clone()],
            destination_folder: fixture.uri_of("Documents"),
        };
        gtk::glib::spawn_future_local(async move { window.send_copies(incoming, vec![sent]).await });
    });
    assert!(fixture.path("Documents/Notes 2.txt").exists());

    let before = test.names().len();
    assert_keeps(&test, "a pasted picture", "Documents", || {
        let window = test.window.clone();
        let folder = fixture.uri();
        let image = ox_core::clipboard::PastedImage {
            extension: "png",
            bytes: vec![0x89, b'P', b'N', b'G'],
        };
        let start = window.operation_start();
        gtk::glib::spawn_future_local(async move {
            window.paste_clipboard_image(image, folder, &start).await;
        });
    });
    assert_eq!(test.names().len(), before + 1);

    let slow = hold_job_at(&lookup_key(&fixture.uri()), || test.activate("new-folder", None));
    select_names(&test, &["Notes 10.txt"]);
    finish(&test, slow);
    wait_until("the new folder", || test.names().len() == before + 2);
    assert_eq!(selected(&test), ["Notes 10.txt"], "after New folder");
    assert!(!is_renaming_in_place(&test));

    let uri = fixture.uri_of("Notes 2.txt");
    let slow = hold_job_at(&lookup_key(&uri), || {
        let window = test.window.clone();
        let uri = uri.clone();
        gtk::glib::spawn_future_local(async move {
            let parent = window.clone().upcast::<gtk::Window>();
            window
                .rename_item_at(&parent, &uri, "Notes 2.txt", "Pages.txt", false)
                .await
        });
    });
    select_names(&test, &["Documents"]);
    finish(&test, slow);
    wait_until("the new name", || test.names().contains(&"Pages.txt".to_owned()));
    assert_eq!(selected(&test), ["Documents"], "after a rename in Properties");
}

/// parity: SEL-016, OPS-041
#[gtk::test]
fn a_restore_leaves_a_newer_selection_in_the_recycle_bin_alone() {
    require_private_trash();
    let fixture = Fixture::standard();
    for name in ["Back soon.txt", "Stays gone.txt"] {
        fixture.write(name);
        gtk::gio::File::for_path(fixture.path(name))
            .trash(gtk::gio::Cancellable::NONE)
            .expect("trashed");
    }
    let test = TestWindow::open(ox_core::location::TRASH_URI);
    wait_until("the trashed files", || {
        let names = test.names();
        ["Back soon.txt", "Stays gone.txt"]
            .iter()
            .all(|name| names.iter().any(|shown| shown == name))
    });
    select_names(&test, &["Back soon.txt"]);

    assert_keeps(&test, "Restore", "Stays gone.txt", || {
        test.activate("restore", None);
    });

    assert!(fixture.path("Back soon.txt").is_file());
}

/// The search cache is told of what a job wrote also when the user went to
/// another folder before it ended, or chose something else while a folder
/// was made.
///
/// parity: SRCH-033, SEL-016
#[gtk::test]
fn the_search_cache_hears_of_a_job_the_user_did_not_wait_for() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.start_search_cache();
    test.index_folder(&fixture.uri());
    let told = || {
        let folders = test.context.search_cache().written_folders();
        folders.iter().filter(|folder| **folder == fixture.uri()).count()
    };
    assert_eq!(told(), 0);

    select_names(&test, &["Notes 2.txt"]);
    let held = hold_job(|| test.activate("duplicate", None));
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("another folder");
    wait_until("the other folder", || !test.window.is_loading());
    finish(&test, held);
    wait_until("the cache to hear of the copy", || told() == 1);

    test.show(&fixture.uri());
    let slow = hold_job_at(&lookup_key(&fixture.uri()), || test.activate("new-folder", None));
    select_names(&test, &["Notes 10.txt"]);
    finish(&test, slow);
    wait_until("the cache to hear of the folder", || told() == 2);
}
