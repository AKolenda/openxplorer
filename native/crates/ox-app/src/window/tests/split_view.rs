// SPDX-License-Identifier: AGPL-3.0-only
//! Split view and how folders open into tabs: View > Split view, the two
//! panes, a folder
//! opened with modifiers held, and folders dropped beside the tabs.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::test_support::harness::{capture, settle, wait_until, Fixture, TestWindow, STANDARD_NAMES};
use crate::window::session::{PaneSide, TabId};
use crate::window::WindowAction;

/// Split view opens a second pane at the same folder, in front; each
/// pane keeps its own folder, the address follows the active one, and
/// Split view again closes the active pane. With Settings' "Offer split
/// view" off, as in Windows 11, Split view no longer splits, and a split
/// tab, also one a saved session brings back, becomes two tabs next to
/// each other, the left pane's first, each with its own folder and Back
/// history, which the session saves.
///
/// parity: VIEW-059
#[gtk::test]
fn each_pane_keeps_its_folder_and_the_window_follows_the_active_one() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    test.activate("split-view", None);
    let split_state = test.window.window_action_state(WindowAction::SplitView);
    let opened_on = test.window.active_side();
    test.window.navigate_or_report(&fixture.uri_of("Documents"));
    test.wait_for_listing("Documents in the right pane");
    test.window.activate_pane(PaneSide::Start);
    capture(&test.window, "native-split-view.png");
    let left_names = test.names();
    let right_count = test.window.pane_on(PaneSide::End).model().n_items();

    assert_eq!(split_state.and_then(|state| state.get::<bool>()), Some(true));
    assert_eq!(opened_on, PaneSide::End, "the new pane is in front");
    assert!(test.window.imp().end_pane_column.is_visible());
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert_eq!(left_names, STANDARD_NAMES);
    assert_eq!(right_count, 0, "Documents is empty");
    assert_eq!(test.window.tab_count(), 1, "both panes are one tab");

    test.activate("split-view", None);

    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    assert!(!test.window.imp().end_pane_column.is_visible());
    assert_eq!(test.window.active_side(), PaneSide::Start);

    test.activate("split-view", None);
    test.window.navigate_or_report(&fixture.uri());
    test.wait_for_listing("the folder in the new pane");
    let saved_split = test.window.saved_session().expect("tabs to save");
    ox_core::settings::Settings::open(test.settings_directory())
        .update_preferences(&ox_core::settings::PreferencesUpdate {
            offer_split_view: Some(false),
            ..ox_core::settings::PreferencesUpdate::default()
        })
        .expect("the settings file takes the change");
    test.context.reload_settings();
    wait_until("the split tab to become two tabs", || {
        test.window.tab_count() == 2
    });

    assert_eq!(test.window.beside_uri(), None);
    assert_eq!(
        test.window.current_uri(),
        Some(fixture.uri()),
        "the active pane stays in front"
    );
    assert!(!test.window.imp().end_pane_column.is_visible());
    assert_eq!(test.window.active_side(), PaneSide::Start);
    assert!(!test.window.menu_extras().split_view, "View > Split view is gone");
    let documents = fixture.uri_of("Documents");
    let saved = test.window.saved_session().expect("tabs to save");
    let saved_panes: Vec<Vec<(&str, &[String])>> = saved
        .tabs
        .iter()
        .map(|tab| {
            tab.panes
                .iter()
                .map(|pane| (pane.uri.as_str(), pane.history.as_slice()))
                .collect()
        })
        .collect();
    let left_history = [fixture.uri(), documents.clone()];
    let right_history = [documents.clone(), fixture.uri()];
    assert_eq!(
        saved_panes,
        [
            vec![(documents.as_str(), &left_history[..])],
            vec![(fixture.uri().as_str(), &right_history[..])],
        ],
        "the left pane's tab, then the right pane's, each with its Back history"
    );
    assert_eq!(saved.active_tab, 1);
    let restored = crate::window::BrowserWindow::new(
        &crate::test_support::harness::application(),
        test.window.context(),
    );
    restored.restore_session(&saved_split);
    assert_eq!(restored.tab_count(), 2, "a restored split tab is two tabs");
    assert_eq!(restored.beside_uri(), None);
    assert_eq!(restored.current_uri(), Some(fixture.uri()));
    restored.destroy();
    test.activate("split-view", None);
    settle();
    assert_eq!(test.window.beside_uri(), None, "Split view no longer splits");
    let split_state = test.window.window_action_state(WindowAction::SplitView);
    assert_eq!(split_state.and_then(|state| state.get::<bool>()), Some(false));
}

/// Each pane of a split tab has a close button in its caption, which
/// closes that pane whether or not it is active; the other stays, on its
/// own. Not split, the buttons are out of sight.
///
/// parity: VIEW-059
#[gtk::test]
fn each_pane_s_close_button_closes_that_pane() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    assert!(!test.window.imp().start_pane_header.is_visible(), "not split");

    test.activate("split-view", None);
    test.window.navigate_or_report(&fixture.uri_of("Documents"));
    test.wait_for_listing("Documents in the right pane");
    assert_eq!(test.window.active_side(), PaneSide::End);
    assert!(test.window.pane_close_button(PaneSide::Start).is_visible());
    assert!(test.window.pane_close_button(PaneSide::End).is_visible());

    // The buttons live outside the file lists. Shift+Tab reaches each
    // from its own list and Tab leads back into that list.
    crate::test_support::harness::wait_for_frames(&test.window, 3);
    for side in [PaneSide::Start, PaneSide::End] {
        test.window.activate_pane(side);
        test.window.pane_on(side).focus_view();
        let close = test.window.pane_close_button(side);
        assert!(test.window.tab_to_next_stop(true));
        assert!(close.has_focus(), "Shift+Tab reaches {side:?}");
        assert!(test.window.tab_to_next_stop(false));
        assert!(gtk::prelude::GtkWindowExt::focus(&test.window)
            .is_some_and(|focus| focus.is_ancestor(test.window.pane_on(side))));
    }

    // The inactive pane's button closes it, not the active one.
    test.window.pane_close_button(PaneSide::Start).emit_clicked();
    settle();
    assert!(!test.window.imp().end_pane_column.is_visible());
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    assert_eq!(test.window.beside_uri(), None);

    test.activate("split-view", None);
    test.window.navigate_or_report(&fixture.uri());
    test.wait_for_listing("the folder in the new pane");
    test.window.pane_close_button(PaneSide::End).emit_clicked();
    settle();
    assert!(!test.window.imp().end_pane_column.is_visible());
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
    assert_eq!(test.window.tab_count(), 1);
}

/// A split tab moved to a new window, or into another window, takes both
/// panes along, each with its folder and Back history, and the pane that
/// was active stays active: moving a tab never loses one of its folders.
///
/// parity: VIEW-059, TAB-029, TAB-030
#[gtk::test]
fn a_split_tab_moves_to_another_window_with_both_panes() {
    use crate::test_support::harness::OpenedWindows;

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.add_tab(&fixture.uri()).expect("a folder");
    test.wait_for_listing("the second tab");
    test.activate("split-view", None);
    test.window.navigate_or_report(&fixture.uri_of("Documents"));
    test.wait_for_listing("Documents in the right pane");
    test.window.activate_pane(PaneSide::Start);
    settle();
    let moved = test.active_tab().expect("the split tab");

    test.window.move_tab_to_new_window(moved);
    let opened = OpenedWindows::only(&[&test.window]);
    let window = opened.window();
    wait_until("the moved tab to be listed", || window.is_listed());

    let panes = |window: &crate::window::BrowserWindow| {
        let session = window.imp().session.borrow();
        let front = session.active().expect("a tab in front");
        let beside = front
            .beside()
            .map(|pane| (pane.side, pane.uri().to_owned(), pane.history.can_go_back()));
        ((front.side, front.uri().to_owned()), beside)
    };
    let in_new_window = panes(window);
    assert_eq!(window.tab_count(), 1);
    assert_eq!(
        in_new_window,
        (
            (PaneSide::Start, fixture.uri()),
            Some((PaneSide::End, fixture.uri_of("Documents"), true))
        ),
        "both panes came along, the left one still active, the right one with its history"
    );
    assert!(
        window.imp().end_pane_column.is_visible(),
        "the window shows the split"
    );

    // And back into the first window, with the right pane active.
    window.activate_pane(PaneSide::End);
    settle();
    let id = window.imp().session.borrow().active_id().expect("a tab");
    window.move_tab_into_window(id, test.window.id());
    wait_until("the tab to arrive", || test.window.tab_count() == 2);
    assert_eq!(
        panes(&test.window),
        (
            (PaneSide::End, fixture.uri_of("Documents")),
            Some((PaneSide::Start, fixture.uri(), false))
        )
    );
}

/// A split measures the same height whatever width it is given, also
/// just after it opens. Until its first layout with both panes, `GtkPaned`
/// measures the start pane at the divider's own width, however wide the
/// split is asked to be, so a pane taller when narrow (the empty page's
/// message wrapping, counted even while files show) made the split taller
/// for a great width than free of one. GTK's box layout then warned
/// "Expect overlapping widgets", a critical that aborted the dialog tests
/// where only the `DejaVu` fonts are installed.
///
/// parity: VIEW-059
#[gtk::test]
fn a_split_measures_the_same_height_whatever_width_it_is_given() {
    let fixture = Fixture::standard();
    // An empty folder, so the start pane's empty page holds its message.
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    test.wait_for_listing("Documents, which is empty");
    settle();
    let split = test.window.imp().pane_split.get();
    let consistent = |when: &str| {
        let (free, ..) = split.measure(gtk::Orientation::Vertical, -1);
        let (wide, ..) = split.measure(gtk::Orientation::Vertical, 1 << 20);
        assert!(
            wide <= free,
            "{when}, divider at {}: the split needs {wide} px at a great width but reports {free} px",
            split.position()
        );
    };

    test.activate("split-view", None);
    // Before GTK lays the split out, with the divider as far left as the
    // start pane allows.
    split.set_position(1);
    consistent("just opened");

    test.wait_for_listing("the second pane");
    settle();
    for position in [1, split.width() / 2] {
        split.set_position(position);
        crate::test_support::harness::wait_for_frames(&test.window, 4);
        consistent("laid out");
    }
}

/// Scrolling the inactive pane with the wheel does not activate it, but
/// leaving the split tab must still save where that pane was scrolled.
///
/// parity: VIEW-059, TAB-057
#[gtk::test]
fn switching_tabs_keeps_the_inactive_panes_scroll() {
    let fixture = Fixture::with_files(300);
    let test = TestWindow::open(&fixture.uri());
    test.activate("split-view", None);
    test.wait_for_listing("the right pane");
    settle();
    let split = test
        .window
        .imp()
        .session
        .borrow()
        .active_id()
        .expect("the split tab");
    let inactive = test.window.pane_on(PaneSide::Start);
    inactive.details().vadjustment().set_value(700.0);
    let scroll = inactive.scroll_position();
    assert!(scroll > 0.0, "the inactive pane has scrolled");
    assert_eq!(test.window.active_side(), PaneSide::End);

    test.window.add_tab(&fixture.uri()).expect("a local folder");
    test.wait_for_listing("the new tab");
    test.window.switch_tab(split);
    settle();

    assert!(
        (inactive.scroll_position() - scroll).abs() < 1.0,
        "the inactive pane keeps its scroll: expected {scroll}, got {}",
        inactive.scroll_position()
    );
}

/// Gives the inactive pane a simulated network listing in progress. No
/// SMB I/O runs: notifications must only schedule its next listing.
fn simulated_network_pane(test: &TestWindow) -> (TabId, TabId) {
    let mut session = test.window.imp().session.borrow_mut();
    let active = session.active_id().expect("the split tab");
    let beside = session.beside_active().expect("the other pane");
    let tab = session.tab_mut(beside).expect("the other pane");
    tab.history = crate::history::History::new("smb://example.invalid/share");
    tab.listing_state.begin();
    (active, beside)
}

/// The inactive pane is still visible, so a simulated SMB notification
/// must schedule a refresh just as it does in the active pane.
///
/// parity: VIEW-059, TAB-056
#[gtk::test]
fn a_visible_inactive_network_pane_schedules_its_refresh() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("split-view", None);
    test.wait_for_listing("the right pane");
    let (_, beside) = simulated_network_pane(&test);

    test.window.folder_changed(beside);

    let session = test.window.imp().session.borrow();
    let tab = session.tab(beside).expect("the other pane");
    assert!(!tab.changed_while_hidden, "the pane is visible");
    assert!(
        tab.listing_state.has_pending_reload(),
        "refresh after its current listing"
    );
}

/// A notification received while the entire split tab is hidden waits;
/// showing that tab consumes it for both panes, including the inactive one.
///
/// parity: VIEW-059, TAB-056
#[gtk::test]
fn showing_a_split_tab_refreshes_its_dirty_inactive_pane() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("split-view", None);
    test.wait_for_listing("the right pane");
    let (active, beside) = simulated_network_pane(&test);
    test.window.add_tab(&fixture.uri()).expect("a local folder");
    test.wait_for_listing("the new tab");
    test.window.folder_changed(beside);
    {
        let session = test.window.imp().session.borrow();
        let tab = session.tab(beside).expect("the other pane");
        assert!(tab.changed_while_hidden, "the whole tab is hidden");
        assert!(!tab.listing_state.has_pending_reload(), "wait until visible");
    }

    test.window.switch_tab(active);

    let session = test.window.imp().session.borrow();
    let tab = session.tab(beside).expect("the other pane");
    assert!(!tab.changed_while_hidden, "the pane is visible again");
    assert!(
        tab.listing_state.has_pending_reload(),
        "refresh after its current listing"
    );
}

/// A folder opened with Ctrl held goes to a new tab behind the current
/// one, which stays where it is.
///
/// parity: TAB-026
#[gtk::test]
fn ctrl_opens_a_folder_in_a_new_tab_behind() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    test.window
        .imp()
        .view_modifiers
        .set(Some(gdk::ModifierType::CONTROL_MASK));
    test.window.activate_from_view(test.position_of("Documents"));

    assert_eq!(test.window.tab_count(), 2);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
}

/// Folders dropped on the tab strip beside the tabs open as new tabs at
/// the end; files dropped with them do not.
///
/// parity: TAB-018
#[gtk::test]
fn folders_dropped_beside_the_tabs_open_as_new_tabs() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let items = vec![fixture.uri_of("Documents"), fixture.uri_of("Notes 2.txt")];

    glib::MainContext::default().block_on(test.window.open_dropped_folders(items));
    wait_until("the dropped folder's tab", || test.window.tab_count() == 2);

    assert_eq!(
        test.window.current_uri(),
        Some(fixture.uri()),
        "the tab opens behind"
    );
    test.activate("next-tab", None);
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("Documents")));
}

/// F6 visits each pane of a split tab, as Tab does: Microsoft's "F6:
/// Cycle through elements in the window"
/// (<https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows>,
/// File Explorer keyboard shortcuts). It reached only the pane in front,
/// so the other could not be reached with F6 at all.
///
/// parity: ACC-015, VIEW-059
#[gtk::test]
fn f6_visits_both_panes_of_a_split_tab() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("split-view", None);
    test.wait_for_listing("the right pane");
    crate::test_support::harness::wait_for_frames(&test.window, 3);
    let in_pane = |side: PaneSide| {
        gtk::prelude::GtkWindowExt::focus(&test.window)
            .is_some_and(|focus| focus.is_ancestor(test.window.pane_on(side)))
    };
    let mut visited = Vec::new();
    for _ in 0..16 {
        test.window.focus_next_region(false);
        for side in [PaneSide::Start, PaneSide::End] {
            if in_pane(side) && visited.last() != Some(&side) {
                visited.push(side);
            }
        }
    }
    assert!(
        visited.contains(&PaneSide::Start),
        "F6 reaches the left pane: {visited:?}"
    );
    assert!(
        visited.contains(&PaneSide::End),
        "F6 reaches the right pane: {visited:?}"
    );
    let mut back = Vec::new();
    for _ in 0..16 {
        test.window.focus_next_region(true);
        for side in [PaneSide::Start, PaneSide::End] {
            if in_pane(side) && back.last() != Some(&side) {
                back.push(side);
            }
        }
    }
    assert!(
        back.contains(&PaneSide::Start) && back.contains(&PaneSide::End),
        "Shift+F6 reaches both: {back:?}"
    );
}
