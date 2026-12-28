// SPDX-License-Identifier: AGPL-3.0-only
//! Moving tabs: along the strip, into another window, or into a new window
//! of their own (TAB-029 to TAB-039).
//!
//! Ports `prepareTabTransfer`, `detachTab`, `moveTabMenu`,
//! `moveTabToWindow`, `reorderTab`, `receiveTransferredTab` and
//! `applyPendingTabRestore` of `v2.0.0:desktop/ui/app.js`, and the handoff of
//! `v2.0.0:desktop/tab_transfers.py`. Every window lives in this process, so a
//! tab moves as a [`MovedTab`], the state `prepareTabTransfer` sent: its
//! history, selection, scroll position, view, sort and Settings page, and
//! a location it was still going to. The destination restores the
//! history, view and sort at once, goes on to that location, and restores
//! the selection and scroll position once its folder is listed. The drag
//! gesture that moves tabs is in [`drag`].
//!
//! Safety rule "the original is kept until the destination has the tab"
//! (`tab_transfers.py`): the source removes its tab only after the
//! destination added it, and every refusal keeps the original with the
//! Python app's message. A tab cannot leave a window that runs or plans a
//! file operation or shows a dialog (TAB-031), and such a window takes no
//! tab (TAB-037).

mod drag;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::folder_view::sorting::SortOrder;
use crate::history::{History, HistoryViews};
use crate::icons::Icon;

use super::actions::tab_action;
use super::folder_pane::FolderView;
use super::menu_popover::{MenuEntry, MenuItem};
use super::session::{PaneSide, Tab, TabId};
use super::window_action::WindowAction;
use super::BrowserWindow;

pub(super) use drag::OutgoingTabDrag;

/// The title of a window without one, in the list of windows.
const UNTITLED_WINDOW: &str = crate::i18n::message_id("OpenXplorer window");

/// Why a tab did not move; the original stays where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum TabMoveRefusal {
    /// The source window runs a file operation or shows a dialog.
    #[error(
        "{}",
        ox_core::i18n::gettext("Close this tab’s dialog and finish file operations before moving it.")
    )]
    SourceBusy,
    /// The destination runs a file operation or shows a dialog, or closed.
    #[error(
        "{}",
        ox_core::i18n::gettext("The destination was busy or closed. The original tab was kept.")
    )]
    DestinationBusy,
    /// The tab closed, or the destination is the window it is in.
    #[error("{}", ox_core::i18n::gettext("Choose a different, ready OpenXplorer window."))]
    NoDestination,
}

/// What a tab takes along when it moves to another window
/// (`prepareTabTransfer`).
#[derive(Debug, Clone)]
pub(super) struct MovedTab {
    /// Where it has been and where it is.
    history: History,
    /// The scroll position and current item of each place it left, which
    /// Back and Forward restore (NAV-008).
    left_views: HistoryViews,
    /// The selected items' URIs.
    selected: Vec<String>,
    /// The vertical scroll position.
    scroll: f64,
    /// Details or icons. The view is the window's, as in the Python app,
    /// so the destination shows the moved tab's view.
    view: FolderView,
    /// The details' sort order, also the window's.
    sort: SortOrder,
    /// Whether the tab was opened for Settings (Ctrl+, or the gear) and
    /// has shown nothing else since: a saved session leaves such a tab
    /// out, in the window it moves to as well.
    opened_for_settings: bool,
    /// A location the tab was still going to, looked up or mounted,
    /// which the destination goes on to (VIEW-068).
    opening: Option<String>,
    /// The side of the window the pane above shows on: the right one when
    /// it is the active pane of a split tab on the right.
    side: PaneSide,
    /// The other pane of a split tab, which moves along (VIEW-059).
    beside: Option<MovedPane>,
}

/// The pane beside the active one of a split tab that moves, with what it
/// takes along of its own.
#[derive(Debug, Clone)]
struct MovedPane {
    /// Where it has been and where it is.
    history: History,
    /// The view it left in each place of its history (NAV-008).
    left_views: HistoryViews,
    /// The selected items' URIs.
    selected: Vec<String>,
    /// The vertical scroll position.
    scroll: f64,
}

impl MovedPane {
    /// What the pane `pane` takes along.
    fn of(pane: &Tab) -> Self {
        Self {
            history: pane.history.clone(),
            left_views: pane.left_views.clone(),
            selected: pane.selected.clone(),
            scroll: pane.scroll_after_listing.unwrap_or(pane.scroll),
        }
    }
}

/// Gives the pane `tab`, just added, what the moved pane `moved` took
/// along; the selection and scroll position come back once it is listed.
fn receive_pane(tab: &mut Tab, moved: MovedPane) {
    tab.selected = moved.selected;
    tab.left_views = moved.left_views;
    tab.scroll_after_listing = Some(moved.scroll);
}

/// The menu that moves tab `id` into one of `windows`, which lists each
/// window's id, title and whether it can take a tab, or into a new window
/// (`moveTabMenu`).
fn move_tab_menu(id: TabId, windows: &[OtherWindow]) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = windows.iter().map(|window| window.menu_item(id).into()).collect();
    if entries.is_empty() {
        let none = MenuItem::new(
            &ox_core::i18n::gettext("No other OpenXplorer windows"),
            Icon::Desktop,
            WindowAction::MoveTabIntoWindow,
        );
        entries.push(none.disabled_when(true).into());
    }
    entries.push(MenuEntry::Divider);
    let new_window = MenuItem::with_target(
        &ox_core::i18n::gettext("Move tab to new window"),
        Icon::Share,
        WindowAction::MoveTabToNewWindow,
        id.to_variant(),
    );
    entries.push(new_window.into());
    entries
}

/// Another window, as the move-tab menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OtherWindow {
    /// The application's id of the window.
    id: u32,
    /// Its title.
    title: String,
    /// It can take a tab now.
    is_ready: bool,
}

impl OtherWindow {
    /// The item that moves tab `tab` into this window.
    fn menu_item(&self, tab: TabId) -> MenuItem {
        let target = (tab.to_raw(), self.id).to_variant();
        let item = MenuItem::with_target(
            &self.title,
            Icon::Desktop,
            WindowAction::MoveTabIntoWindow,
            target,
        );
        item.disabled_when(!self.is_ready)
    }
}

impl BrowserWindow {
    /// True while the window writes files or shows a dialog: its tabs
    /// stay, and it takes no tab (TAB-031, TAB-037).
    pub(super) fn is_busy_for_tab_moves(&self) -> bool {
        // A file dialog keeps its one tab: a second one would make closing
        // it ask about tabs, behind the caller's back (INT-032).
        self.is_writing_files() || self.has_open_dialog() || self.is_picking()
    }

    /// What tab `id` takes along when it moves, with the selection and
    /// scroll position of the tab in front as they are now. A tab whose
    /// listing has yet to put its view back, as one that just moved here,
    /// takes the view it waits for: the view here does not show it yet.
    fn moved_tab(&self, id: TabId) -> Option<MovedTab> {
        let shows_its_view = {
            let session = self.imp().session.borrow();
            session.is_active(id)
                && session
                    .tab(id)
                    .is_some_and(|tab| tab.scroll_after_listing.is_none())
        };
        if shows_its_view {
            self.save_tab_view();
            self.save_beside_view();
        }
        // A carried tab out of its strip: the pane in front shows the tab
        // beside it.
        let (view, sort) = self.carried_tab_style(id).unwrap_or_else(|| {
            (
                self.folder_pane().view(),
                self.folder_pane().details().sort_order(),
            )
        });
        let session = self.imp().session.borrow();
        let tab = session.tab(id)?;
        Some(MovedTab {
            history: tab.history.clone(),
            left_views: tab.left_views.clone(),
            selected: tab.selected.clone(),
            scroll: tab.scroll_after_listing.unwrap_or(tab.scroll),
            view,
            sort,
            opened_for_settings: tab.opened_for_settings,
            opening: tab.opening.as_ref().map(|opening| opening.target().to_owned()),
            side: tab.side,
            beside: tab.beside().map(MovedPane::of),
        })
    }

    /// Adds `tab`, moved from another window, before tab `before` or at
    /// the end, and shows it (`receiveTransferredTab`). A tab at Settings
    /// moves like any other, with the pages and folders it visited, so
    /// Back and Forward go on where they were.
    ///
    /// # Errors
    ///
    /// [`TabMoveRefusal::DestinationBusy`] while this window runs a file
    /// operation or shows a dialog; nothing changes then.
    fn receive_tab(&self, tab: MovedTab, before: Option<TabId>) -> Result<(), TabMoveRefusal> {
        if self.is_busy_for_tab_moves() {
            return Err(TabMoveRefusal::DestinationBusy);
        }
        self.save_tab_view();
        let uri = tab.history.current().to_owned();
        let active = MovedPane {
            history: tab.history,
            left_views: tab.left_views,
            selected: tab.selected,
            scroll: tab.scroll,
        };
        let id = self.insert_moved_panes(active, tab.side, tab.beside, before);
        if let Some(moved) = self.imp().session.borrow_mut().tab_mut(id) {
            moved.opened_for_settings = tab.opened_for_settings;
        }
        self.context().remember_network(&uri);
        self.show_view(tab.view);
        self.folder_pane().details().sort_by(tab.sort);
        self.show_tab(id);
        // The pane beside shows in the view and order of the active one,
        // as when the tab was split here.
        if self.imp().session.borrow().active().is_some_and(Tab::is_split) {
            self.copy_pane_view(self.active_side(), self.active_side().other());
            self.show_beside_pane();
        }
        if let Some(target) = tab.opening {
            self.resume_opening(id, &target);
        }
        Ok(())
    }

    /// Adds the panes of a moved tab before tab `before` or at the end:
    /// `active` on `side`, and the pane `beside` it on the other side when
    /// the tab is split, as it was in its window. The id of the active
    /// pane, which is in front.
    fn insert_moved_panes(
        &self,
        active: MovedPane,
        side: PaneSide,
        beside: Option<MovedPane>,
        before: Option<TabId>,
    ) -> TabId {
        let mut session = self.imp().session.borrow_mut();
        let Some(beside) = beside else {
            let id = session.insert_moved(active.history.clone(), before);
            if let Some(tab) = session.tab_mut(id) {
                receive_pane(tab, active);
            }
            return id;
        };
        // A split opens its new pane on the right, in front: the left pane
        // comes first, and the left one is made active again after.
        let (left, right) = match side {
            PaneSide::Start => (active, beside),
            PaneSide::End => (beside, active),
        };
        let left_id = session.insert_moved(left.history.clone(), before);
        if let Some(tab) = session.tab_mut(left_id) {
            receive_pane(tab, left);
        }
        if let Some(right_id) = session.split_active(right.history.current()) {
            if let Some(tab) = session.tab_mut(right_id) {
                tab.history = right.history.clone();
                receive_pane(tab, right);
            }
            if side == PaneSide::Start {
                session.activate_beside();
            }
        }
        session.active_id().unwrap_or(left_id)
    }

    /// Hands tab `id` to `destination`, before its tab `before` or at the
    /// end, and raises it. The caller removes the tab here afterwards.
    ///
    /// # Errors
    ///
    /// Why the tab stays: this window or the destination is busy, the tab
    /// closed, or the destination is this window.
    fn hand_over_tab(
        &self,
        id: TabId,
        destination: &BrowserWindow,
        before: Option<TabId>,
    ) -> Result<(), TabMoveRefusal> {
        if destination == self {
            return Err(TabMoveRefusal::NoDestination);
        }
        if self.is_busy_for_tab_moves() {
            return Err(TabMoveRefusal::SourceBusy);
        }
        let tab = self.moved_tab(id).ok_or(TabMoveRefusal::NoDestination)?;
        destination.receive_tab(tab, before)?;
        destination.present();
        Ok(())
    }

    /// Opens a new window with tab `id` (`detachTab`), not presented yet.
    ///
    /// # Errors
    ///
    /// Why the tab stays: this window is busy, or the tab closed.
    fn detach_tab(&self, id: TabId) -> Result<BrowserWindow, TabMoveRefusal> {
        if self.is_busy_for_tab_moves() {
            return Err(TabMoveRefusal::SourceBusy);
        }
        let tab = self.moved_tab(id).ok_or(TabMoveRefusal::NoDestination)?;
        let app = self.application().ok_or(TabMoveRefusal::NoDestination)?;
        let window = BrowserWindow::new(&app, self.context());
        if let Err(refusal) = window.receive_tab(tab, None) {
            window.close();
            return Err(refusal);
        }
        Ok(window)
    }

    /// "Move tab to new window": opens a window with tab `id` and removes
    /// it here, closing this window when it was its only tab (TAB-029).
    pub(super) fn move_tab_to_new_window(&self, id: TabId) {
        match self.detach_tab(id) {
            Ok(window) => {
                window.present_as_new_window();
                self.release_moved_tab(id, Some(&window));
            }
            Err(refusal) => self.show_message(&refusal.to_string()),
        }
    }

    /// Moves tab `id` into the window with the application id `window_id`
    /// (`moveTabToWindow`), then removes it here (TAB-030).
    pub(super) fn move_tab_into_window(&self, id: TabId, window_id: u32) {
        let destination = self
            .application()
            .and_then(|app| app.window_by_id(window_id))
            .and_downcast::<BrowserWindow>();
        let Some(destination) = destination else {
            self.show_message(&TabMoveRefusal::DestinationBusy.to_string());
            return;
        };
        match self.hand_over_tab(id, &destination, None) {
            Ok(()) => self.release_moved_tab(id, Some(&destination)),
            Err(refusal) => self.show_message(&refusal.to_string()),
        }
    }

    /// Moves tab `id` before tab `before`, or to the end (`reorderTab`).
    fn reorder_tab(&self, id: TabId, before: Option<TabId>) {
        self.imp().session.borrow_mut().move_before(id, before);
        self.render_tabs();
    }

    /// "Move tab to window…": lists the other windows under tab `id`
    /// (`moveTabMenu`), or says why the tab cannot move.
    pub(super) fn show_move_tab_menu(&self, id: TabId) {
        if self.is_busy_for_tab_moves() {
            self.show_message(&TabMoveRefusal::SourceBusy.to_string());
            return;
        }
        let entries = move_tab_menu(id, &self.other_windows());
        self.tab_strip().show_menu_under_tab(id, entries);
    }

    /// The other open windows, in the application's order.
    fn other_windows(&self) -> Vec<OtherWindow> {
        let windows = self.application().map(|app| app.windows()).unwrap_or_default();
        windows
            .into_iter()
            .filter_map(|window| window.downcast::<BrowserWindow>().ok())
            .filter(|window| window != self && !window.is_picking())
            .map(|window| OtherWindow {
                id: window.id(),
                title: window.title().map_or_else(
                    || ox_core::i18n::gettext_static(UNTITLED_WINDOW).to_owned(),
                    |title| title.to_string(),
                ),
                is_ready: !window.is_busy_for_tab_moves(),
            })
            .collect()
    }

    /// The ids of the windows "Move tab to window" offers, for tests.
    #[cfg(test)]
    pub(super) fn tab_move_window_ids(&self) -> Vec<u32> {
        self.other_windows().iter().map(|window| window.id).collect()
    }

    /// Adds the tab-moving actions: the tab menu's two items and the
    /// window list's items.
    pub(super) fn install_tab_move_actions(&self) {
        let into_window = gio::ActionEntry::builder(WindowAction::MoveTabIntoWindow.name())
            .parameter_type(Some(&<(u64, u32)>::static_variant_type()))
            .activate(|window: &BrowserWindow, _, target| {
                let Some((tab, window_id)) = target.and_then(glib::Variant::get::<(u64, u32)>) else {
                    return;
                };
                let tab = TabId::from_raw(tab);
                if !window.refuse_while_moving(tab) {
                    window.move_tab_into_window(tab, window_id);
                }
            })
            .build();
        // A tab that is being dragged stays where it is (TAB-003).
        self.add_action_entries([
            tab_action(WindowAction::MoveTabToNewWindow, |window, tab| {
                if !window.refuse_while_moving(tab) {
                    window.move_tab_to_new_window(tab);
                }
            }),
            tab_action(WindowAction::MoveTabToWindow, |window, tab| {
                if !window.refuse_while_moving(tab) {
                    window.show_move_tab_menu(tab);
                }
            }),
            into_window,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::Dialog;
    use crate::test_support::harness::{
        capture_popover, settle, wait_until, Fixture, OpenedWindows, TestWindow,
    };
    use crate::window::menu_popover::ItemAvailability;

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    fn tab() -> TabId {
        TabId::from_raw(7)
    }

    /// parity: TAB-030
    #[test]
    fn the_move_menu_lists_the_other_windows_and_a_new_window() {
        let windows = [
            OtherWindow {
                id: 2,
                title: "Documents".to_owned(),
                is_ready: true,
            },
            OtherWindow {
                id: 3,
                title: "Downloads".to_owned(),
                is_ready: false,
            },
        ];

        let menu = move_tab_menu(tab(), &windows);

        assert_eq!(
            labels(&menu),
            ["Documents", "Downloads", "-", "Move tab to new window"]
        );
        let MenuEntry::Item(busy) = &menu[1] else {
            panic!("the second entry is a window");
        };
        assert_eq!(busy.target, Some((7_u64, 3_u32).to_variant()));
        assert_eq!(
            busy.availability,
            ItemAvailability::Disabled,
            "a busy window takes no tab"
        );
    }

    /// parity: TAB-030
    #[test]
    fn without_other_windows_the_move_menu_says_so() {
        let menu = move_tab_menu(tab(), &[]);

        assert_eq!(
            labels(&menu),
            ["No other OpenXplorer windows", "-", "Move tab to new window"]
        );
        let MenuEntry::Item(none) = &menu[0] else {
            panic!("the first entry is an item");
        };
        assert_eq!(none.availability, ItemAvailability::Disabled);
    }

    fn tab_ids(window: &BrowserWindow) -> Vec<TabId> {
        let session = window.imp().session.borrow();
        session.tabs().iter().map(|tab| tab.id).collect()
    }

    fn active_tab(window: &BrowserWindow) -> TabId {
        window
            .imp()
            .session
            .borrow()
            .active_id()
            .expect("a window has a tab")
    }

    fn run_tab_action_without_target(window: &BrowserWindow, action: WindowAction) {
        WidgetExt::activate_action(window, &action.detailed_name(), None).expect("the window has the action");
    }

    fn run_tab_action(window: &BrowserWindow, action: WindowAction, target: &glib::Variant) {
        WidgetExt::activate_action(window, &action.detailed_name(), Some(target))
            .expect("the window has the action");
    }

    /// A window with a tab on `first` and, in front, a tab that went from
    /// `first` to the folder of `many` with a scrolled, partly selected
    /// view.
    fn window_with_a_travelled_tab(first: &Fixture, many: &Fixture) -> TestWindow {
        let test = TestWindow::open(&first.uri());
        test.window.add_tab(&first.uri()).expect("a folder");
        test.wait_for_listing("the second tab");
        test.window.navigate(&many.uri()).expect("a folder");
        test.wait_for_listing("the scrolled folder");
        test.window
            .folder_model()
            .select_only(test.position_of("file 0042.txt"));
        test.window.folder_pane().restore_scroll_position(600.0);
        wait_until("the scroll", || {
            test.window.folder_pane().scroll_position() > 599.0
        });
        test
    }

    /// parity: TAB-029, TAB-038, TAB-039, NAV-005
    #[gtk::test]
    fn a_tab_moved_to_a_new_window_keeps_its_folder_history_selection_and_scroll() {
        let first = Fixture::standard();
        let many = Fixture::with_files(200);
        let test = window_with_a_travelled_tab(&first, &many);
        let moved = active_tab(&test.window);

        run_tab_action(
            &test.window,
            WindowAction::MoveTabToNewWindow,
            &moved.to_variant(),
        );
        let opened = OpenedWindows::only(&[&test.window]);
        let window = opened.window();
        wait_until("the moved tab to be listed", || window.is_listed());

        assert_eq!(window.current_uri(), Some(many.uri()));
        let history = window
            .imp()
            .session
            .borrow()
            .active()
            .map(|tab| tab.history.clone());
        let mut expected = crate::history::History::new(&first.uri());
        expected.push(&many.uri());
        assert_eq!(history, Some(expected));
        wait_until("the selection", || {
            window.folder_model().selected_items().len() == 1
        });
        assert_eq!(
            window.folder_model().selected_items()[0].entry().name,
            "file 0042.txt"
        );
        wait_until("the scroll position", || {
            window.folder_pane().scroll_position() > 599.0
        });
        assert_eq!(
            tab_ids(&test.window).len(),
            1,
            "the original went once the new window had it"
        );
        assert!(!tab_ids(&test.window).contains(&moved));
    }

    /// A tab at Settings moves like any other: Settings opened from a
    /// folder, then Appearance, moved to a new window, still goes Back to
    /// General and to the folder.
    ///
    /// parity: TAB-029, TAB-038, SET-001
    #[gtk::test]
    fn a_settings_tab_moved_to_a_new_window_keeps_its_history() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        run_tab_action_without_target(&test.window, WindowAction::Settings);
        test.window
            .navigate("ox:settings/appearance")
            .expect("Appearance");
        let moved = active_tab(&test.window);

        run_tab_action(
            &test.window,
            WindowAction::MoveTabToNewWindow,
            &moved.to_variant(),
        );
        let opened = OpenedWindows::only(&[&test.window]);
        let window = opened.window();

        assert!(window.shows_settings());
        assert_eq!(window.current_uri().as_deref(), Some("ox:settings/appearance"));
        let history = window
            .imp()
            .session
            .borrow()
            .active()
            .map(|tab| tab.history.clone());
        let mut expected = crate::history::History::new(&fixture.uri());
        expected.push("ox:settings/general");
        expected.push("ox:settings/appearance");
        assert_eq!(history, Some(expected));
        let back = window.lookup_action(WindowAction::Back.name());
        assert!(
            back.is_some_and(|back| back.is_enabled()),
            "Back leads to General"
        );
        assert!(!tab_ids(&test.window).contains(&moved));
        // The tab was opened for Settings, so a saved session leaves it
        // out here as it did where it came from.
        let kept = window
            .imp()
            .session
            .borrow()
            .active()
            .map(|tab| tab.opened_for_settings);
        assert_eq!(kept, Some(true));
    }

    /// A window made for a moved Settings tab shows Settings as any
    /// window does: no status bar and no command bar, which are about
    /// files, and the column of categories. The tab arrives before the
    /// window is on screen, so what shows is decided by the tab's
    /// location and not by what is drawn yet: it is right from the start,
    /// and stays right once the window is presented.
    ///
    /// parity: TAB-029, SET-001
    #[gtk::test]
    fn a_window_made_for_a_moved_settings_tab_has_no_file_bars() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        run_tab_action_without_target(&test.window, WindowAction::Settings);
        let moved = active_tab(&test.window);
        assert!(!test.window.status_bar().get_visible());

        let window = test.window.detach_tab(moved).expect("a new window");
        let shows = |when: &str| {
            assert!(window.shows_settings(), "Settings, {when}");
            assert!(!window.status_bar().get_visible(), "no status bar, {when}");
            assert!(!window.command_bar().get_visible(), "no command bar, {when}");
            assert!(window.shows_settings_column(), "the categories, {when}");
        };
        shows("before the window is on screen");

        window.present_as_new_window();
        let _opened = OpenedWindows::only(&[&test.window]);
        test.window.release_moved_tab(moved, Some(&window));
        settle();
        shows("once it is presented");
        assert!(
            test.window.status_bar().get_visible(),
            "the folder has its status bar"
        );
    }

    /// A tab moved on again before its new window listed it, as a tab moved
    /// to a new window and straight on to another before that window drew
    /// its folder, keeps its selection and scroll position: its window has
    /// not shown them yet, so they come from the tab, not from its view.
    ///
    /// parity: TAB-039
    #[gtk::test]
    fn a_tab_moved_on_before_its_window_listed_it_keeps_its_selection_and_scroll() {
        let first = Fixture::standard();
        let many = Fixture::with_files(200);
        let test = window_with_a_travelled_tab(&first, &many);
        let moved = active_tab(&test.window);
        let other = test.open_beside(&first.uri());

        // A new window has the tab, shown, its folder not listed yet.
        let window = test.window.detach_tab(moved).expect("a new window");
        window.present_as_new_window();
        let tab = active_tab(&window);
        window
            .hand_over_tab(tab, &other.window, None)
            .expect("the other window takes the tab");
        let _opened = OpenedWindows::only(&[&test.window, &other.window]);
        window.release_moved_tab(tab, Some(&other.window));
        test.window.release_moved_tab(moved, Some(&window));

        wait_until("the moved tab to be listed", || other.window.is_listed());
        wait_until("the selection", || {
            other.window.folder_model().selected_items().len() == 1
        });
        assert_eq!(
            other.window.folder_model().selected_items()[0].entry().name,
            "file 0042.txt"
        );
        wait_until("the scroll position", || {
            other.window.folder_pane().scroll_position() > 599.0
        });
    }

    /// parity: TAB-029
    #[gtk::test]
    fn moving_the_only_tab_to_a_new_window_closes_the_old_one() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let source = test.window.downgrade();
        let only = active_tab(&test.window);

        run_tab_action(&test.window, WindowAction::MoveTabToNewWindow, &only.to_variant());
        let opened = OpenedWindows::only(&[&test.window]);
        settle();

        assert_eq!(opened.window().current_uri(), Some(fixture.uri()));
        assert!(
            source.upgrade().is_none_or(|window| !window.is_visible()),
            "the old window closed"
        );
    }

    /// parity: TAB-030
    #[gtk::test]
    fn a_tab_moved_into_another_window_goes_there_and_leaves_here() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");
        let other = test.open_beside(&fixture.uri());
        let moved = active_tab(&test.window);

        let target = (moved.to_raw(), other.window.id()).to_variant();
        run_tab_action(&test.window, WindowAction::MoveTabIntoWindow, &target);

        assert_eq!(other.window.tab_count(), 2);
        assert_eq!(other.window.current_uri(), Some(fixture.uri_of("Documents")));
        assert_eq!(test.window.tab_count(), 1);
        assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    }

    /// parity: TAB-030
    #[gtk::test]
    fn move_tab_to_window_lists_the_other_windows() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let other = test.open_beside(&fixture.uri_of("Documents"));
        let title = "Documents - OpenXplorer";
        wait_until("the other window's title", || {
            other.window.title().is_some_and(|shown| shown == title)
        });
        let tab = active_tab(&test.window);

        run_tab_action(&test.window, WindowAction::MoveTabToWindow, &tab.to_variant());
        let menu = test.window.tab_strip().menu();
        wait_until("the window list", || menu.is_mapped());

        capture_popover(&test.window, menu.upcast_ref(), "native-menu-move-tab.png");
        assert_eq!(menu.row_labels(), [title, "-", "Move tab to new window"]);
        menu.popdown();
    }

    /// parity: TAB-031, TAB-037
    #[gtk::test]
    fn a_busy_window_keeps_its_tabs_and_takes_none() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");
        let other = test.open_beside(&fixture.uri());
        let tab = active_tab(&test.window);
        let target = (tab.to_raw(), other.window.id()).to_variant();

        let operation = test.window.begin_operation("Preparing copy…");
        run_tab_action(&test.window, WindowAction::MoveTabIntoWindow, &target);
        let busy_source = test.window.shown_message();
        test.window.end_operation();
        let other_operation = other.window.begin_operation("Preparing copy…");
        run_tab_action(&test.window, WindowAction::MoveTabIntoWindow, &target);
        let busy_destination = test.window.shown_message();
        other.window.end_operation();

        assert!(operation.is_some() && other_operation.is_some());
        assert_eq!(
            busy_source,
            "Close this tab’s dialog and finish file operations before moving it."
        );
        assert_eq!(
            busy_destination,
            "The destination was busy or closed. The original tab was kept."
        );
        assert_eq!(test.window.tab_count(), 2);
        assert_eq!(other.window.tab_count(), 1);
    }

    /// parity: TAB-031, TAB-037
    #[gtk::test]
    fn a_window_with_an_open_dialog_keeps_its_tabs_and_takes_none() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");
        let other = test.open_beside(&fixture.uri());
        let tab = active_tab(&test.window);
        let target = (tab.to_raw(), other.window.id()).to_variant();

        let dialog = Dialog::new(&test.window, "Rename", "Type a new name.");
        dialog.open();
        run_tab_action(&test.window, WindowAction::MoveTabIntoWindow, &target);
        let with_own_dialog = test.window.shown_message();
        dialog.finish();
        let other_dialog = Dialog::new(&other.window, "Rename", "Type a new name.");
        other_dialog.open();
        run_tab_action(&test.window, WindowAction::MoveTabIntoWindow, &target);
        let with_destination_dialog = test.window.shown_message();
        other_dialog.finish();

        assert_eq!(with_own_dialog, TabMoveRefusal::SourceBusy.to_string());
        assert_eq!(
            with_destination_dialog,
            TabMoveRefusal::DestinationBusy.to_string()
        );
        assert_eq!(test.window.tab_count(), 2);
        assert_eq!(other.window.tab_count(), 1);
    }
}
