// SPDX-License-Identifier: AGPL-3.0-only
//! Compress to with a password in a real window: Compress to › ZIP file
//! and 7z file ask for a password typed twice, which may be left empty;
//! Additional options offers the same fields for ZIP and 7z and grays them
//! for TAR, which can't have a password. The archive then asks for the
//! password when it is extracted. The question is off by default, as in
//! Windows: Settings › ZIP & archives turns it on, and Pure Windows mode
//! turns it off again.

use std::fs;

use gtk::prelude::*;

use super::file_ops_support::{dialog_over, open_dialog, wait_for_no_dialog};
use super::item_dialogs::press;
use crate::dialog::Dialog;
use crate::test_support::harness::{descendants, settle, wait_until, Fixture, TestWindow};

/// The password the tests protect archives with.
const PASSWORD: &str = "harbor lights";

/// Types `password` and `confirmed` into the two password fields under
/// `widget`.
fn fill(widget: &impl IsA<gtk::Widget>, password: &str, confirmed: &str) {
    let fields = descendants::<gtk::PasswordEntry>(widget);
    assert_eq!(fields.len(), 2, "Password and Confirm password");
    fields[0].set_text(password);
    fields[1].set_text(confirmed);
}

/// The question of Compress to › ZIP file or 7z file, once it shows.
fn password_question(test: &TestWindow) -> Dialog {
    let dialog = open_dialog(test);
    assert_eq!(dialog.title_text(), "Protect with a password");
    dialog
}

/// Waits for the new archive, ending a rename in place if one started.
fn wait_for_archive(test: &TestWindow, fixture: &Fixture, archive: &str) {
    wait_until("the new archive", || fixture.path(archive).is_file());
    wait_until("the operation to end", || !test.window.is_writing_files());
    settle();
    if super::file_ops_support::is_renaming_in_place(test) {
        let field = super::file_ops_support::name_editor(test);
        super::new_folder::press_in(&field, gtk::gdk::Key::Escape);
        wait_until("the rename to end", || {
            !super::file_ops_support::is_renaming_in_place(test)
        });
    }
}

/// Extract here on `archive` asks for its password; with `PASSWORD` the
/// copy of `Notes 2.txt` comes out as it was. The folder is removed again.
fn extracts_only_with_the_password(test: &TestWindow, fixture: &Fixture, archive: &str) {
    test.wait_for_listing("the folder");
    test.select_named(archive);
    wait_until("Extract here", || {
        test.window
            .lookup_action("extract-here")
            .is_some_and(|action| action.is_enabled())
    });
    test.activate("extract-here", None);
    let question = open_dialog(test);
    assert_eq!(question.title_text(), "Password needed", "{archive}");
    descendants::<gtk::PasswordEntry>(&question)[0].set_text(PASSWORD);
    question.press("OK");
    let copy = fixture.path("Notes 2").join("Notes 2.txt");
    wait_until("the extracted file", || copy.is_file());
    wait_until("the operation to end", || !test.window.is_writing_files());
    assert_eq!(
        fs::read(&copy).expect("extracted"),
        fs::read(fixture.path("Notes 2.txt")).expect("the original"),
        "{archive}"
    );
    fs::remove_dir_all(fixture.path("Notes 2")).expect("the extracted folder");
}

/// Compress to › ZIP file and 7z file ask for the password twice, refuse
/// two that differ without writing, and protect the archive with it.
#[gtk::test]
fn compress_to_zip_and_7z_protect_the_archive_with_the_password() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::archives::with_archive_passwords(&test);
    for (action, archive) in [
        ("compress-to-zip", "Notes 2.zip"),
        ("compress-to-7z", "Notes 2.7z"),
    ] {
        test.wait_for_listing("the folder");
        test.select_named("Notes 2.txt");
        test.activate(action, None);
        let question = password_question(&test);
        assert!(
            question.message_text().contains(archive),
            "{}",
            question.message_text()
        );
        assert_eq!(question.button_labels(), ["Cancel", "OK"]);

        fill(&question, PASSWORD, "harbor light");
        question.press("OK");
        wait_until("the refusal", || question.error_text().is_some());
        assert_eq!(dialog_over(&test), Some(question.clone()), "the dialog stays");
        assert!(!fixture.path(archive).exists(), "nothing written");

        fill(&question, PASSWORD, PASSWORD);
        question.press("OK");
        wait_for_archive(&test, &fixture, archive);
        if action == "compress-to-zip" {
            let bytes = fs::read(fixture.path(archive)).expect("written");
            assert_eq!(bytes[6] & 1, 1, "the member is encrypted");
            assert_eq!(bytes.get(8..10), Some(&[99, 0][..]), "with WinZip AES");
        }
        extracts_only_with_the_password(&test, &fixture, archive);
    }
}

/// Cancel in the question compresses nothing and says nothing.
#[gtk::test]
fn cancelling_the_question_compresses_nothing() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::archives::with_archive_passwords(&test);
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("compress-to-7z", None);
    password_question(&test).press("Cancel");
    wait_for_no_dialog(&test);
    settle();
    assert!(!fixture.path("Notes 2.7z").exists());
    assert!(!test.window.is_writing_files());
    assert_eq!(test.window.shown_message(), "");
}

/// Compress to › TAR file never asks: a TAR can't have a password.
#[gtk::test]
fn compress_to_tar_does_not_ask_for_a_password() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::archives::with_archive_passwords(&test);
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("compress-to-tar", None);
    wait_for_archive(&test, &fixture, "Notes 2.tar");
    assert!(dialog_over(&test).is_none());
}

/// Additional options offers the password for ZIP and 7z, grays and
/// empties it for TAR, refuses two that differ, and Create protects the
/// archive with it.
#[gtk::test]
fn additional_options_protect_a_7z_with_the_password() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::archives::with_archive_passwords(&test);
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("compress-to", None);
    let frame = test.wait_for_dialog("the Create archive dialog");
    let shown = super::item_dialogs::texts(&frame);
    for text in ["Password (optional):", "Confirm password:"] {
        assert!(shown.contains(&text.to_owned()), "{text}: {shown:?}");
    }
    let fields = descendants::<gtk::PasswordEntry>(&frame);
    let format = descendants::<gtk::DropDown>(&frame).remove(0);
    assert!(fields.iter().all(WidgetExt::is_sensitive), "a ZIP can have one");

    fill(&frame, PASSWORD, PASSWORD);
    format.set_selected(2);
    assert!(fields.iter().all(|field| !field.is_sensitive()), "a TAR can't");
    assert!(
        fields.iter().all(|field| field.text().is_empty()),
        "and keeps none"
    );

    format.set_selected(1);
    assert!(fields.iter().all(WidgetExt::is_sensitive), "a 7z can have one");
    fill(&frame, PASSWORD, "harbour lights");
    press(&frame, "Create");
    wait_until("the refusal", || !frame.error_text().is_empty());
    assert!(!fixture.path("Notes 2.7z").exists(), "nothing written");

    fill(&frame, PASSWORD, PASSWORD);
    press(&frame, "Create");
    wait_until("the dialog to close", || test.shown_dialog().is_none());
    wait_for_archive(&test, &fixture, "Notes 2.7z");
    extracts_only_with_the_password(&test, &fixture, "Notes 2.7z");
}

/// With the setting off, the default and Pure Windows mode's value,
/// Compress to › ZIP file compresses at once and Additional options has no
/// password.
#[gtk::test]
fn without_the_setting_nothing_asks_for_a_password() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("compress-to-zip", None);
    wait_for_archive(&test, &fixture, "Notes 2.zip");
    assert!(dialog_over(&test).is_none());
    let bytes = fs::read(fixture.path("Notes 2.zip")).expect("written");
    assert_eq!(bytes[6] & 1, 0, "not encrypted");

    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("compress-to", None);
    let frame = test.wait_for_dialog("the Create archive dialog");
    assert!(descendants::<gtk::PasswordEntry>(&frame).is_empty());
    press(&frame, "Cancel");
}
