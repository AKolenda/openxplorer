// SPDX-License-Identifier: AGPL-3.0-only
//! The window's tabs saved for the next start, and reopened then
//! (TAB-053).
//!
//! Ports Dolphin's `RememberOpenedTabs` (`DolphinTabWidget::saveState`
//! and `restoreState`) as Explorer's "Restore previous folder windows at
//! logon" offers it: off unless the settings turn it on. Every browsing
//! window is saved with its tabs, the panes of split tabs, their
//! histories, selections and scroll positions, the window in front first;
//! a start without locations opens them all again, as Windows 11 reopens
//! every folder window with its tabs (Insider build 22635.4580,
//! KB5050094). Settings is not restored: a folder's tab that is at
//! Settings comes back at its folder, and a tab opened for Settings is
//! left out ([`snapshot`]).
//!
//! The window in front saves every window while they are open: every
//! [`SESSION_SAVE_SECONDS`] seconds when something changed, written off
//! the main thread, at once when another window closes, and when the
//! session manager asks the app to end (`GtkApplication`'s `query-end`,
//! [`save_front_session`]), so an app ended without closing its windows
//! (SIGTERM at logout or shutdown, or killed) keeps them. Quit saves them
//! all before the windows close ([`save_windows_for_quit`]). A window the
//! user closes while others stay open is left out; the last window that
//! closes saves itself alone.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::session::{
    SavedSession, SavedTab, SavedWindows, SortDirection, SortField, TabSnapshot, MAX_HISTORY_ENTRIES,
    MAX_SAVED_TABS, MAX_SAVED_WINDOWS, MAX_SCROLL, MAX_SELECTED_ITEMS,
};
use ox_core::settings::View;

use crate::history::History;
use crate::locations::Page;

use super::session::{PaneSide, Tab, TabId};
use super::BrowserWindow;

/// How often, in seconds, the window in front saves its tabs while they
/// change.
const SESSION_SAVE_SECONDS: u32 = 3;

/// The number the next snapshot of a window's tabs takes, in the order
/// the main thread reads them.
static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);

/// The number of the newest snapshot written, locked while one is
/// written: writes never overlap, and an older snapshot never replaces a
/// newer one, whichever write finishes first.
static WRITTEN_SNAPSHOT: Mutex<u64> = Mutex::new(0);

/// Writes `saved`, snapshot `number`, to `directory`, after any write
/// still running, unless a newer snapshot is written already.
fn write_snapshot(saved: &SavedWindows, number: u64, directory: &Path) -> Result<(), String> {
    let mut written = WRITTEN_SNAPSHOT.lock().unwrap_or_else(PoisonError::into_inner);
    if *written > number {
        return Ok(());
    }
    saved.save(directory).map_err(|error| error.to_string())?;
    *written = number;
    Ok(())
}

/// Writes the tabs of `window` now, and with `others` those of the other
/// browsing windows that save theirs, after any write still running.
fn save_now(window: &BrowserWindow, others: OtherWindows) {
    let Some(saved) = window.saved_windows(others) else {
        return;
    };
    let number = NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed);
    if let Err(error) = write_snapshot(&saved, number, &window.context().settings_directory()) {
        glib::g_warning!(ox_core::LOG_DOMAIN, "The open tabs could not be saved: {error}");
    }
}

/// The entries of `history` a saved session keeps: at most
/// [`MAX_HISTORY_ENTRIES`] locations around the current one, without its
/// searches ([`History::saved_locations`]), and its position among them.
fn bounded_history(history: &History) -> (Vec<String>, usize) {
    let (entries, position) = history.saved_locations();
    let start = (position + 1).saturating_sub(MAX_HISTORY_ENTRIES);
    let end = (start + MAX_HISTORY_ENTRIES).min(entries.len());
    (entries[start..end].to_vec(), position - start)
}

/// Whether `uri` is Settings or one of its pages, which no session
/// restores.
fn is_settings(uri: &str) -> bool {
    Page::from_uri(uri) == Some(Page::Settings)
}

/// The saved form of the pane `tab`; `None` for one that has shown nothing
/// but Settings.
///
/// Settings is a location a folder's tab can go to, so a pane at Settings
/// is saved at the last location before it in its Back history that is
/// not Settings, with the history up to there: the folder returns, and
/// Settings is not restored. A tab opened for Settings itself (Ctrl+,,
/// the gear) has the folder it was opened from behind it only so that
/// Back leaves Settings; it is left out, or that folder would come back
/// twice.
fn snapshot(tab: &Tab) -> Option<TabSnapshot> {
    if !is_settings(tab.uri()) {
        let (history, index) = bounded_history(&tab.history);
        let mut selection = tab.selected.clone();
        selection.truncate(MAX_SELECTED_ITEMS);
        return Some(TabSnapshot {
            uri: tab.uri().to_owned(),
            history,
            index,
            scroll: tab.scroll.clamp(0.0, MAX_SCROLL),
            selection,
            view: View::default(),
            sort: SortField::default(),
            direction: SortDirection::default(),
            settings_section: None,
        });
    }
    if tab.opened_for_settings {
        return None;
    }
    let (mut entries, position) = tab.history.saved_locations();
    let folder = entries[..=position].iter().rposition(|uri| !is_settings(uri))?;
    entries.truncate(folder + 1);
    let start = (folder + 1).saturating_sub(MAX_HISTORY_ENTRIES);
    Some(TabSnapshot {
        uri: entries[folder].clone(),
        history: entries[start..].to_vec(),
        index: folder - start,
        scroll: 0.0,
        selection: Vec::new(),
        view: View::default(),
        sort: SortField::default(),
        direction: SortDirection::default(),
        settings_section: None,
    })
}

/// The saved form of the tab whose active pane is `tab`: its panes left
/// first, and which of them is active. `None` for a tab that has shown
/// nothing but Settings.
fn saved_tab(tab: &Tab) -> Option<SavedTab> {
    let mut panes = vec![(tab.side, snapshot(tab)?)];
    if let Some(beside) = tab.beside() {
        panes.extend(snapshot(beside).map(|pane| (beside.side, pane)));
    }
    panes.sort_by_key(|(side, _)| *side == PaneSide::End);
    let active_pane = panes.iter().position(|(side, _)| *side == tab.side).unwrap_or(0);
    Some(SavedTab {
        panes: panes.into_iter().map(|(_, pane)| pane).collect(),
        active_pane,
    })
}

/// Whether a save of a window's tabs takes the other windows' along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherWindows {
    /// Every other browsing window that saves its tabs, after this one.
    Included,
    /// This window alone: it is the last one closing.
    Left,
}

impl BrowserWindow {
    /// The tabs of this window, then with `others` those of every other
    /// browsing window of the user's still shown, most recently used
    /// first, as the windows to reopen; `None` when none has a tab to
    /// save.
    fn saved_windows(&self, others: OtherWindows) -> Option<SavedWindows> {
        let other_windows: Vec<BrowserWindow> = match (others, self.application()) {
            (OtherWindows::Included, Some(app)) => app
                .windows()
                .into_iter()
                .filter_map(|window| window.downcast::<BrowserWindow>().ok())
                .filter(|window| window != self && window.saves_session())
                .collect(),
            _ => Vec::new(),
        };
        let windows: Vec<SavedSession> = std::iter::once(self)
            .chain(&other_windows)
            .filter_map(BrowserWindow::saved_session)
            .take(MAX_SAVED_WINDOWS)
            .collect();
        (!windows.is_empty()).then_some(SavedWindows { windows })
    }

    /// The window's tabs as a session to reopen; `None` when it shows only
    /// Settings. A folder's tab at Settings is saved at its folder
    /// ([`snapshot`]); a tab that has shown nothing but Settings is left
    /// out, and when that tab was in front, the tab before it is.
    pub(crate) fn saved_session(&self) -> Option<SavedSession> {
        self.save_tab_view();
        let session = self.imp().session.borrow();
        let mut active_tab = 0;
        let mut tabs = Vec::new();
        for tab in session.tabs() {
            let saved = saved_tab(tab).filter(|_| tabs.len() < MAX_SAVED_TABS);
            if session.is_active(tab.id) {
                // The tab itself, or the last one kept before it.
                active_tab = match saved {
                    Some(_) => tabs.len(),
                    None => tabs.len().saturating_sub(1),
                };
            }
            tabs.extend(saved);
        }
        (!tabs.is_empty()).then_some(SavedSession { tabs, active_tab })
    }

    /// Saves the window's tabs for the next start, when it is the last
    /// window open and the settings ask for that.
    pub(super) fn save_session_if_last(&self) {
        let preferences = self.context().settings_data().preferences;
        if !(preferences.restore_session && self.imp().remembers_session.get()) {
            return;
        }
        let others_open = self.application().is_some_and(|app| {
            app.windows()
                .iter()
                .any(|window| window != self.upcast_ref::<gtk::Window>() && window.is::<BrowserWindow>())
        });
        if others_open {
            // The others save again at once without this window, so a
            // window the user closed does not come back at the next start
            // when the app is ended within the next few seconds.
            if let Some(app) = self.application() {
                glib::idle_add_local_once(move || save_front_windows_in_background(&app));
            }
            return;
        }
        save_now(self, OtherWindows::Left);
    }

    /// Saves the window's tabs every [`SESSION_SAVE_SECONDS`] seconds
    /// while it is the browsing window in front and they changed, so an
    /// app ended by a signal keeps them (TAB-053).
    pub(super) fn keep_session_saved(&self) {
        let window = self.downgrade();
        glib::timeout_add_seconds_local(SESSION_SAVE_SECONDS, move || {
            let Some(window) = window.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if window.saves_session() && window.is_front_window() {
                window.save_session_in_background();
            }
            glib::ControlFlow::Continue
        });
    }

    /// Whether the settings ask for the tabs to be reopened and this is a
    /// browsing window of the user's that is still shown.
    fn saves_session(&self) -> bool {
        let preferences = self.context().settings_data().preferences;
        preferences.restore_session && self.imp().remembers_session.get() && self.is_visible()
    }

    /// Whether this window is the browsing window focused last, whose tabs
    /// the next start reopens.
    fn is_front_window(&self) -> bool {
        let Some(app) = self.application() else {
            return true;
        };
        let front = app
            .windows()
            .into_iter()
            .find(|window| window.downcast_ref::<BrowserWindow>().is_some());
        front.is_none_or(|front| &front == self.upcast_ref::<gtk::Window>())
    }

    /// Writes the tabs of this window, then of the other browsing windows,
    /// on a worker thread when they differ from what this window saved
    /// last and no other window saved since.
    pub(super) fn save_session_in_background(&self) {
        let Some(saved) = self.saved_windows(OtherWindows::Included) else {
            return;
        };
        let text = saved.to_json().to_string();
        if self.imp().saved_session_text.borrow().as_deref() == Some(text.as_str()) {
            return;
        }
        // Remembered while the write runs, so the next tick does not start
        // the same write again; forgotten if it fails, so a later tick
        // tries again once the storage works (a full disk, for example).
        self.imp().saved_session_text.replace(Some(text.clone()));
        self.forget_other_saves();
        let number = NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed);
        let directory = self.context().settings_directory();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let written = gio::spawn_blocking(move || write_snapshot(&saved, number, &directory)).await;
            let failure = match written {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error,
                Err(_) => "the saving thread stopped".to_owned(),
            };
            glib::g_warning!(ox_core::LOG_DOMAIN, "The open tabs could not be saved: {failure}");
            if let Some(window) = window.upgrade() {
                let remembered = &window.imp().saved_session_text;
                if remembered.borrow().as_deref() == Some(text.as_str()) {
                    remembered.replace(None);
                }
            }
        });
    }

    /// Forgets what every other browsing window saved last: the session
    /// file holds this window's tabs now, so theirs are saved again once
    /// one of them is in front, even unchanged.
    fn forget_other_saves(&self) {
        let Some(app) = self.application() else {
            return;
        };
        for window in app.windows() {
            if let Some(other) = window
                .downcast_ref::<BrowserWindow>()
                .filter(|other| *other != self)
            {
                other.imp().saved_session_text.replace(None);
            }
        }
    }

    /// Whether this window's close saves its tabs: false once Quit saved
    /// every window, so the last one closing does not save itself alone.
    pub(crate) fn set_saves_on_close(&self, saves: bool) {
        self.imp().remembers_session.set(saves);
    }

    /// Opens the tabs of `saved` in this window, which has none yet, and
    /// shows the one that was in front. Without split view, each split
    /// tab comes back as two tabs, its active pane's in front.
    pub(crate) fn restore_session(&self, saved: &SavedSession) {
        let mut front = None;
        for (index, tab) in saved.tabs.iter().enumerate() {
            let id = self.restore_tab(tab);
            if index == saved.active_tab {
                front = id;
            }
        }
        if !self.offers_split_view() {
            self.imp().session.borrow_mut().split_tabs_apart();
        }
        let shown = front.or_else(|| self.imp().session.borrow().active_id());
        if let Some(id) = shown {
            self.imp().session.borrow_mut().activate(id);
            self.show_tab(id);
        }
    }

    /// Adds the tab `saved` at the end, split when it was, without listing
    /// it; the id it has in the strip.
    fn restore_tab(&self, saved: &SavedTab) -> Option<TabId> {
        let mut session = self.imp().session.borrow_mut();
        let mut panes = saved.panes.iter();
        let left = panes.next()?;
        let history = History::restored(left.history.clone(), left.index)?;
        let id = session.insert_moved(history, None);
        if let Some(tab) = session.tab_mut(id) {
            restore_view(tab, left);
        }
        let right = panes.next().and_then(|right| {
            let history = History::restored(right.history.clone(), right.index)?;
            let id = session.split_active(&right.uri)?;
            Some((right, history, id))
        });
        if let Some((right, history, id)) = right {
            if let Some(tab) = session.tab_mut(id) {
                tab.history = history;
                restore_view(tab, right);
            }
            if saved.active_pane == 0 {
                session.activate_beside();
            }
        }
        session.active_id()
    }
}

/// Saves the tabs of `app`'s browsing window in front at once, when the
/// settings ask for that: the session manager is about to end the session
/// (logout or shutdown), and the app may be ended before its windows
/// close.
pub(crate) fn save_front_session(app: &gtk::Application) {
    let front = app
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<BrowserWindow>().ok())
        .find(BrowserWindow::saves_session);
    let Some(window) = front else {
        return;
    };
    window.forget_other_saves();
    save_now(&window, OtherWindows::Included);
}

/// Saves every browsing window of `app` now, the one in front first, when
/// the settings ask for that, before Quit closes them, and keeps the
/// windows from saving themselves again as they close: the next start
/// reopens them all. Returns the windows that will not save again, to give
/// back [`BrowserWindow::set_saves_on_close`] if one of them stays open.
pub(crate) fn save_windows_for_quit(app: &gtk::Application) -> Vec<BrowserWindow> {
    save_front_session(app);
    let windows: Vec<BrowserWindow> = app
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<BrowserWindow>().ok())
        .filter(BrowserWindow::saves_session)
        .collect();
    for window in &windows {
        window.set_saves_on_close(false);
    }
    windows
}

/// Has the browsing window of `app` in front save every window on a
/// worker thread, after one of them closed.
fn save_front_windows_in_background(app: &gtk::Application) {
    let front = app
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<BrowserWindow>().ok())
        .find(BrowserWindow::saves_session);
    if let Some(window) = front {
        window.save_session_in_background();
    }
}

/// Gives the restored pane `tab` the selection and scroll position of
/// `saved`, for its first listing.
fn restore_view(tab: &mut Tab, saved: &TabSnapshot) {
    tab.selected.clone_from(&saved.selection);
    tab.scroll_after_listing = Some(saved.scroll);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{application, Fixture, TestWindow};

    /// The window's tabs, a split one included, come back in a new window
    /// in their order, with the tab and the pane that were in front.
    ///
    /// parity: TAB-053
    #[gtk::test]
    fn a_saved_window_reopens_its_tabs_and_split_panes() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");
        test.window.split_tab(Some(&fixture.uri())).expect("a folder");
        let saved = test.window.saved_session().expect("tabs to save");

        let restored = BrowserWindow::new(&application(), test.window.context());
        restored.restore_session(&saved);

        let session = restored.imp().session.borrow();
        let uris: Vec<&str> = session.tabs().iter().map(Tab::uri).collect();
        assert_eq!(uris, [fixture.uri(), fixture.uri()]);
        let front = session.active().expect("a tab in front");
        assert_eq!(front.side, PaneSide::End);
        let beside = front.beside().expect("the second tab is split");
        assert_eq!(beside.uri(), fixture.uri_of("Documents"));
        drop(session);
        restored.destroy();
    }

    /// The saved tabs of `test`'s window: each tab's location, its history
    /// and where it is in it, and the tab in front.
    fn saved_tabs(test: &TestWindow) -> (Vec<(String, Vec<String>, usize)>, usize) {
        let saved = test.window.saved_session().expect("tabs to save");
        let tabs = saved.tabs.iter().map(|tab| {
            let pane = &tab.panes[tab.active_pane];
            (pane.uri.clone(), pane.history.clone(), pane.index)
        });
        (tabs.collect(), saved.active_tab)
    }

    /// Settings is a location a folder's tab can go to: such a tab comes
    /// back at its folder, with its Back history up to there, whether it
    /// was at Settings or at one of its categories. Settings itself is not
    /// restored, and a tab opened for Settings (Ctrl+,) is left out, with
    /// the tab before it in front.
    ///
    /// parity: TAB-053, SET-001
    #[gtk::test]
    fn a_folder_tab_at_settings_comes_back_at_its_folder() {
        let fixture = Fixture::standard();
        let documents = fixture.uri_of("Documents");
        let test = TestWindow::open(&fixture.uri());
        test.window.add_tab(&fixture.uri()).expect("a second tab");
        test.window.navigate(&documents).expect("Documents");
        test.wait_for_listing("Documents");
        let folder_tab = (documents.clone(), vec![fixture.uri(), documents.clone()], 1_usize);
        let first_tab = (fixture.uri(), vec![fixture.uri()], 0_usize);

        // The second tab goes to Settings, as "Settings" typed in its
        // address bar takes it there.
        test.window.navigate("settings:").expect("Settings");
        let (tabs, active) = saved_tabs(&test);
        assert_eq!(tabs, [first_tab.clone(), folder_tab.clone()]);
        assert_eq!(active, 1, "the tab that was at Settings is in front");

        // And on to a category.
        test.window
            .navigate("ox:settings/appearance")
            .expect("Appearance");
        let (tabs, active) = saved_tabs(&test);
        assert_eq!(tabs, [first_tab.clone(), folder_tab.clone()]);
        assert_eq!(active, 1);

        // The second tab goes back to its folder; then Ctrl+, in the
        // first tab opens a tab of its own, which is left out.
        test.activate("back", None);
        test.activate("back", None);
        test.wait_for_listing("Documents again");
        test.activate("previous-tab", None);
        test.activate("settings", None);
        assert_eq!(test.window.tab_count(), 3);
        let (tabs, active) = saved_tabs(&test);
        let uris: Vec<&str> = tabs.iter().map(|(uri, ..)| uri.as_str()).collect();
        assert_eq!(
            uris,
            [fixture.uri(), documents.clone()],
            "the folder Ctrl+, was pressed in does not come back twice"
        );
        assert_eq!(active, 1, "the last tab kept before the Settings tab");

        // Back in the Settings tab shows the folder: a folder's tab now.
        test.activate("back", None);
        test.wait_for_listing("the folder behind Settings");
        let (tabs, active) = saved_tabs(&test);
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[2].0, fixture.uri());
        assert_eq!(active, 2);
    }

    /// A tab opened only for Settings stays one when it is closed and
    /// reopened (Ctrl+Shift+T) and when it is duplicated: the saved
    /// session leaves it and its copy out, so the folder it was opened
    /// from comes back once, not once per such tab.
    ///
    /// parity: TAB-053, TAB-016
    #[gtk::test]
    fn a_settings_tab_reopened_or_duplicated_is_still_left_out() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.activate("settings", None);
        let front = || test.window.imp().session.borrow().active_id();
        let settings = front();
        let only_the_folder = |why: &str| {
            let (tabs, active) = saved_tabs(&test);
            let uris: Vec<&str> = tabs.iter().map(|(uri, ..)| uri.as_str()).collect();
            assert_eq!(uris, [fixture.uri()], "{why}");
            assert_eq!(active, 0, "{why}");
        };
        only_the_folder("with the Settings tab open");

        test.activate("close-tab", None);
        test.wait_for_listing("the folder's tab");
        test.activate("reopen-closed-tab", None);
        assert!(test.window.shows_settings(), "Settings is back");
        assert_ne!(front(), settings, "as a new tab");
        only_the_folder("after closing and reopening the Settings tab");

        let duplicate = crate::window::WindowAction::DuplicateTab.detailed_name();
        let target = front().expect("a tab in front").to_variant();
        WidgetExt::activate_action(&test.window, &duplicate, Some(&target)).expect("Duplicate tab");
        assert_eq!(test.window.tab_count(), 3);
        only_the_folder("after duplicating the Settings tab");

        // A copy taken to a folder is a folder's tab, as the original is.
        test.window
            .navigate(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the folder in the copy");
        let (tabs, _) = saved_tabs(&test);
        assert_eq!(tabs.len(), 2);
    }

    /// A tab opened for Settings that went Back to the folder behind it
    /// has shown a folder: it is a folder's tab from then on, also when
    /// Forward takes it to Settings again, and comes back at its folder.
    /// Steps between pages of Settings change nothing.
    ///
    /// parity: TAB-053, SET-001
    #[gtk::test]
    fn a_settings_tab_that_went_back_to_its_folder_is_a_folders_tab() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.activate("settings", None);
        test.window
            .navigate("ox:settings/appearance")
            .expect("Appearance");
        test.activate("back", None);
        test.activate("forward", None);
        let (tabs, _) = saved_tabs(&test);
        assert_eq!(tabs.len(), 1, "steps inside Settings keep it a Settings tab");

        test.activate("back", None);
        test.activate("back", None);
        test.wait_for_listing("the folder behind Settings");
        test.activate("forward", None);
        assert!(test.window.shows_settings(), "Forward is Settings again");

        let (tabs, active) = saved_tabs(&test);
        let uris: Vec<&str> = tabs.iter().map(|(uri, ..)| uri.as_str()).collect();
        assert_eq!(uris, [fixture.uri(), fixture.uri()]);
        assert_eq!(active, 1);
    }

    /// A tab left out before the tab in front does not shift which tab
    /// comes back in front; a window with nothing but Settings saves no
    /// session.
    ///
    /// parity: TAB-053
    #[gtk::test]
    fn the_tab_in_front_stays_in_front_when_a_settings_tab_is_left_out() {
        let fixture = Fixture::standard();
        let test = TestWindow::open("settings:");
        assert!(test.window.saved_session().is_none(), "only Settings");
        test.window.add_tab(&fixture.uri()).expect("a folder");
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("another folder");
        test.wait_for_listing("the last tab");

        let (tabs, active) = saved_tabs(&test);

        let uris: Vec<&str> = tabs.iter().map(|(uri, ..)| uri.as_str()).collect();
        assert_eq!(uris, [fixture.uri(), fixture.uri_of("Documents")]);
        assert_eq!(active, 1);
    }
}
