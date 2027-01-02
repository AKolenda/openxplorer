// SPDX-License-Identifier: AGPL-3.0-only
//! A ZIP opened like a folder in a real window (ARC-026): browsing it in
//! the tab, its read-only commands, Extract all in the bar, copying and
//! dragging items out, and typing a path through it.
//!
//! With `OX_NATIVE_CAPTURE_DIR` set, this also saves
//! `native-zip-folder.png`.

use std::fs;

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gdk, gio};
use ox_core::archive::{CompressionRequest, ZipCompressor};
use ox_core::location::ArchiveLocation;
use ox_core::settings::{PreferencesUpdate, ZipOpening};
use ox_core::transfer::Cancellation;

use super::archives::{fixture_with_zip, mark_encrypted, opening_zips_in_the_window};
use super::file_ops_support::is_enabled;
use super::item_dialogs::texts;
use crate::test_support::harness::{capture, descendants, wait_until, Fixture, TestWindow};

/// A window on `fixture` that opens ZIPs like folders.
pub(super) fn opening_zips_as_folders(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    let choose = PreferencesUpdate {
        zip_opening: Some(ZipOpening::Folder),
        ..PreferencesUpdate::default()
    };
    test.context
        .update_preferences(choose, |result| result.expect("saved"));
    wait_until("the preference", || {
        test.context.settings_data().preferences.zip_opening == ZipOpening::Folder
    });
    test
}

/// Opens `Bundle.zip` from the folder and waits for its listing.
pub(super) fn open_bundle(test: &TestWindow, fixture: &Fixture) -> ArchiveLocation {
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.select_named("Bundle.zip");
    test.activate("open", None);
    wait_until("the ZIP in the tab", || {
        test.window.current_uri() == Some(root.uri())
    });
    test.wait_for_listing("the ZIP's listing");
    root
}

/// The command bar's Extract all button.
fn extract_button(test: &TestWindow) -> gtk::Button {
    descendants::<gtk::Button>(&test.window)
        .into_iter()
        .find(|button| button.has_css_class("extract-command"))
        .expect("the bar has Extract all")
}

/// Opening a ZIP shows it in the tab like a folder: its items, folders
/// opening in the tab, Up through it and out of it, Extract all in the
/// bar, and nothing that would change it.
///
/// parity: ARC-026
#[gtk::test]
fn a_zip_opens_in_the_tab_like_a_folder() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    assert!(!extract_button(&test).is_visible(), "only inside a ZIP");
    let root = open_bundle(&test, &fixture);

    assert!(test.shown_dialog().is_none(), "no pop-up window");
    assert_eq!(test.names(), ["Docs", "readme.txt"]);
    assert!(extract_button(&test).is_visible());
    assert!(is_enabled(&test, "extract-all"));
    assert!(!is_enabled(&test, "new-folder"), "a ZIP is read-only");
    test.select_named("readme.txt");
    assert!(is_enabled(&test, "copy"));
    for changing in ["cut", "rename", "trash", "delete"] {
        assert!(!is_enabled(&test, changing), "{changing}");
    }
    capture(&test.window, "native-zip-folder.png");

    test.select_named("Docs");
    test.activate("open", None);
    let docs = root.member("Docs/");
    wait_until("the folder inside", || {
        test.window.current_uri() == Some(docs.uri())
    });
    test.wait_for_listing("the folder's listing");
    assert_eq!(test.names(), ["a.txt"]);
    test.activate("up", None);
    wait_until("the ZIP's root", || test.window.current_uri() == Some(root.uri()));
    test.activate("up", None);
    wait_until("out of the ZIP", || {
        test.window.current_uri() == Some(fixture.uri())
    });
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    assert!(!extract_button(&test).is_visible(), "no ZIP selected or open");
}

/// With "Double-clicking a ZIP" set to "In split view", a ZIP opens like
/// a folder in the other pane, which splits the tab, and the folder it is
/// in stays beside it; a second ZIP opens in the same other pane. Without
/// split view offered, it opens in the tab.
///
/// parity: ARC-026, VIEW-059
#[gtk::test]
fn a_zip_opens_beside_in_split_view_when_chosen() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    let choose = PreferencesUpdate {
        zip_opening: Some(ZipOpening::Split),
        ..PreferencesUpdate::default()
    };
    test.context
        .update_preferences(choose, |result| result.expect("saved"));
    wait_until("the preference", || {
        test.context.settings_data().preferences.zip_opening == ZipOpening::Split
    });
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.select_named("Bundle.zip");
    test.activate("open", None);
    wait_until("the ZIP beside", || test.window.current_uri() == Some(root.uri()));
    test.wait_for_listing("the ZIP's listing");

    assert!(test.shown_dialog().is_none(), "no pop-up window");
    assert_eq!(test.names(), ["Docs", "readme.txt"]);
    assert_eq!(
        test.window.beside_uri(),
        Some(fixture.uri()),
        "its folder stays beside"
    );
    assert_eq!(test.window.tab_count(), 1);

    // From the folder's pane again, the ZIP opens in the same other pane.
    test.window.activate_pane(test.window.active_side().other());
    test.wait_for_listing("the folder");
    test.select_named("Bundle.zip");
    test.activate("open", None);
    wait_until("the ZIP beside again", || {
        test.window.current_uri() == Some(root.uri())
    });
    assert_eq!(test.window.beside_uri(), Some(fixture.uri()));
    assert_eq!(test.window.tab_count(), 1, "no third pane or new tab");
}

/// Delete and Shift+Delete on items inside a ZIP that can be changed ask
/// the app's question before a permanent delete, with its caption, for a
/// file, a folder and several items; No keeps them and Yes deletes them
/// from the ZIP.
///
/// parity: ARC-030, OPS-016
#[gtk::test]
fn deleting_inside_a_zip_asks_the_permanent_delete_question() {
    use super::file_ops_support::{open_dialog, select_names, wait_for_no_dialog};

    let fixture = fixture_with_zip();
    let writable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    fs::set_permissions(fixture.path("Bundle.zip"), writable).expect("a ZIP that can be changed");
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);

    let asked = |names: &[&str], action: &str| {
        select_names(&test, names);
        test.activate(action, None);
        let dialog = open_dialog(&test);
        super::file_ops_support::assert_windows_message_box(dialog.upcast_ref(), "Yes");
        let asked = (dialog.title_text(), dialog.message_text(), dialog.button_labels());
        dialog.press("No");
        wait_for_no_dialog(&test);
        asked
    };
    let buttons = vec!["Yes".to_owned(), "No".to_owned()];
    assert_eq!(
        asked(&["readme.txt"], "trash"),
        (
            "Delete File".to_owned(),
            "Are you sure you want to permanently delete this file?".to_owned(),
            buttons.clone()
        )
    );
    assert_eq!(
        asked(&["Docs"], "delete-permanently"),
        (
            "Delete Folder".to_owned(),
            "Are you sure you want to permanently delete this folder?".to_owned(),
            buttons.clone()
        )
    );
    assert_eq!(
        asked(&["Docs", "readme.txt"], "trash"),
        (
            "Delete Multiple Items".to_owned(),
            "Are you sure you want to permanently delete these 2 items?".to_owned(),
            buttons
        )
    );
    assert_eq!(test.names(), ["Docs", "readme.txt"], "No keeps the items");

    select_names(&test, &["readme.txt"]);
    test.activate("trash", None);
    open_dialog(&test).press("Yes");
    wait_until("the file to leave the ZIP", || test.names() == ["Docs"]);
}

/// Selecting a ZIP shows Extract all in the bar, as Explorer does, with
/// either way of opening ZIPs; selecting anything else hides it.
///
/// parity: ARC-026
#[gtk::test]
fn selecting_a_zip_shows_extract_all_in_the_bar() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    assert!(!extract_button(&test).is_visible());

    test.select_named("Bundle.zip");
    assert!(extract_button(&test).is_visible());
    test.select_named("Notes 2.txt");
    assert!(!extract_button(&test).is_visible());
    test.select_named("Bundle.zip");
    extract_button(&test).emit_clicked();

    let frame = test.wait_for_dialog("the Extract dialog");
    assert_eq!(frame.title(), "Extract Bundle.zip");
}

/// Extract all in the bar opens the Extract dialog for the ZIP shown.
///
/// parity: ARC-026
#[gtk::test]
fn extract_all_in_the_bar_extracts_the_zip_shown() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);

    extract_button(&test).emit_clicked();

    let frame = test.wait_for_dialog("the Extract dialog");
    let field = descendants::<gtk::Entry>(&frame).remove(0);
    assert_eq!(field.text(), format!("{}/Bundle", fixture.root().display()));
    assert!(texts(&frame)
        .iter()
        .any(|text| text == "Files will be extracted to this folder"));
}

/// Copy extracts the selected items and puts the copies on the
/// clipboard; Paste in a real folder copies them there. Cut is refused.
///
/// parity: ARC-026
#[gtk::test]
fn copied_items_paste_as_real_files() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);
    test.select_named("readme.txt");

    // Ctrl+X runs Cut even while the command is off, to say why.
    test.window.copy_selection(ox_core::clipboard::ClipboardMode::Cut);
    assert!(test.window.shown_message().contains("read-only"));
    test.activate("copy", None);
    wait_until("the copies on the clipboard", || {
        copied_uris(&test).is_some_and(|uris| uris.ends_with("/readme.txt"))
    });

    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    let pasted = fixture.path("Documents/readme.txt");
    wait_until("the pasted file", || pasted.exists());
    assert_eq!(fs::read(&pasted).expect("pasted"), b"read me");
}

/// Writes `Large.zip` into `fixture`, holding `large.bin`, and shows it in
/// a window that opens ZIPs like folders. The member is random bytes,
/// stored: large enough that Cancel comes long before its extraction could
/// end, and never refused as a ZIP bomb.
fn open_large_zip(fixture: &Fixture) -> TestWindow {
    let script = "import os, sys, zipfile\n\
                  with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_STORED) as archive:\n\
                  \x20   archive.writestr('large.bin', os.urandom(64 << 20))\n";
    let status = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(fixture.path("Large.zip"))
        .status()
        .expect("Python 3 writes the fixture archive");
    assert!(status.success());
    let test = opening_zips_as_folders(fixture);
    let root = ArchiveLocation::root(&fixture.uri_of("Large.zip"));
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP's listing");
    test
}

/// Cancel while Copy extracts the selection out of a ZIP just stops, as in
/// Windows Explorer: no message follows.
///
/// parity: ARC-026
#[gtk::test]
fn cancelling_a_copy_out_of_a_zip_says_nothing() {
    let fixture = Fixture::standard();
    let test = open_large_zip(&fixture);
    test.select_named("large.bin");

    test.activate("copy", None);
    wait_until("the extraction to start", || {
        test.window.transfer_panel().is_busy()
    });
    test.window.transfer_panel().cancel();
    wait_until("the extraction to stop", || {
        !test.window.transfer_panel().is_busy()
    });
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));

    assert_eq!(test.window.shown_message(), "", "nothing is said after Cancel");
}

/// Cancel while a drop in this app waits for the copies of an item dragged
/// out of a ZIP refuses the drop without a word, as in Windows Explorer.
///
/// parity: ARC-026
#[gtk::test]
fn cancelling_a_drag_out_of_a_zip_says_nothing() {
    use crate::window::file_drop::{DropAction, DropDestination, DropRun};

    let fixture = Fixture::standard();
    let test = open_large_zip(&fixture);
    let content = test
        .window
        .drag_content_for(test.position_of("large.bin"))
        .expect("a drag")
        .downcast::<crate::window::zip_copies::ZipDragContent>()
        .expect("the drag of items inside a ZIP");
    let destination = DropDestination::Folder(fixture.uri_of("Documents"));
    let shown = test.window.current_uri();
    let finished = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = std::rc::Rc::clone(&finished);
    let window = test.window.clone();
    gtk::glib::spawn_future_local(async move {
        window
            .take_zip_drag(
                &content,
                shown.as_deref(),
                destination,
                DropRun::Run(DropAction::Copy),
            )
            .await;
        done.set(true);
    });

    wait_until("the extraction to start", || {
        test.window.transfer_panel().is_busy()
    });
    test.window.transfer_panel().cancel();
    wait_until("the drop to end", || finished.get());
    test.window.end_file_drag();

    assert_eq!(test.window.shown_message(), "", "nothing is said after Cancel");
    assert!(
        !fixture.path("Documents/large.bin").exists(),
        "nothing was dropped"
    );
}

/// A drag of items inside a ZIP offers a file list that is made only when
/// the drop asks for it, and names real copies.
///
/// parity: ARC-026
#[gtk::test]
fn a_drag_offers_copies_made_when_the_drop_asks() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);
    let position = test.position_of("Docs");

    let before = copy_folders();
    let content: gdk::ContentProvider = test.window.drag_content_for(position).expect("a drag");
    assert!(content.formats().contain_mime_type("text/uri-list"));
    assert_eq!(
        copy_folders(),
        before,
        "nothing is extracted before the drop asks"
    );
    let every_modifier = gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK;
    assert_eq!(
        crate::window::file_drag::drag_actions(
            &content,
            crate::window::file_drag::DragButton::Primary,
            every_modifier,
        ),
        gdk::DragAction::COPY,
        "never a link to a copy that lasts a day, nor the menu that offers one"
    );

    // Two requests at once, as a drop target that reads on hover and on
    // drop may make: one extraction answers both.
    let streams = [
        gio::MemoryOutputStream::new_resizable(),
        gio::MemoryOutputStream::new_resizable(),
    ];
    let finished = std::rc::Rc::new(std::cell::Cell::new(0));
    for stream in &streams {
        let done = std::rc::Rc::clone(&finished);
        let request = content.write_mime_type_future("text/uri-list", stream, gtk::glib::Priority::DEFAULT);
        gtk::glib::spawn_future_local(async move {
            request.await.expect("the file list");
            done.set(done.get() + 1);
        });
    }
    wait_until("the copies", || finished.get() == 2);
    let lists: Vec<String> = streams
        .iter()
        .map(|stream| String::from_utf8(stream.steal_as_bytes().to_vec()).expect("text"))
        .collect();
    assert_eq!(lists[0], lists[1], "the same copies");
    let uri = lists[0].lines().next().expect("one item").trim().to_owned();
    let copy = gio::File::for_uri(&uri).path().expect("a local copy");
    assert!(copy.ends_with("Docs"));
    assert_eq!(fs::read(copy.join("a.txt")).expect("copied"), b"first");
    assert!(
        crate::window::zip_copies::is_zip_copy(&uri),
        "a copy, never pinned"
    );
    assert_eq!(copy_folders().len(), before.len() + 1, "one extraction");
}

/// A drop of items dragged out of a ZIP in this app takes the copies
/// straight from the drag, and refuses to link to them.
///
/// parity: ARC-026
#[gtk::test]
fn a_drop_in_the_app_copies_out_of_a_zip_and_never_links() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);
    let content = test
        .window
        .drag_content_for(test.position_of("readme.txt"))
        .expect("a drag")
        .downcast::<crate::window::zip_copies::ZipDragContent>()
        .expect("the drag of items inside a ZIP");
    let copies = std::rc::Rc::new(std::cell::RefCell::new(None));
    let made = std::rc::Rc::clone(&copies);
    gtk::glib::spawn_future_local(async move {
        made.replace(Some(content.copies().await));
    });
    wait_until("the copies", || copies.borrow().is_some());
    let copies = copies.take().expect("made").expect("the copies");
    test.window.end_file_drag();
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");

    let linked = test
        .window
        .drop_files(&copies, None, crate::window::file_drop::DropAction::Link);
    assert!(!linked);
    assert_eq!(
        test.window.shown_message(),
        "Items from an archive cannot be linked. Copy or move them instead."
    );
    assert!(test
        .window
        .drop_files(&copies, None, crate::window::file_drop::DropAction::Copy));
    let dropped = fixture.path("Documents/readme.txt");
    wait_until("the copied file", || dropped.exists());
    assert!(!dropped.is_symlink());
    assert_eq!(fs::read(&dropped).expect("copied"), b"read me");
}

/// The names of the folders of copies taken out of ZIPs so far.
fn copy_folders() -> std::collections::BTreeSet<String> {
    fs::read_dir(ox_core::archive::copies_root())
        .map(|children| {
            children
                .filter_map(Result::ok)
                .map(|child| child.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("copy-"))
                .collect()
        })
        .unwrap_or_default()
}

/// A ZIP whose name GIO and the canonical form escape differently opens
/// too.
///
/// parity: ARC-026
#[gtk::test]
fn a_zip_named_with_brackets_opens_like_a_folder() {
    let fixture = fixture_with_zip();
    fs::rename(fixture.path("Bundle.zip"), fixture.path("Bundle (1).zip")).expect("renamed");
    let test = opening_zips_as_folders(&fixture);
    test.wait_for_listing("the folder");
    test.select_named("Bundle (1).zip");
    test.activate("open", None);
    wait_until("the ZIP in the tab", || {
        test.window
            .current_uri()
            .is_some_and(|uri| ox_core::location::is_archive_location(&uri))
    });
    test.wait_for_listing("the ZIP's listing");
    assert_eq!(test.names(), ["Docs", "readme.txt"]);
}

/// A ZIP in a folder whose name is not UTF-8 opens like any other, and a
/// folder in it; Up leads back to that very folder.
///
/// parity: ARC-026
#[gtk::test]
fn a_zip_in_a_folder_with_an_unreadable_name_opens_like_a_folder() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = fixture_with_zip();
    let folder = fixture
        .path("x")
        .with_file_name(std::ffi::OsStr::from_bytes(b"Fold\xe9r"));
    fs::create_dir(&folder).expect("a folder");
    fs::rename(fixture.path("Bundle.zip"), folder.join("Bundle.zip")).expect("moved");
    let test = opening_zips_as_folders(&fixture);
    let folder_uri = ox_core::location::file_uri(&folder);
    test.window.navigate_or_report(&folder_uri);
    wait_until("the folder", || {
        test.window.current_uri().as_ref() == Some(&folder_uri) && !test.window.is_loading()
    });
    test.select_named("Bundle.zip");
    test.activate("open", None);
    wait_until("the ZIP in the tab", || {
        let shown = test.window.current_uri();
        shown.is_some_and(|uri| ox_core::location::is_archive_location(&uri))
    });
    test.wait_for_listing("the ZIP's listing");
    assert_eq!(test.names(), ["Docs", "readme.txt"]);
    test.select_named("Docs");
    test.activate("open", None);
    test.wait_for_listing("the folder in the ZIP");
    let inside = test.window.current_uri().expect("a location");
    let shown = ox_core::location::LocationContext::default().display_location(&inside);
    assert_eq!(test.window.resolve_address(&shown), Ok(inside), "{shown}");
    test.activate("up", None);
    test.wait_for_listing("the ZIP again");
    test.activate("up", None);
    wait_until("the folder again", || {
        test.window.current_uri().as_ref() == Some(&folder_uri) && !test.window.is_loading()
    });
}

/// A ZIP whose names separate folders with backslashes, as some Windows
/// tools write them, shows those folders in the tab.
///
/// parity: ARC-004, ARC-026
#[gtk::test]
fn a_zip_written_with_backslashes_shows_its_folders() {
    let fixture = Fixture::standard();
    let script = "import sys, zipfile\n\
        with zipfile.ZipFile(sys.argv[1], 'w') as z:\n\
        \x20   z.writestr('Harbor\\\\Charts\\\\north.txt', 'North channel')\n\
        \x20   z.writestr('Harbor\\\\tides.txt', 'High water at noon.')\n";
    let written = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(fixture.path("Made on Windows.zip"))
        .status()
        .expect("run python3");
    assert!(written.success());
    let test = opening_zips_as_folders(&fixture);
    test.wait_for_listing("the folder");
    test.select_named("Made on Windows.zip");
    test.activate("open", None);
    wait_until("the ZIP in the tab", || {
        test.window
            .current_uri()
            .is_some_and(|uri| ox_core::location::is_archive_location(&uri))
    });
    test.wait_for_listing("the ZIP's listing");
    assert_eq!(test.names(), ["Harbor"]);
    assert_eq!(test.window.shown_message(), "", "nothing hidden");

    test.select_named("Harbor");
    test.activate("open", None);
    wait_until("the folder inside", || test.names() == ["Charts", "tides.txt"]);
    crate::test_support::harness::capture_in_both_themes(&test.window, "native-zip-backslash");
}

/// A path typed through the ZIP to a file opens its folder with the file
/// selected.
///
/// parity: ARC-026
#[gtk::test]
fn a_path_to_a_file_inside_selects_it() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    let typed = format!("{}/Bundle.zip/Docs/a.txt", fixture.root().display());

    test.window.navigate(&typed).expect("a path through the ZIP");

    let docs = ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).member("Docs/");
    wait_until("the file's folder", || {
        test.window.current_uri() == Some(docs.uri())
    });
    test.wait_for_listing("the folder's listing");
    wait_until("the file selected", || test.selected_names() == ["a.txt"]);
}

/// The address bar shows a path through the ZIP, and typing one opens
/// the folder inside it.
///
/// parity: ARC-026
#[gtk::test]
fn a_path_through_the_zip_opens_the_folder_inside() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    let typed = format!("{}/Bundle.zip/Docs", fixture.root().display());

    test.window.submit_address(&typed);

    let docs = ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).member("Docs/");
    wait_until("the folder inside", || {
        test.window.current_uri() == Some(docs.uri())
    });
    test.wait_for_listing("the folder's listing");
    assert_eq!(test.names(), ["a.txt"]);
}

/// A folder the ZIP does not have is not found, as a missing folder on
/// disk is, rather than listed as an empty folder.
///
/// parity: ARC-026
#[gtk::test]
fn a_folder_the_zip_does_not_have_is_not_found() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    let typed = format!("{}/Bundle.zip/Nope", fixture.root().display());

    test.window.navigate(&typed).expect("a path through the ZIP");

    let missing = ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).member("Nope/");
    assert_eq!(test.window.current_uri(), Some(missing.uri()));
    test.wait_for_listing("the listing");
    assert_eq!(
        test.window.load_error(),
        Some(ox_core::entry::EntryError::NotFound("Nope".to_owned()).to_string())
    );
}

/// A ZIP listing that leaves out unsafe names says so in the message
/// line, as the Compressed folder window says it under its list.
///
/// parity: ARC-004, ARC-026
#[gtk::test]
fn hidden_members_are_announced_in_the_message_line() {
    let fixture = fixture_with_zip();
    // A path that climbs out is never shown. (A backslash would now read
    // as a folder separator, as Windows tools write it.)
    let script = "import sys, zipfile\n\
        with zipfile.ZipFile(sys.argv[1], 'w') as z:\n\
        \x20   z.writestr('../escape.txt', 'hidden')\n";
    let written = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(fixture.path("Unsafe.zip"))
        .status()
        .expect("run python3");
    assert!(written.success());
    let test = opening_zips_as_folders(&fixture);

    let root = ArchiveLocation::root(&fixture.uri_of("Unsafe.zip"));
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP's listing");

    assert!(test.names().is_empty());
    assert_eq!(test.window.shown_message(), "1 unsafe name or link is hidden.");
}

/// Writes `Linked.zip` into `fixture` with Python's `zipfile`: a folder
/// `Docs` holding `a.txt` and a link to it, and a link at the top, the
/// way `zip --symlinks` stores them.
fn write_zip_with_links(fixture: &Fixture) {
    let script = "import sys, zipfile\n\
                  def link(archive, name, target):\n\
                  \x20   info = zipfile.ZipInfo(name); info.create_system = 3\n\
                  \x20   info.external_attr = (0o120777 << 16)\n\
                  \x20   archive.writestr(info, target)\n\
                  with zipfile.ZipFile(sys.argv[1], 'w') as archive:\n\
                  \x20   archive.writestr('Docs/a.txt', 'first')\n\
                  \x20   link(archive, 'Docs/shortcut', 'a.txt')\n\
                  \x20   link(archive, 'top-link', '/etc/passwd')\n\
                  \x20   archive.writestr('notes.txt', 'notes')\n";
    let status = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(fixture.path("Linked.zip"))
        .status()
        .expect("Python 3 writes the fixture archive");
    assert!(status.success());
}

/// A link elsewhere in a ZIP no longer stops copying other files out of
/// it, and a link inside a copied folder is left out with a note; the
/// rest pastes as real files (ARC-026).
///
/// parity: ARC-026
#[gtk::test]
fn a_link_in_the_zip_does_not_stop_copying_other_items_out() {
    let fixture = fixture_with_zip();
    write_zip_with_links(&fixture);
    let test = opening_zips_as_folders(&fixture);
    let root = ArchiveLocation::root(&fixture.uri_of("Linked.zip"));
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP's listing");
    assert_eq!(test.names(), ["Docs", "notes.txt"], "the links are hidden");

    let listing_notice = test.window.shown_message();
    test.select_named("notes.txt");
    test.activate("copy", None);
    wait_until("the copy on the clipboard", || {
        copied_uris(&test).is_some_and(|uris| uris.ends_with("/notes.txt"))
    });
    assert_eq!(
        test.window.shown_message(),
        listing_notice,
        "a whole copy says nothing"
    );

    test.select_named("Docs");
    test.activate("copy", None);
    wait_until("the copies on the clipboard", || {
        copied_uris(&test).is_some_and(|uris| uris.ends_with("/Docs"))
    });
    assert_eq!(
        test.window.shown_message(),
        "1 link or special file inside was left out."
    );

    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    let pasted = fixture.path("Documents/Docs/a.txt");
    wait_until("the pasted folder", || pasted.exists());
    assert_eq!(fs::read(&pasted).expect("pasted"), b"first");
    assert!(fs::symlink_metadata(fixture.path("Documents/Docs/shortcut")).is_err());
}

/// The one URI the window's clipboard holds as a URI list, if any.
fn copied_uris(test: &TestWindow) -> Option<String> {
    let clipboard = test.window.clipboard();
    let bytes = gtk::glib::MainContext::default().block_on(async {
        let (stream, _) = clipboard
            .read_future(&["text/uri-list"], gtk::glib::Priority::DEFAULT)
            .await
            .ok()?;
        stream
            .read_bytes_future(4096, gtk::glib::Priority::DEFAULT)
            .await
            .ok()
    })?;
    Some(String::from_utf8_lossy(&bytes).trim_end().to_owned())
}

/// A ZIP another app hands to this one is browsed even with "Open
/// archives as folders" off, so it opens like a folder when ZIPs do.
///
/// parity: ARC-026
#[gtk::test]
fn a_zip_handed_in_opens_like_a_folder_when_zips_do() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    let browse_off = PreferencesUpdate {
        browse_archives: Some(false),
        ..PreferencesUpdate::default()
    };
    test.context
        .update_preferences(browse_off, |result| result.expect("saved"));
    wait_until("the preference", || {
        !test.context.settings_data().preferences.browse_archives
    });

    test.window.open_locations(vec![fixture.uri_of("Bundle.zip")]);

    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    wait_until("the ZIP in the tab", || {
        test.window.current_uri() == Some(root.uri())
    });
}

/// Now that ZIPs open in the tab by default, a corrupt ZIP says there why
/// it cannot be listed, and a file in a password ZIP asks for the
/// password, as in Windows 11.
///
/// parity: ARC-005, ARC-009, ARC-026
#[gtk::test]
fn a_corrupt_or_password_zip_says_why_in_the_tab() {
    let fixture = fixture_with_zip();
    fs::write(fixture.path("Broken.zip"), b"not a zip").expect("fixture file");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Broken.zip");
    test.activate("open", None);
    let broken = ArchiveLocation::root(&fixture.uri_of("Broken.zip"));
    wait_until("the broken ZIP in the tab", || {
        test.window.current_uri() == Some(broken.uri())
    });
    test.wait_for_listing("the refusal");
    let error = test.window.load_error().expect("the tab says why");
    assert_eq!(error, "The Compressed (zipped) Folder is invalid.");

    mark_encrypted(&fixture.path("Bundle.zip"));
    let test = TestWindow::open(&fixture.uri());
    open_bundle(&test, &fixture);
    test.select_named("readme.txt");
    test.activate("open", None);
    let question = super::file_ops_support::open_dialog(&test);
    assert_eq!(question.title_text(), "Password needed");
    question.press("Cancel");
    super::file_ops_support::wait_for_no_dialog(&test);
    assert!(test.context.recorded_launches().is_empty());
}

/// ZIPs open in the tab like folders by default, as in Windows Explorer;
/// "In a pop-up window" keeps the Compressed folder window.
///
/// parity: ARC-026
#[gtk::test]
fn zips_open_like_folders_by_default() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    assert_eq!(
        test.context.settings_data().preferences.zip_opening,
        ZipOpening::Folder
    );
    open_bundle(&test, &fixture);
    assert!(test.shown_dialog().is_none(), "no window over the tab");

    let test = opening_zips_in_the_window(&fixture);
    test.select_named("Bundle.zip");
    test.activate("open", None);
    test.wait_for_dialog("the Compressed folder window");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// With "In a pop-up window" a path typed through a ZIP stays a path,
/// which names no folder: the tab stays where it was.
///
/// parity: ARC-026
#[gtk::test]
fn a_path_through_a_zip_stays_a_path_with_the_pop_up_window() {
    let fixture = fixture_with_zip();
    let test = opening_zips_in_the_window(&fixture);
    test.wait_for_listing("the folder");
    let typed = format!("{}/Bundle.zip/Docs", fixture.root().display());

    test.window.submit_address(&typed);

    wait_until("the refusal", || !test.window.shown_message().is_empty());
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// Inside a ZIP the menus offer only what applies to a read-only folder,
/// as Explorer's do.
///
/// parity: ARC-026
#[gtk::test]
fn the_menus_inside_a_zip_are_short() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    super::context_menus::choose_menu_style(&test, ox_core::settings::ContextMenu::Win11);
    open_bundle(&test, &fixture);
    let position = test.position_of("readme.txt");
    test.window.right_click(Some(position));
    assert_eq!(
        test.window.context_menu().row_labels(),
        [
            "Open",
            "-",
            "Cut",
            "Copy",
            "Copy as path",
            "-",
            "Delete",
            "-",
            "Extract all…",
            "-",
            "Properties"
        ]
    );
    test.window.context_menu().popdown();
    test.window.right_click(None);
    assert_eq!(
        test.window.context_menu().row_labels(),
        [
            "View",
            "Sort by",
            "Group by",
            "Refresh",
            "-",
            "Extract all…",
            "-",
            "Show more options"
        ]
    );
}

/// A file inside a ZIP opened with a double-click goes to its application
/// as a private copy, which is removed once the application has had time
/// to read it: the copies are in the runtime folder, in memory until
/// logout, and every double-click left one behind before.
///
/// parity: ARC-026
#[gtk::test]
fn a_copy_opened_from_a_zip_is_removed_later() {
    let fixture = fixture_with_zip();
    let test = opening_zips_as_folders(&fixture);
    open_bundle(&test, &fixture);
    crate::window::zip_folder::keep_copies_for_tests(Some(std::time::Duration::from_millis(300)));

    test.select_named("readme.txt");
    test.activate("open", None);
    wait_until("the copy to be handed to its application", || {
        !test.context.recorded_launches().is_empty()
    });
    let launched = test
        .context
        .recorded_launches()
        .last()
        .cloned()
        .expect("a launch");
    let copy = gio::File::for_uri(&launched).path().expect("a local copy");
    let folder = copy.parent().expect("its private folder").to_path_buf();
    let removed = || !folder.exists();
    assert!(copy.is_file(), "the copy is there while its application opens it");

    wait_until("the copy to be removed", removed);
    crate::window::zip_folder::keep_copies_for_tests(None);
}

/// Writes `name` into `fixture`: a TAR holding `Docs/a.txt` and
/// `readme.txt`, compressed as its ending says, with Python's `tarfile`
/// (and Zstandard with ruzstd, which `tarfile` lacks before Python 3.14).
pub(super) fn write_tar_named(fixture: &Fixture, name: &str) {
    let endings = [
        (".tar.gz", "w:gz"),
        (".tgz", "w:gz"),
        (".tar.bz2", "w:bz2"),
        (".tar.xz", "w:xz"),
    ];
    let mode = endings
        .iter()
        .find(|(ending, _)| name.ends_with(ending))
        .map_or("w", |(_, mode)| *mode);
    let script = "import io, sys, tarfile\n\
                  with tarfile.open(sys.argv[1], sys.argv[2]) as archive:\n\
                  \x20   folder = tarfile.TarInfo('Docs'); folder.type = tarfile.DIRTYPE\n\
                  \x20   archive.addfile(folder)\n\
                  \x20   for path, data in (('Docs/a.txt', b'first'), ('readme.txt', b'read me')):\n\
                  \x20       member = tarfile.TarInfo(path); member.size = len(data)\n\
                  \x20       archive.addfile(member, io.BytesIO(data))\n";
    let path = fixture.path(name);
    let status = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(&path)
        .arg(mode)
        .status()
        .expect("Python 3 writes the fixture archive");
    assert!(status.success());
    if name.rsplit_once('.').is_some_and(|(_, ending)| ending == "zst") {
        let plain = fs::read(&path).expect("the plain TAR");
        let compressed =
            ruzstd::encoding::compress_to_vec(plain.as_slice(), ruzstd::encoding::CompressionLevel::Fastest);
        fs::write(&path, compressed).expect("the .tar.zst");
    }
}

/// An opened archive has one name: the tab, the window's title and the
/// address bar's crumb all read its real file name, "Bundle.tar.gz",
/// while known extensions are hidden (the default) too.
///
/// parity: ARC-026, VIEW-069
#[gtk::test]
fn an_opened_archive_is_named_the_same_in_the_tab_and_the_address_bar() {
    let fixture = Fixture::standard();
    write_tar_named(&fixture, "Bundle.tar.gz");
    let test = opening_zips_as_folders(&fixture);
    test.wait_for_listing("the folder");
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.tar.gz"));
    test.window.navigate(&root.uri()).expect("the archive");
    test.wait_for_listing("the archive's listing");

    let crumbs: Vec<String> = test
        .window
        .address_bar()
        .crumb_buttons()
        .iter()
        .filter_map(ButtonExt::label)
        .map(|label| label.to_string())
        .collect();
    assert_eq!(
        crumbs.last().map(String::as_str),
        Some("Bundle.tar.gz"),
        "{crumbs:?}"
    );
    let title = test.window.title().map(String::from).unwrap_or_default();
    assert!(
        title.starts_with("Bundle.tar.gz "),
        "the window's title: {title:?}"
    );
}

/// Every kind of TAR the app reads opens in the tab like a ZIP, as
/// Windows 11 reads .tar, .tar.gz, .tgz, .tar.bz2, .tar.xz and .tar.zst
/// itself: no pop-up window, and Up leaves it. Folders inside open in the
/// tab too, checked in the plain TAR.
///
/// parity: ARC-022, ARC-026
#[gtk::test]
fn tar_archives_open_in_the_tab_like_a_folder() {
    let fixture = Fixture::standard();
    let names = [
        "Bundle.tar",
        "Bundle.tar.gz",
        "Bundle.tgz",
        "Bundle.tar.bz2",
        "Bundle.tar.xz",
        "Bundle.tar.zst",
    ];
    for name in names {
        write_tar_named(&fixture, name);
    }
    let test = opening_zips_as_folders(&fixture);
    test.wait_for_listing("the folder");
    for name in names {
        let root = ArchiveLocation::root(&fixture.uri_of(name));
        test.select_named(name);
        test.activate("open", None);
        wait_until(name, || test.window.current_uri() == Some(root.uri()));
        test.wait_for_listing("the archive's listing");
        assert!(test.shown_dialog().is_none(), "{name}: no pop-up window");
        assert_eq!(test.names(), ["Docs", "readme.txt"], "{name}");
        assert!(extract_button(&test).is_visible(), "{name}");

        // Past the listing, every compression is browsed the same way.
        if name == "Bundle.tar" {
            test.select_named("Docs");
            test.activate("open", None);
            let docs = root.member("Docs/");
            wait_until("the folder inside", || {
                test.window.current_uri() == Some(docs.uri())
            });
            test.wait_for_listing("the folder's listing");
            assert_eq!(test.names(), ["a.txt"], "{name}");
            test.activate("up", None);
            wait_until("the root", || test.window.current_uri() == Some(root.uri()));
        }
        test.activate("up", None);
        wait_until("out of the archive", || {
            test.window.current_uri() == Some(fixture.uri())
        });
        test.wait_for_listing("the folder");
    }
}

/// Writes a picture of 400 × 200 pixels to `path`.
fn write_picture(path: &std::path::Path) {
    let picture = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 400, 200)
        .expect("a picture");
    picture.fill(0x3366_99ff);
    picture.savev(path, "png", &[]).expect("the picture is written");
}

/// A picture inside a ZIP shows its contents as one in a folder does: its
/// thumbnail, the Details pane's preview with its dimensions, and the
/// quick preview.
///
/// parity: ARC-026, VIEW-057, PROP-011
#[gtk::test]
fn a_picture_inside_a_zip_has_a_thumbnail_and_previews() {
    let fixture = Fixture::standard();
    write_picture(&fixture.path("Harbour.png"));
    let request = CompressionRequest {
        uris: vec![fixture.uri_of("Harbour.png")],
        destination_uri: fixture.uri(),
        archive_name: "Bundle.zip".to_owned(),
    };
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .expect("the fixture ZIP is written");
    let test = opening_zips_as_folders(&fixture);
    let root = open_bundle(&test, &fixture);
    let uri = root.member("Harbour.png").uri();

    let entry = test
        .window
        .folder_model()
        .item(test.position_of("Harbour.png"))
        .expect("the picture's row")
        .entry()
        .clone();
    assert_eq!(entry.uri, uri);
    let request = crate::thumbnails::PreviewRequest::for_entry(&entry, 96).expect("a type");
    let thumbnail = gtk::glib::MainContext::default()
        .block_on(crate::thumbnails::preview(request))
        .expect("a thumbnail");
    assert_eq!((thumbnail.width(), thumbnail.height()), (96, 48));

    let pane = test.window.details_pane();
    if !pane.is_visible() {
        test.activate("details-pane", None);
    }
    test.select_named("Harbour.png");
    wait_until("the picture in the Details pane", || {
        pane.shows_media_of(&uri) && pane.shown_picture_size().is_some()
    });
    assert!(pane
        .shown_properties()
        .iter()
        .any(|row| row.name == "Dimensions" && row.value == "400 × 200 pixels"));

    assert!(test.window.open_quick_preview(test.position_of("Harbour.png")));
    wait_until("the picture in the quick preview", || {
        test.window.quick_preview_shows() == Some(crate::window::quick_preview::Shows::Picture)
    });
}

/// A window keeps what a large compressed TAR holds for the next folder
/// in it, shows the new contents once another file has replaced it, and
/// keeps nothing after it closes.
///
/// parity: ARC-003, ARC-026
#[gtk::test]
fn a_replaced_archive_shows_its_new_contents() {
    let fixture = Fixture::standard();
    let path = fixture.path("Large.tar.gz");
    let write = |name: &str| {
        let script = "import io, os, sys, tarfile\n\
                      with tarfile.open(sys.argv[1] + '.new', 'w:gz', compresslevel=1) as archive:\n\
                      \x20   for path, data in (('Docs/' + sys.argv[2], b'first'), ('fog.bin', os.urandom(1 << 21))):\n\
                      \x20       member = tarfile.TarInfo(path); member.size = len(data)\n\
                      \x20       archive.addfile(member, io.BytesIO(data))\n\
                      os.replace(sys.argv[1] + '.new', sys.argv[1])\n";
        let status = std::process::Command::new("python3")
            .args(["-c", script])
            .arg(&path)
            .arg(name)
            .status()
            .expect("Python 3 writes the archive");
        assert!(status.success());
    };
    write("a.txt");
    let test = opening_zips_as_folders(&fixture);
    test.wait_for_listing("the folder");
    let kept = || format!("{:?}", test.window.imp().kept_archive.borrow());
    let show = |uri: &str| {
        test.window.navigate(uri).expect("a folder in the archive");
        test.wait_for_listing("its listing");
        test.names()
    };
    let root = ArchiveLocation::root(&fixture.uri_of("Large.tar.gz"));
    let docs = root.member("Docs/").uri();
    assert_eq!(show(&root.uri()), ["Docs", "fog.bin"]);
    assert_eq!(kept(), "KeptIndex { is_empty: false }");
    assert_eq!(show(&docs), ["a.txt"]);

    write("b.txt");
    assert_eq!(show(&root.uri()), ["Docs", "fog.bin"]);
    assert_eq!(show(&docs), ["b.txt"]);
    assert_eq!(kept(), "KeptIndex { is_empty: false }");
    test.window.close();
    wait_until("nothing kept", || kept() == "KeptIndex { is_empty: true }");
}
