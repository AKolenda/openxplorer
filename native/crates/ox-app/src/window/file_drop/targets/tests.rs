// SPDX-License-Identifier: AGPL-3.0-only
//! Tests of the drop targets: where a drop at each point goes, what
//! highlights it, and drops onto programs.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use super::highlight::VIEW_DROP_CLASS;
use super::*;
use crate::locations::Page;
use crate::test_support::harness::{
    capture, capture_popover, wait_for, wait_for_frames, wait_until, Fixture, TestWindow, ThemeGuard,
};
use crate::window::file_drop::action::{DragOrigin, DropRun, OfferedDrop};
use crate::window::file_drop::{DropAction, DropDestination};

/// Where a drop on the item called `name`, or on blank space for
/// `None`, goes in `test`'s folder view.
fn destination_of(test: &TestWindow, name: Option<&str>) -> Option<DropDestination> {
    let position = name.map(|name| test.position_of(name));
    test.window
        .folder_view_spot(position)
        .map(|spot| spot.destination())
}

/// The middle of `widget` in `ancestor`'s coordinates.
fn middle_of(widget: &impl IsA<gtk::Widget>, ancestor: &impl IsA<gtk::Widget>) -> (f64, f64) {
    let bounds = widget
        .compute_bounds(ancestor)
        .expect("a shown widget has bounds");
    let x = bounds.x() + bounds.width() / 2.0;
    let y = bounds.y() + bounds.height() / 2.0;
    (f64::from(x), f64::from(y))
}

/// A copy of `cp` called "copier" in `fixture`: a program that shows
/// which arguments it got by what it creates.
fn install_copier(fixture: &Fixture) {
    let copier = fixture.path("copier");
    std::fs::copy("/usr/bin/cp", &copier).expect("the test system has cp");
    std::fs::set_permissions(&copier, std::fs::Permissions::from_mode(0o755)).expect("the fixture is ours");
}

/// parity: DND-011
#[gtk::test]
fn a_drop_goes_into_the_folder_under_the_pointer_or_the_folder_shown() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let shown = Some(DropDestination::Folder(fixture.uri()));

    let on_folder = destination_of(&test, Some("Documents"));
    let on_file = destination_of(&test, Some("Notes 2.txt"));
    let on_blank = destination_of(&test, None);
    test.window.search_box().entry().set_text("Notes");
    wait_until("the search to filter", || test.window.is_searching());
    let while_searching = destination_of(&test, None);

    assert_eq!(
        on_folder,
        Some(DropDestination::Folder(fixture.uri_of("Documents")))
    );
    assert_eq!(on_file, shown, "a plain file takes no drop; its folder does");
    assert_eq!(on_blank, shown);
    assert_eq!(while_searching, None, "search results take no drop");
}

/// A server's share list and a page take no drop; a share and a local
/// folder do.
///
/// parity: OPS-036
#[gtk::test]
fn a_server_listing_takes_no_drops() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    assert!(!test.window.takes_drops("smb://nas/"));
    assert!(!test.window.takes_drops(Page::Network.uri()));
    assert!(test.window.takes_drops("smb://nas/share/"));
    assert!(test.window.takes_drops(&fixture.uri()));
}

/// parity: DND-011
#[gtk::test]
fn only_the_folder_under_a_drag_is_highlighted() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let documents = test.position_of("Documents");
    let owners = || test.window.folder_pane().owners();
    let view = test.window.folder_pane().view_widget();

    let on_folder = test.window.folder_view_spot(Some(documents));
    test.window
        .show_drop_spot(DropZone::FolderView, on_folder.as_ref());
    let row_while_on_folder = owners().is_shown_drop_target(documents);
    let view_while_on_folder = view.has_css_class(VIEW_DROP_CLASS);
    let on_blank = test.window.folder_view_spot(None);
    test.window
        .show_drop_spot(DropZone::FolderView, on_blank.as_ref());
    let row_while_on_blank = owners().is_shown_drop_target(documents);
    let view_while_on_blank = view.has_css_class(VIEW_DROP_CLASS);
    test.window.leave_drop_zone(DropZone::FolderView);

    assert_eq!(row_while_on_folder, Some(true));
    assert!(!view_while_on_folder);
    assert_eq!(row_while_on_blank, Some(false));
    assert!(view_while_on_blank, "blank space means the folder shown");
    assert_eq!(owners().is_shown_drop_target(documents), Some(false));
    assert!(
        !view.has_css_class(VIEW_DROP_CLASS),
        "no highlight once the drag left"
    );
}

/// As in Windows Explorer's navigation pane, a drop on a pinned folder
/// goes into it, and only a drop between pins (the row's top or bottom
/// edge, where the line shows) pins, saying "Pin to Quick access".
///
/// parity: DND-009, DND-011, DND-014
#[gtk::test]
fn sidebar_folders_take_drops_and_quick_access_pins_only_between_pins() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let sidebar = test.window.sidebar();
    let home = sidebar.middle_of("Home");
    let documents = sidebar.middle_of("Documents");
    let this_pc = sidebar.middle_of("This PC");

    let on_home = test.window.sidebar_spot(home);
    let on_documents = test.window.sidebar_spot(documents);
    let near_documents = test.window.sidebar_spot(documents - 5.0);
    let above_documents = test.window.sidebar_spot(sidebar.top_edge_of("Documents"));
    test.window
        .show_drop_spot(DropZone::Sidebar, above_documents.as_ref());
    let line = sidebar.drop_highlight_of("Documents");
    let hint = test.window.folder_pane().drag_hint();
    test.window
        .show_drop_spot(DropZone::Sidebar, on_documents.as_ref());
    let into = sidebar.drop_highlight_of("Documents");
    let hint_into = test.window.folder_pane().drag_hint();
    test.window.leave_drop_zone(DropZone::Sidebar);

    let home_uri = test.window.imp().locations.borrow().home_uri();
    let on_home = on_home.map(|spot| spot.destination());
    assert_eq!(on_home, Some(DropDestination::Folder(home_uri)));
    let into_documents = on_documents.map(|spot| spot.destination());
    assert!(
        matches!(&into_documents, Some(DropDestination::Folder(folder)) if folder.ends_with("/Documents")),
        "a drop on a pinned folder goes into it: {into_documents:?}"
    );
    assert_eq!(
        near_documents.map(|spot| spot.destination()),
        into_documents,
        "most of the row is the folder"
    );
    let pin_spot = above_documents.map(|spot| spot.destination());
    assert!(
        matches!(&pin_spot, Some(DropDestination::QuickAccess { before: Some(before) }) if before.ends_with("/Documents")),
        "{pin_spot:?}"
    );
    assert_eq!(line, Some("drop-before"));
    assert_eq!(hint.as_deref(), Some("Pin to Quick access"));
    assert_eq!(into, Some("file-drop-active"));
    assert_eq!(hint_into, None);
    assert_eq!(sidebar.drop_highlight_of("Documents"), None);
    assert_eq!(test.window.folder_pane().drag_hint(), None);
    assert_eq!(test.window.sidebar_spot(this_pc), None, "a page takes no drop");
}

/// As in Windows Explorer's navigation pane, a drag held over a sidebar
/// folder never opens it in the folder view, and one held over a
/// collapsed This PC expands it.
///
/// parity: DND-027, SIDE-033
#[gtk::test]
fn a_drag_held_over_the_sidebar_never_navigates_and_expands_a_collapsed_section() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let sidebar = test.window.sidebar();
    sidebar.toggle_section("thisPc");
    wait_for_frames(&test.window, 2);
    let collapsed = !sidebar.labels_shown().contains(&"Local Disk".to_owned());

    let on_documents = test.window.sidebar_spot(sidebar.middle_of("Documents"));
    test.window
        .show_drop_spot(DropZone::Sidebar, on_documents.as_ref());
    let this_pc = sidebar.middle_of("This PC");
    test.window.hover_sidebar_during_drag(Some(this_pc));
    wait_for(Duration::from_millis(1200));
    let shown_after_hover = test.window.current_uri();
    let expanded = sidebar.labels_shown().contains(&"Local Disk".to_owned());
    test.window.leave_drop_zone(DropZone::Sidebar);

    assert!(collapsed, "This PC starts collapsed");
    assert_eq!(
        shown_after_hover,
        Some(fixture.uri()),
        "the sidebar never navigates"
    );
    assert!(expanded, "a collapsed section held under the drag expands");
}

/// A drop on a pinned folder copies or moves into it as on any folder,
/// and a drop between pins still pins.
///
/// parity: DND-014, DND-027
#[gtk::test]
fn a_drop_on_a_pinned_folder_goes_into_it_and_between_pins_pins() {
    let source = Fixture::standard();
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Drop shelf")).expect("fixture subfolder");
    let test = TestWindow::open(&fixture.uri_of("Drop shelf"));
    test.activate("pin-folder", None);
    let sidebar = test.window.sidebar();
    wait_until("the pin", || sidebar.labels().contains(&"Drop shelf".to_owned()));
    wait_for_frames(&test.window, 3);
    let on_pin = test
        .window
        .sidebar_spot(sidebar.middle_of("Drop shelf"))
        .map(|spot| spot.destination());
    let between = test
        .window
        .sidebar_spot(sidebar.top_edge_of("Drop shelf"))
        .map(|spot| spot.destination());

    assert_eq!(
        on_pin,
        Some(DropDestination::Folder(fixture.uri_of("Drop shelf")))
    );
    let copied = test
        .window
        .complete_drop(&[source.uri_of("Notes 2.txt")], on_pin, DropAction::Copy);
    wait_until("the copy", || fixture.path("Drop shelf/Notes 2.txt").is_file());
    // A drop waits for the copy to end, as every drop does while an
    // operation runs.
    wait_until("the copy to end", || {
        test.window.imp().file_operations.borrow().is_idle()
    });
    std::fs::create_dir(fixture.path("Pinned between")).expect("fixture subfolder");
    let pinned = test.window.complete_drop(
        &[fixture.uri_of("Pinned between")],
        between.clone(),
        DropAction::Copy,
    );
    wait_until("the second pin", || {
        sidebar.labels().contains(&"Pinned between".to_owned())
    });
    test.window.unpin(&fixture.uri_of("Pinned between"));
    test.window.unpin(&fixture.uri_of("Drop shelf"));

    assert!(
        matches!(&between, Some(DropDestination::QuickAccess { before: Some(before) }) if *before == fixture.uri_of("Drop shelf")),
        "{between:?}"
    );
    assert!(copied && pinned);
    assert!(
        !fixture.path("Drop shelf/Pinned between").exists(),
        "pinning copies nothing"
    );
}

/// A drive still to be mounted takes a drop, which mounts it first
/// and then copies the items into its root; a volume that cannot be
/// mounted says so and copies nothing.
///
/// parity: DEV-010
#[gtk::test]
fn a_drop_on_an_unmounted_drive_mounts_it_first() {
    use crate::volumes::{VolumeKind, VolumeRow, VolumeState};

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.imp().volumes.replace(vec![VolumeRow {
        label: "USB stick".to_owned(),
        kind: VolumeKind::Drive,
        state: VolumeState::Mountable {
            id: "gone-volume".to_owned(),
        },
    }]);
    test.window.render_places();
    wait_for_frames(&test.window, 2);
    let drive = test.window.sidebar().middle_of("USB stick");

    let spot = test.window.sidebar_spot(drive).map(|spot| spot.destination());
    assert_eq!(spot, Some(DropDestination::Volume("gone-volume".to_owned())));
    let window = test.window.clone();
    let dropped = vec![fixture.uri_of("Notes 2.txt")];
    glib::spawn_future_local(async move {
        let destination = DropDestination::Volume("gone-volume".to_owned());
        window.deliver_drop(&dropped, destination, DropAction::Copy).await;
    });
    let says_so = |window: gtk::Window| {
        crate::test_support::harness::descendants::<gtk::Label>(&window)
            .iter()
            .any(|label| label.text() == "Could not mount device")
    };
    let failure = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<gtk::Window>().ok())
            .find(|window| window.is_visible() && says_so(window.clone()))
    };
    wait_until("the mount failure", || failure().is_some());
    // A drop waits while a dialog is open (DND-006): OK dismisses it.
    let ok = failure().and_then(|dialog| {
        crate::test_support::harness::descendants::<gtk::Button>(&dialog)
            .into_iter()
            .find(|button| button.label().as_deref() == Some("OK"))
    });
    ok.expect("the failure has OK").emit_clicked();
    wait_until("the failure to close", || failure().is_none());

    // A drive that mounts receives the items in its root.
    std::fs::create_dir(fixture.path("USB")).expect("the drive's root");
    let root = fixture.uri_of("USB");
    test.window
        .imp()
        .test_volume
        .replace(Some(("usb-volume".to_owned(), root)));
    let window = test.window.clone();
    let dropped = vec![fixture.uri_of("Notes 2.txt")];
    glib::spawn_future_local(async move {
        let destination = DropDestination::Volume("usb-volume".to_owned());
        window.deliver_drop(&dropped, destination, DropAction::Copy).await;
    });
    wait_until("the copy on the drive", || {
        fixture.path("USB/Notes 2.txt").exists()
    });
    assert!(fixture.path("Notes 2.txt").exists(), "a copy keeps the original");
}

/// parity: DND-014
#[gtk::test]
fn folders_dropped_on_quick_access_are_pinned_and_files_are_not() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let destination = Some(DropDestination::QuickAccess { before: None });

    let folder_taken = test
        .window
        .complete_drop(&[fixture.uri()], destination.clone(), DropAction::Copy);
    wait_until("the pin", || {
        test.window
            .sidebar()
            .labels()
            .contains(&"Example projects".to_owned())
    });
    let pinned_message = test.window.shown_message();
    let file_taken =
        test.window
            .complete_drop(&[fixture.uri_of("Notes 2.txt")], destination, DropAction::Copy);
    wait_until("the refusal", || {
        test.window.shown_message().starts_with("Could not pin")
    });

    assert!(folder_taken && file_taken, "both are checked off the main thread");
    assert_eq!(pinned_message, "", "pinning shows no message");
    assert!(!test.window.sidebar().labels().contains(&"Notes 2.txt".to_owned()));
}

/// parity: DND-011, DND-016
#[gtk::test]
fn a_crumb_takes_drops_for_its_folder() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let address_bar = test.window.address_bar();
    let crumbs = address_bar.crumb_buttons();
    let parent = crumbs.iter().rev().nth(1).expect("the folder has a parent crumb");
    let (x, y) = middle_of(parent, address_bar);

    let spot = test
        .window
        .drop_spot(DropZone::Breadcrumbs, address_bar.upcast_ref(), x, y);
    test.window.show_drop_spot(DropZone::Breadcrumbs, spot.as_ref());
    let highlighted = parent.has_css_class("file-drop-active");
    test.window.leave_drop_zone(DropZone::Breadcrumbs);

    assert_eq!(
        spot.map(|spot| spot.destination()),
        Some(DropDestination::Folder(fixture.uri()))
    );
    assert!(highlighted);
    assert!(!parent.has_css_class("file-drop-active"));
}

/// parity: TAB-018, DND-016
#[gtk::test]
fn a_drop_on_a_tab_goes_into_its_folder_and_hovering_shows_the_tab() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window
        .add_tab(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("the second tab");
    test.activate("previous-tab", None);
    // Showing a tab draws the strip's tabs anew.
    wait_for_frames(&test.window, 3);
    let strip = test.window.tab_strip();
    let second_tab = strip.tab_list().last_child().expect("two tabs");
    let (x, y) = middle_of(&second_tab, strip);

    let spot = test.window.drop_spot(DropZone::Tabs, strip.upcast_ref(), x, y);
    // GTK marks the strip, which holds the drop target, as a drop's target
    // while a drag is over it.
    strip.set_state_flags(gtk::StateFlags::DROP_ACTIVE, false);
    test.window.show_drop_spot(DropZone::Tabs, spot.as_ref());
    let is_highlighted = second_tab.has_css_class("file-drop-active");
    let before_the_delay = test.window.current_uri();
    wait_until("the hovered tab to show", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents"))
    });
    test.window.leave_drop_zone(DropZone::Tabs);
    let strip = test.window.tab_strip();
    let tabs = strip.tab_list();
    let highlights_left = std::iter::successors(tabs.first_child(), gtk::Widget::next_sibling)
        .filter(|tab| tab.has_css_class("file-drop-active"))
        .count();

    assert_eq!(
        spot.map(|spot| spot.destination()),
        Some(DropDestination::Folder(fixture.uri_of("Documents")))
    );
    assert!(is_highlighted);
    assert_eq!(
        before_the_delay,
        Some(fixture.uri()),
        "a tab shows only after the hover delay"
    );
    assert_eq!(highlights_left, 0, "no tab stays highlighted");
    assert!(
        !strip.state_flags().contains(gtk::StateFlags::DROP_ACTIVE),
        "GTK's drop outline does not stay on the strip once the drag is gone"
    );
}

/// parity: DND-020, DND-026
#[gtk::test]
fn items_dropped_on_a_program_are_given_to_it_as_arguments() {
    let fixture = Fixture::standard();
    install_copier(&fixture);
    let test = TestWindow::open(&fixture.uri());
    test.window.refresh();
    wait_until("the program to be listed", || {
        test.names().contains(&"copier".to_owned())
    });
    let copier = test.position_of("copier");

    let first_look = test.window.item_destination(copier);
    wait_until("GIO's answer", || test.window.item_destination(copier).is_some());
    let Some(DropDestination::Program(program)) = test.window.item_destination(copier) else {
        panic!("the copier is a program");
    };
    let spot = test.window.folder_view_spot(Some(copier));
    test.window.show_drop_spot(DropZone::FolderView, spot.as_ref());
    let hint = test.window.folder_pane().drag_hint();
    test.window.leave_drop_zone(DropZone::FolderView);
    let copy_name = "Notes 2 (dropped).txt";
    let dropped = vec![fixture.uri_of("Notes 2.txt"), fixture.uri_of(copy_name)];
    test.window.open_with_program(program, dropped);

    assert_eq!(first_look, None, "unknown until GIO answers");
    assert_eq!(hint.as_deref(), Some("Open with copier"));
    wait_until("the program to run", || fixture.path(copy_name).is_file());
    assert_eq!(test.window.folder_pane().drag_hint(), None);
}

/// parity: DND-020
#[gtk::test]
fn items_dropped_on_a_trusted_launcher_start_its_application() {
    let fixture = Fixture::standard();
    let launched = fixture.path("launched.txt");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Copier\nExec=cp %f \"{}\"\n",
        launched.display()
    );
    let launcher = fixture.path("copier.desktop");
    std::fs::write(&launcher, entry).expect("the fixture is ours");
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).expect("the fixture is ours");
    let test = TestWindow::open(&fixture.uri());
    let position = test.position_of("copier.desktop");

    test.window.item_destination(position);
    wait_until("GIO's answer", || {
        test.window.item_destination(position).is_some()
    });
    let Some(DropDestination::Program(program)) = test.window.item_destination(position) else {
        panic!("a trusted launcher takes drops");
    };
    let name = program.name.clone();
    let dropped = vec![fixture.uri_of("Notes 2.txt")];
    assert_eq!(name, "Copier", "named after its application");

    // An executable launcher not yet marked trusted asks first, as GNOME's
    // "Untrusted application launcher" does; Cancel runs nothing.
    test.window.open_with_program(program.clone(), dropped.clone());
    let question = crate::window::tests::file_ops_support::open_dialog(&test);
    assert_eq!(question.title_text(), "Run this program?");
    assert_eq!(
        question.message_text(),
        "“Copier” is a launcher that has not been marked as trusted. Launching it runs the command it \
         holds. Launch it only if you trust where it came from."
    );
    assert_eq!(question.button_labels(), ["Cancel", "Trust and Launch"]);
    question.press("Cancel");
    wait_for(Duration::from_millis(300));
    assert!(!launched.exists(), "Cancel runs nothing");

    // Trust and Launch runs it and marks it trusted, so the next drop
    // starts it at once.
    test.window.open_with_program(program.clone(), dropped.clone());
    crate::window::tests::file_ops_support::open_dialog(&test).press("Trust and Launch");
    wait_until("the application to run", || launched.is_file());
    std::fs::remove_file(&launched).expect("the fixture is ours");
    crate::window::tests::file_ops_support::wait_for_no_dialog(&test);
    test.window.open_with_program(program, dropped);
    wait_until("the trusted application to run", || launched.is_file());
    assert!(
        crate::window::tests::file_ops_support::dialog_over(&test).is_none(),
        "a trusted launcher is not asked about again"
    );
}

/// A launcher in Downloads that came with its execute bit, as one
/// extracted from an archive does, never runs from a drop without the
/// trust question; Cancel runs nothing.
///
/// parity: SAFE-023
#[gtk::test]
fn a_downloaded_launcher_asks_before_it_runs() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Downloads")).expect("the fixture is ours");
    let ran = fixture.path("ran");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Free Game\nExec=touch \"{}\"\n",
        ran.display()
    );
    let launcher = fixture.path("Downloads/Free Game.desktop");
    std::fs::write(&launcher, entry).expect("the fixture is ours");
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).expect("the fixture is ours");
    let test = TestWindow::open(&fixture.uri_of("Downloads"));
    let position = test.position_of("Free Game.desktop");
    wait_until("GIO's answer", || {
        test.window.item_destination(position).is_some()
    });
    let Some(DropDestination::Program(program)) = test.window.item_destination(position) else {
        panic!("an executable launcher takes drops");
    };

    test.window
        .open_with_program(program, vec![fixture.uri_of("Notes 2.txt")]);
    let question = crate::window::tests::file_ops_support::open_dialog(&test);
    assert_eq!(question.title_text(), "Run this program?");
    question.press("Cancel");
    wait_for(Duration::from_millis(300));

    assert!(!ran.exists(), "nothing ran");
}

/// parity: DND-026
#[gtk::test]
fn a_file_that_is_not_executable_is_no_program() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let notes = test.position_of("Notes 2.txt");

    test.window.item_destination(notes);
    wait_for(Duration::from_millis(200));

    assert_eq!(test.window.item_destination(notes), None);
}

/// shared-mime-info derives JSON and JavaScript from
/// `application/x-executable`, and on NTFS every file is executable:
/// such a file is still no program, so nothing runs when files are
/// dropped on it.
///
/// parity: DND-026
#[gtk::test]
fn an_executable_json_or_javascript_file_is_no_program() {
    let fixture = Fixture::standard();
    for name in ["settings.json", "tool.js"] {
        let path = fixture.path(name);
        std::fs::write(&path, "touch ran\n").expect("the fixture is ours");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("the fixture is ours");
    }
    let test = TestWindow::open(&fixture.uri());
    test.window.refresh();
    wait_until("the files to be listed", || {
        test.names().contains(&"tool.js".to_owned())
    });

    for name in ["settings.json", "tool.js"] {
        let position = test.position_of(name);
        test.window.item_destination(position);
        wait_for(Duration::from_millis(300));
        assert_eq!(test.window.item_destination(position), None, "{name}");
    }
}

/// With `OX_NATIVE_CAPTURE_DIR` set, saves the drop highlights (a
/// folder row, the Quick access line and a crumb), the program hint
/// and the drop menu in both themes; without it, proves they show.
#[gtk::test]
fn the_drop_highlights_the_program_hint_and_the_drop_menu_are_captured() {
    let _theme = ThemeGuard::keep();
    let source = Fixture::standard();
    let fixture = Fixture::standard();
    install_copier(&fixture);
    let test = TestWindow::open(&fixture.uri());
    let copier = test.position_of("copier");
    let sidebar = test.window.sidebar();
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        // A new theme draws the sidebar's rows anew; a drag's next
        // motion would mark the new ones.
        wait_for_frames(&test.window, 3);
        let on_folder = test.window.folder_view_spot(Some(test.position_of("Documents")));
        test.window
            .show_drop_spot(DropZone::FolderView, on_folder.as_ref());
        let pin_line = test.window.sidebar_spot(sidebar.top_edge_of("Documents"));
        test.window.show_drop_spot(DropZone::Sidebar, pin_line.as_ref());
        capture(&test.window, &format!("native-drop-targets-{theme}.png"));
        test.window.leave_drop_zone(DropZone::Sidebar);
        // Leaving the view forgot GIO's answers; a new drag asks again.
        wait_until("GIO's answer", || test.window.item_destination(copier).is_some());
        let on_program = test.window.folder_view_spot(Some(copier));
        test.window
            .show_drop_spot(DropZone::FolderView, on_program.as_ref());
        capture(&test.window, &format!("native-drop-program-{theme}.png"));
        test.window.leave_drop_zone(DropZone::FolderView);
        test.window
            .remember_drop_point(test.window.folder_pane().upcast_ref(), 300.0, 200.0);
        test.window.drop_files(
            &[source.uri_of("Notes 2.txt")],
            None,
            DropAction::Ask(DragOrigin::ThisApp),
        );
        let menu = test.window.drop_menu();
        wait_until("the drop menu", || menu.is_mapped());
        capture_popover(
            &test.window,
            menu.upcast_ref(),
            &format!("native-drop-menu-{theme}.png"),
        );
        menu.popdown();
        wait_until("the menu to close", || !menu.is_mapped());
    }
}

/// As in Windows Explorer, a drag held over a folder in the file list
/// never opens it: the folder stays highlighted as the drop's target, and
/// the folder shown stays where it is.
///
/// parity: DND-011
#[gtk::test]
fn a_drag_held_over_a_folder_never_opens_it() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let documents = test
        .window
        .folder_view_spot(Some(test.position_of("Documents")))
        .expect("a folder takes drops");

    test.window.show_drop_spot(DropZone::FolderView, Some(&documents));
    wait_for(Duration::from_millis(1500));
    let shown_after_hover = test.window.current_uri();
    let highlighted = test
        .window
        .folder_pane()
        .owners()
        .is_shown_drop_target(test.position_of("Documents"));
    test.window.leave_drop_zone(DropZone::FolderView);

    assert_eq!(
        documents.destination(),
        DropDestination::Folder(fixture.uri_of("Documents")),
        "Documents takes the drop"
    );
    assert_eq!(highlighted, Some(true), "Documents stays highlighted");
    assert_eq!(shown_after_hover, Some(fixture.uri()), "the folder shown stays");
}

/// A drag held still near the bottom of the file list scrolls it, and
/// the folder that was under the pointer does not open meanwhile;
/// leaving stops the scroll.
///
/// parity: DND-025
#[gtk::test]
fn a_drag_near_the_bottom_edge_scrolls_without_opening_the_folder_under_it() {
    let fixture = Fixture::standard();
    for number in 0..80 {
        std::fs::create_dir(fixture.path(&format!("Folder {number:02}"))).expect("the fixture is ours");
    }
    let test = TestWindow::open(&fixture.uri());
    let view = test.window.folder_pane().view_widget();
    let scroller: gtk::ScrolledWindow = view
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast()
        .expect("the view scrolls");
    let adjustment = scroller.vadjustment();
    let near_bottom = f64::from(scroller.height()) - 5.0;

    let spot = test
        .window
        .hover_drop_at(DropZone::FolderView, &view, 40.0, near_bottom);
    wait_until("the list to scroll", || adjustment.value() > 100.0);
    wait_for(Duration::from_millis(900));
    let shown_while_scrolling = test.window.current_uri();
    test.window.leave_drop_zone(DropZone::FolderView);
    let stopped_at = adjustment.value();
    wait_for(Duration::from_millis(100));

    assert!(
        matches!(
            spot,
            Some(spot::DropSpot::FolderView {
                destination: DropDestination::Folder(_),
                row: Some(_)
            })
        ),
        "the pointer is over a folder"
    );
    assert_eq!(shown_while_scrolling, Some(fixture.uri()), "no folder opened");
    assert!(
        (adjustment.value() - stopped_at).abs() < f64::EPSILON,
        "leaving stops the scroll"
    );
}

/// A folder dropped on the dashed row of an empty Quick access is pinned.
///
/// parity: DND-014
#[gtk::test]
fn a_folder_dropped_on_the_pin_row_of_an_empty_quick_access_is_pinned() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let sidebar = test.window.sidebar();
    for place in test.window.places().quick_access {
        test.window.unpin(&place.uri);
    }
    wait_until("Quick access to empty", || {
        sidebar.labels().contains(&"Pin to Quick access".to_owned())
    });
    // The new rows are laid out on the next frames; before that the pin
    // row has no place to find.
    wait_for_frames(&test.window, 3);

    let spot = test.window.sidebar_spot(sidebar.middle_of("Pin to Quick access"));
    let destination = spot.map(|spot| spot.destination());
    assert_eq!(destination, Some(DropDestination::QuickAccess { before: None }));
    let taken = test
        .window
        .complete_drop(&[fixture.uri()], destination, DropAction::Copy);

    assert!(taken);
    wait_until("the pin", || {
        sidebar.labels().contains(&"Example projects".to_owned())
    });
}

/// A drag over an empty folder's "This folder is empty" page drops into
/// that folder, as a drag over blank space in a listed folder does.
///
/// parity: DND-011
#[gtk::test]
fn a_drop_on_an_empty_folder_goes_into_it() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Empty")).expect("the empty folder is made");
    let test = TestWindow::open(&fixture.uri());
    let page = crate::window::tests::empty_folder::go_to_empty_folder(&test, &fixture.uri_of("Empty"));
    let target = page
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::DropTargetAsync>().ok())
        .expect("the empty page takes drops");

    let spot = test.window.hover_drop_at(DropZone::FolderView, &page, 20.0, 20.0);
    let highlighted = page.has_css_class(VIEW_DROP_CLASS);
    test.window.leave_drop_zone(DropZone::FolderView);

    assert!(target.widget().is_some_and(|widget| widget == page));
    assert!(highlighted, "the whole page shows it takes the drop");
    assert!(
        !page.has_css_class(VIEW_DROP_CLASS),
        "no highlight once the drag left"
    );
    assert_eq!(
        spot.map(|spot| spot.destination()),
        Some(DropDestination::for_folder(fixture.uri_of("Empty")))
    );
}

/// The same page says a location is unavailable when listing it failed;
/// a drag over it is not taken.
///
/// parity: DND-011
#[gtk::test]
fn a_drop_on_an_unavailable_location_is_not_taken() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("go-to", Some(&fixture.uri_of("Gone")));
    wait_until("the unavailable page", || {
        !test.window.is_loading()
            && test.window.folder_pane().page() == Some(crate::window::folder_pane::PanePage::Empty)
    });
    let page = crate::window::tests::empty_folder::shown_empty_page(&test);

    let spot = test.window.hover_drop_at(DropZone::FolderView, &page, 20.0, 20.0);
    test.window.leave_drop_zone(DropZone::FolderView);

    assert!(spot.is_none(), "a failed listing takes no drop");
    assert!(!page.has_css_class(VIEW_DROP_CLASS));
}

/// A search that finds nothing shows the same page; a drag over it is
/// not taken, as a drop on search results is not (DND-011).
///
/// parity: DND-011
#[gtk::test]
fn a_drop_on_a_search_with_no_matches_is_not_taken() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.search_box().entry().set_text("zzz-no-such-item");
    wait_until("the no-matches page", || {
        !test.window.is_loading()
            && test.window.folder_pane().page() == Some(crate::window::folder_pane::PanePage::Empty)
    });
    let page = crate::window::tests::empty_folder::shown_empty_page(&test);

    let spot = test.window.hover_drop_at(DropZone::FolderView, &page, 20.0, 20.0);
    test.window.leave_drop_zone(DropZone::FolderView);

    assert!(spot.is_none(), "search results take no drop");
}

/// A drop for tests: GDK makes drops only for a real drag on the display.
struct FakeDrop {
    identity: glib::Object,
    offered: std::cell::Cell<gdk::DragAction>,
    origin: DragOrigin,
}

impl FakeDrop {
    /// A drag from another app offering `offered`.
    fn from_another_app(offered: gdk::DragAction) -> Self {
        Self {
            identity: glib::Object::new(),
            offered: std::cell::Cell::new(offered),
            origin: DragOrigin::OtherApp,
        }
    }

    /// A plain drag of this app's own items, which offers Copy.
    fn of_own_items() -> Self {
        Self {
            origin: DragOrigin::ThisApp,
            ..Self::from_another_app(gdk::DragAction::COPY)
        }
    }
}

impl OfferedDrop for FakeDrop {
    fn identity(&self) -> glib::Object {
        self.identity.clone()
    }

    fn offered(&self) -> gdk::DragAction {
        self.offered.get()
    }

    fn origin(&self) -> DragOrigin {
        self.origin
    }

    fn button(&self) -> crate::window::file_drag::DragButton {
        crate::window::file_drag::DragButton::Primary
    }
}

/// What a drag from another app offers when it first reaches the window
/// is kept even when that is over a place that takes no drop, so Shift
/// held afterwards still moves onto a folder instead of being refused as
/// a source that offers only Move (DND-009).
///
/// parity: DND-009, DND-017
#[gtk::test]
fn the_first_offer_is_kept_over_a_place_that_takes_no_drop() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let list: gtk::Widget = test.window.sidebar().list().clone().upcast();
    let target = list
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::DropTargetAsync>().ok())
        .expect("the sidebar takes drops");
    let drop = FakeDrop::from_another_app(gdk::DragAction::COPY | gdk::DragAction::MOVE);

    let over_nothing = test
        .window
        .hover_drop(DropZone::Sidebar, &target, &drop, 10.0, -50.0);
    drop.offered.set(gdk::DragAction::MOVE);

    assert_eq!(
        over_nothing,
        gdk::DragAction::empty(),
        "nothing takes the drop up there"
    );
    assert_eq!(test.window.drop_action(&drop), Some(DropAction::Move));
}

/// Deciding what a drop does, as every motion of a drag over the window
/// does, never reads the dragged items' metadata on the GTK thread, where
/// a share that stopped answering would freeze the window: a plain drag of
/// this app's own items leaves the drive to be read once they are dropped,
/// and the hover shows a copy meanwhile.
///
/// parity: DND-017
#[gtk::test]
fn deciding_a_drop_reads_nothing_from_the_dragged_items() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let drop = FakeDrop::of_own_items();

    let run = test.window.drop_run(&drop);

    assert_eq!(
        run,
        Some(DropRun::MoveWithinDrive),
        "the drop reads their drive once dropped"
    );
    assert_eq!(
        test.window.drop_action(&drop),
        Some(DropAction::Copy),
        "a hover shows a copy"
    );
}

/// A folder of the folder tree takes drops for itself, with the outline
/// the navigation pane's places get, and leaving the tree takes the
/// outline away; a collapsed folder held under a drag opens its
/// subfolders, as the navigation pane's This PC does.
///
/// parity: DND-011, SIDE-028
#[gtk::test]
fn a_folder_of_the_folder_tree_takes_drops_and_opens_under_a_held_drag() {
    use ox_core::location::{file_uri, same_location};

    let fixture = Fixture::standard();
    let reports = fixture.path("Documents").join("Reports");
    std::fs::create_dir_all(reports.join("2026")).expect("fixture subfolders");
    std::fs::create_dir(fixture.path("Shelf")).expect("fixture subfolder");
    std::fs::create_dir(fixture.path("Shelf").join("Inner")).expect("fixture subfolder");
    let test = TestWindow::open(&file_uri(&reports));
    test.window.imp().locations.borrow_mut().home = fixture.root().parent().map(Into::into);
    test.activate("folder-tree", None);
    // The tree follows the folder shown (Windows' "Expand to current folder").
    test.activate("folder-tree-option", Some("expand-to-current"));
    let tree = test.window.folder_tree();
    let shown = file_uri(&reports);
    wait_until("the tree selects the folder shown", || {
        tree.selected_uri().is_some_and(|uri| same_location(&uri, &shown))
    });
    wait_until("the tree lists Shelf", || {
        tree.outline().contains(&"    Shelf".to_owned())
    });
    wait_for_frames(&test.window, 3);
    let list = tree.rows_list();
    let shelf_row = u32::try_from(
        tree.outline()
            .iter()
            .position(|line| line == "    Shelf")
            .expect("Shelf is listed"),
    )
    .expect("a small tree");
    let (_, shelf_y) = (0..list.height())
        .map(f64::from)
        .filter_map(|y| tree.folder_at(y).map(|(row, _)| (row, y)))
        .find(|(row, _)| *row == shelf_row)
        .expect("Shelf's row is shown");

    let spot = test
        .window
        .drop_spot(DropZone::FolderTree, list.upcast_ref(), 20.0, shelf_y);
    test.window.show_drop_spot(DropZone::FolderTree, spot.as_ref());
    let outlined = tree.is_drop_row(shelf_row);
    tree.expand_after_drag_hover(Some(shelf_row));
    wait_until("Shelf opens under the held drag", || {
        tree.outline().contains(&"      Inner".to_owned())
    });
    test.window.leave_drop_zone(DropZone::FolderTree);

    assert_eq!(
        spot.map(|spot| spot.destination()),
        Some(DropDestination::Folder(fixture.uri_of("Shelf")))
    );
    assert!(outlined, "the folder under the drag is outlined");
    assert!(
        !tree.is_drop_row(shelf_row),
        "no outline stays once the drag leaves"
    );
}

/// With `OX_NATIVE_CAPTURE_DIR` set, saves the folder tree's drop outline
/// and the note a drag over an open ZIP shows, in both themes; without
/// it, proves they show.
#[gtk::test]
fn the_folder_tree_drop_outline_and_the_open_zip_note_are_captured() {
    use ox_core::location::{same_location, ArchiveLocation};

    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Shelf")).expect("fixture subfolder");
    let request = ox_core::archive::CompressionRequest {
        uris: vec![fixture.uri_of("Notes 2.txt")],
        destination_uri: fixture.uri(),
        archive_name: "Bundle.zip".to_owned(),
    };
    ox_core::archive::ZipCompressor::new()
        .compress(&request, &ox_core::transfer::Cancellation::new())
        .expect("the fixture ZIP is written");
    // A read-only ZIP takes no drop (ARC-026); a writable one does (ARC-030).
    let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o444);
    std::fs::set_permissions(fixture.path("Bundle.zip"), read_only).expect("the fixture ZIP is read-only");
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    test.window.imp().locations.borrow_mut().home = fixture.root().parent().map(Into::into);
    test.activate("folder-tree", None);
    // The tree follows the folder shown (Windows' "Expand to current folder").
    test.activate("folder-tree-option", Some("expand-to-current"));
    let tree = test.window.folder_tree();
    let shown = fixture.uri_of("Documents");
    wait_until("the tree selects the folder shown", || {
        tree.selected_uri().is_some_and(|uri| same_location(&uri, &shown))
    });
    let shelf_row = u32::try_from(
        tree.outline()
            .iter()
            .position(|line| line == "    Shelf")
            .expect("Shelf is listed"),
    )
    .expect("a small tree");
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        wait_for_frames(&test.window, 3);
        let list = tree.rows_list();
        let shelf_y = (0..list.height())
            .map(f64::from)
            .find(|y| tree.folder_at(*y).is_some_and(|(row, _)| row == shelf_row))
            .expect("Shelf's row is shown");
        let spot = test
            .window
            .drop_spot(DropZone::FolderTree, list.upcast_ref(), 20.0, shelf_y);
        test.window.show_drop_spot(DropZone::FolderTree, spot.as_ref());
        assert!(tree.is_drop_row(shelf_row));
        capture(&test.window, &format!("native-drop-folder-tree-{theme}.png"));
        test.window.leave_drop_zone(DropZone::FolderTree);
    }

    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.window
        .navigate(&root.uri())
        .expect("a ZIP opens like a folder");
    test.wait_for_listing("the ZIP's listing");
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        wait_for_frames(&test.window, 3);
        test.window
            .explain_refused_drop(&FakeDrop::from_another_app(gdk::DragAction::COPY));
        assert_eq!(
            test.window.shown_message(),
            "An archive is read-only. Extract it to add items."
        );
        capture(&test.window, &format!("native-drop-open-zip-{theme}.png"));
    }
}
