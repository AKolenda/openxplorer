// SPDX-License-Identifier: AGPL-3.0-only
//! New folder in a real window, as Windows Explorer makes one: the folder
//! is created at once as "New folder", or "New folder (2)" and so on when
//! that is taken, then selected and renamed in place.

use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib};
use ox_core::location::TRASH_URI;
use ox_core::settings::ContextMenu;

use super::context_menus::{choose_menu_style, position_of};
use super::file_ops_support::{
    dialog_over, is_enabled, is_renaming_in_place, name_editor, press_shortcut, require_private_trash,
    select_names,
};
use crate::test_support::harness::{settle, wait_until, Fixture, TestWindow};

/// Presses `key` in the in-place name field `editor`, as far as its own
/// key handler goes.
pub(super) fn press_in(editor: &gtk::Entry, key: gdk::Key) {
    let keys = editor
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .last()
        .expect("the field has its own keys");
    let _: bool = keys.emit_by_name(
        "key-pressed",
        &[&key.into_glib(), &0_u32, &gdk::ModifierType::empty()],
    );
}

/// Runs New folder and returns the field that renames the new folder.
fn make_new_folder(test: &TestWindow) -> gtk::Entry {
    test.activate("new-folder", None);
    settle();
    assert!(dialog_over(test).is_none(), "no dialog asks for a name");
    name_editor(test)
}

/// parity: OPS-001, OPS-010, CMD-004
#[gtk::test]
fn new_folder_makes_the_folder_at_once_and_renames_it_in_place() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    let field = make_new_folder(&test);

    assert!(
        fixture.path("New folder").is_dir(),
        "made before any name is typed"
    );
    assert_eq!(test.selected_names(), ["New folder"]);
    assert_eq!(field.text(), "New folder");
    assert_eq!(
        field.selection_bounds(),
        Some((0, 10)),
        "the whole name is selected"
    );
    field.set_text("Projects");
    field.emit_activate();
    wait_until("the rename", || fixture.path("Projects").is_dir());
    assert!(!fixture.path("New folder").exists());
    wait_until("the renamed folder to be selected", || {
        test.selected_names() == ["Projects"]
    });
}

/// A name typed with a period or a space at its end loses them, as the
/// Windows shell trims them ("Do not end a file or directory name with a
/// space or a period", Microsoft's Naming Files, Paths, and Namespaces):
/// "Archive. " names the new folder "Archive".
///
/// parity: OPS-001, OPS-010
#[gtk::test]
fn a_period_or_space_at_the_end_of_a_new_folders_name_is_trimmed() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    let field = make_new_folder(&test);
    field.set_text("Archive. ");
    field.emit_activate();

    wait_until("the rename", || !fixture.path("New folder").exists());
    assert!(fixture.path("Archive").is_dir());
    assert!(!fixture.path("Archive. ").exists());
    assert!(!fixture.path("Archive.").exists());
}

/// A taken "New folder" is never overwritten: the next one is
/// "New folder (2)", as in Windows.
///
/// parity: OPS-001, OPS-008
#[gtk::test]
fn a_taken_name_gives_the_next_numbered_folder() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("New folder")).expect("the folder is made");
    fixture.write("New folder/keep.txt");
    let test = TestWindow::open(&fixture.uri());

    let field = make_new_folder(&test);

    assert_eq!(field.text(), "New folder (2)");
    assert!(fixture.path("New folder (2)").is_dir());
    assert!(
        fixture.path("New folder/keep.txt").is_file(),
        "the taken one is left alone"
    );
}

/// Escape ends the rename and keeps the name "New folder".
///
/// parity: OPS-001
#[gtk::test]
fn escape_keeps_the_name_new_folder() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let field = make_new_folder(&test);

    press_in(&field, gdk::Key::Escape);

    wait_until("the rename to end", || !is_renaming_in_place(&test));
    assert!(fixture.path("New folder").is_dir());
    assert_eq!(test.selected_names(), ["New folder"]);
}

/// Undo takes the new folder away again, to the Recycle Bin.
///
/// parity: OPS-029
#[gtk::test]
fn undo_takes_the_new_folder_away() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let field = make_new_folder(&test);
    press_in(&field, gdk::Key::Escape);
    wait_until("the rename to end", || !is_renaming_in_place(&test));

    test.activate("undo", None);

    wait_until("the folder to go", || !fixture.path("New folder").exists());
}

/// New folder works in an empty folder and in the icon views too.
///
/// parity: OPS-001, OPS-010
#[gtk::test]
fn new_folder_renames_in_place_in_an_empty_folder_and_in_icon_views() {
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    let field = make_new_folder(&test);
    assert_eq!(field.text(), "New folder");
    press_in(&field, gdk::Key::Escape);
    wait_until("the rename to end", || !is_renaming_in_place(&test));

    test.activate("view", Some("large"));
    let field = make_new_folder(&test);
    assert_eq!(field.text(), "New folder (2)");
}

/// Where the folder cannot be made, nothing asks for a name and nothing
/// is made: New is disabled there, or, when it runs, the toast says why.
/// (Disabling New in a folder you cannot write to is its own fix; this
/// holds with or without it.)
///
/// parity: OPS-001
#[gtk::test]
fn a_folder_that_cannot_take_a_new_folder_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Locked")).expect("the folder is made");
    let test = TestWindow::open(&fixture.uri_of("Locked"));
    std::fs::set_permissions(fixture.path("Locked"), std::fs::Permissions::from_mode(0o555))
        .expect("the folder is ours");

    let enabled = is_enabled(&test, "new-folder");
    test.activate("new-folder", None);
    if enabled {
        wait_until("the refusal", || !test.window.shown_message().is_empty());
    }
    settle();
    let shown = test.window.shown_message().to_string();
    std::fs::set_permissions(fixture.path("Locked"), std::fs::Permissions::from_mode(0o755))
        .expect("the folder is ours");

    assert!(dialog_over(&test).is_none(), "no dialog");
    assert!(!is_renaming_in_place(&test));
    assert!(!fixture.path("Locked/New folder").exists());
    assert!(!enabled || !shown.is_empty(), "when New runs, the toast says why");
}

/// A new folder that sorts far down a long list, with folders not kept
/// first, is scrolled to and still renamed in place, not in a dialog.
///
/// parity: OPS-001, OPS-010
#[gtk::test]
fn a_new_folder_far_down_the_list_is_scrolled_to_and_renamed_in_place() {
    let fixture = Fixture::with_files(400);
    let test = TestWindow::open(&fixture.uri());
    test.window.folder_pane().model().set_folders_first(false);
    settle();

    let field = make_new_folder(&test);

    assert_eq!(field.text(), "New folder");
    assert!(dialog_over(&test).is_none(), "no Rename dialog either");
}

/// Whether all of `field` shows inside the scrolled list that holds it.
fn shows_whole(field: &gtk::Entry) -> bool {
    let Some(scroller) = field
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
    else {
        return false;
    };
    let Some(bounds) = field.compute_bounds(&scroller) else {
        return false;
    };
    #[expect(clippy::cast_precision_loss, reason = "a window's height is small")]
    let height = scroller.height() as f32;
    field.is_drawable() && bounds.y() >= 0.0 && bounds.y() + bounds.height() <= height
}

/// A new item that sorts last in a long folder, as "New Text Document"
/// after "file 0399.txt" or a new folder with folders not kept first, is
/// scrolled all the way into view, as in Windows, and its name field has
/// the keyboard, so the name typed next goes into it. Before, the list
/// stopped one row short of the new last row, and the typed name was lost.
///
/// parity: OPS-001, OPS-002, OPS-010
#[gtk::test]
fn a_new_item_that_sorts_last_in_a_long_folder_is_shown_with_the_keyboard() {
    let fixture = Fixture::with_files(400);
    let test = TestWindow::open(&fixture.uri());
    test.window.folder_pane().model().set_folders_first(false);
    settle();

    for action in ["new-text-document", "new-folder"] {
        test.activate(action, None);
        let field = name_editor(&test);
        wait_until(&format!("{action}: its name field on screen"), || {
            shows_whole(&field)
        });
        wait_until(&format!("{action}: the keyboard in its field"), || {
            let focus = field.root().and_then(|root| root.focus());
            focus.is_some_and(|focus| focus.is_ancestor(&field))
        });
        press_in(&field, gdk::Key::Escape);
        wait_until("the rename to end", || !is_renaming_in_place(&test));
    }
}

/// parity: OPS-052
#[gtk::test]
fn new_folder_with_selection_moves_items_and_renames_in_place() {
    let fixture = Fixture::empty();
    fixture.write("alpha.txt");
    fixture.write("keep.txt");
    std::fs::create_dir(fixture.path("Folder")).expect("create Folder");
    fixture.write("Folder/inside.txt");
    let test = TestWindow::open(&fixture.uri());
    test.set_linux_file_manager_commands(true);

    select_names(&test, &["alpha.txt", "Folder"]);
    assert!(is_enabled(&test, "new-folder-with-selection"));
    wait_until_active(&test);
    test.activate("new-folder-with-selection", None);

    let field = name_editor(&test);
    assert!(fixture.path("New folder/alpha.txt").is_file());
    assert!(fixture.path("New folder/Folder/inside.txt").is_file());
    assert!(!fixture.path("alpha.txt").exists());
    assert!(!fixture.path("Folder").exists());
    assert!(fixture.path("keep.txt").is_file());
    assert_eq!(test.selected_names(), ["New folder"]);
    assert_eq!(field.text(), "New folder");
    assert_eq!(field.selection_bounds(), Some((0, 10)));

    field.set_text("Bundle");
    field.emit_activate();
    wait_until("the rename", || fixture.path("Bundle").is_dir());
    assert!(!fixture.path("New folder").exists());
    assert!(fixture.path("Bundle/alpha.txt").is_file());
    assert!(fixture.path("Bundle/Folder/inside.txt").is_file());
    wait_until("the renamed folder to be selected", || {
        test.selected_names() == ["Bundle"]
    });
}

/// parity: OPS-052
#[gtk::test]
fn new_folder_with_selection_supports_undo_and_redo() {
    let fixture = Fixture::empty();
    fixture.write("one.txt");
    fixture.write("two.txt");
    let test = TestWindow::open(&fixture.uri());
    test.set_linux_file_manager_commands(true);

    select_names(&test, &["one.txt", "two.txt"]);
    wait_until_active(&test);
    test.activate("new-folder-with-selection", None);
    let field = name_editor(&test);
    press_in(&field, gdk::Key::Escape);
    wait_until("the rename to end", || !is_renaming_in_place(&test));

    test.activate("undo", None);
    wait_until("items restored and empty folder removed", || {
        fixture.path("one.txt").is_file()
            && fixture.path("two.txt").is_file()
            && !fixture.path("New folder").exists()
    });
    // Nothing else is written until Undo has ended.
    wait_until("Undo to end", || !test.window.is_writing_files());

    test.activate("redo", None);
    wait_until("items moved back into recreated folder", || {
        fixture.path("New folder/one.txt").is_file()
            && fixture.path("New folder/two.txt").is_file()
            && !fixture.path("one.txt").exists()
            && !fixture.path("two.txt").exists()
    });
}

/// parity: OPS-052
#[gtk::test]
fn new_folder_with_selection_runs_from_the_classic_menu_only() {
    let fixture = Fixture::empty();
    fixture.write("a.txt");
    fixture.write("b.txt");
    fixture.write("c.txt");
    let test = TestWindow::open(&fixture.uri());
    test.set_linux_file_manager_commands(true);

    // Windows 11's compact menu has no such command, so it shows none.
    choose_menu_style(&test, ContextMenu::Win11);
    select_names(&test, &["a.txt", "b.txt"]);
    test.window.right_click(Some(position_of(&test, "a.txt")));
    let menu = test.window.context_menu();
    assert!(!menu
        .row_labels()
        .iter()
        .any(|label| label == "New folder with selection"));
    menu.popdown();
    wait_until_active(&test);
    press_shortcut(
        &test,
        gdk::Key::n,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK,
    );
    let field = name_editor(&test);
    assert_eq!(field.text(), "New folder");
    press_in(&field, gdk::Key::Escape);
    wait_until("the first operation to finish", || {
        !is_renaming_in_place(&test) && fixture.path("New folder/a.txt").is_file()
    });
    assert!(fixture.path("New folder/b.txt").is_file());

    choose_menu_style(&test, ContextMenu::Win10);
    select_names(&test, &["c.txt"]);
    test.window.right_click(Some(position_of(&test, "c.txt")));
    let menu = test.window.context_menu();
    menu.row("New folder with selection").emit_activate();
    // The rename after it is the other tests' concern: on a bare X server
    // the window can be inactive for a moment once the menu closes, and the
    // folder is then only selected.
    wait_until("the classic menu operation to finish", || {
        fixture.path("New folder (2)/c.txt").is_file()
    });
    if is_renaming_in_place(&test) {
        press_in(&name_editor(&test), gdk::Key::Escape);
    }
}

/// Waits until `test`'s window has the keyboard: the folder is renamed in
/// place only in an undisturbed, active window.
fn wait_until_active(test: &TestWindow) {
    wait_until("the window to have the keyboard", || test.window.is_active());
}

/// parity: OPS-052
#[gtk::test]
fn new_folder_with_selection_availability_guards() {
    use std::os::unix::fs::PermissionsExt;

    struct Locked(std::path::PathBuf);
    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    let fixture = Fixture::empty();
    fixture.write("solo.txt");
    std::fs::create_dir(fixture.path("Locked")).expect("create Locked");
    fixture.write("Locked/read.txt");
    let test = TestWindow::open(&fixture.uri());
    test.set_linux_file_manager_commands(true);

    assert!(!is_enabled(&test, "new-folder-with-selection"));
    select_names(&test, &["solo.txt"]);
    assert!(is_enabled(&test, "new-folder-with-selection"));

    test.window.search_box().entry().set_text("solo");
    wait_until("the search to start", || test.window.is_searching());
    assert!(!is_enabled(&test, "new-folder-with-selection"));
    test.window.search_box().entry().set_text("");
    wait_until("the search to end", || !test.window.is_searching());

    let locked = Locked(fixture.path("Locked"));
    std::fs::set_permissions(&locked.0, std::fs::Permissions::from_mode(0o555)).expect("lock folder");
    test.window
        .navigate(&fixture.uri_of("Locked"))
        .expect("navigate to locked");
    wait_until("locked folder listed", || test.names() == ["read.txt"]);
    select_names(&test, &["read.txt"]);
    // As with New folder, a POSIX-unwritable folder on a writable drive runs and reports the error.
    wait_until_active(&test);
    test.activate("new-folder-with-selection", None);
    wait_until("the refusal", || !test.window.shown_message().is_empty());
    assert!(!fixture.path("Locked/New folder").exists());
    assert!(fixture.path("Locked/read.txt").is_file());
    drop(locked);

    test.window.navigate(TRASH_URI).expect("navigate to trash");
    test.wait_for_listing("trash");
    assert!(!is_enabled(&test, "new-folder-with-selection"));
}

/// parity: OPS-052
#[gtk::test]
fn new_folder_with_selection_uses_next_numbered_folder() {
    let fixture = Fixture::empty();
    std::fs::create_dir(fixture.path("New folder")).expect("existing folder");
    fixture.write("New folder/stay.txt");
    fixture.write("move.txt");
    let test = TestWindow::open(&fixture.uri());
    test.set_linux_file_manager_commands(true);

    select_names(&test, &["move.txt"]);
    wait_until_active(&test);
    test.activate("new-folder-with-selection", None);

    let field = name_editor(&test);
    assert_eq!(field.text(), "New folder (2)");
    assert!(fixture.path("New folder (2)/move.txt").is_file());
    assert!(fixture.path("New folder/stay.txt").is_file());
}
