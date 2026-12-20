// SPDX-License-Identifier: AGPL-3.0-only
//! Start one directory listing while the pointer rests on its row.
//! Only navigation to that child in the same tab can take it over.
//! Nothing is added to history or displayed until the usual open checks
//! have succeeded.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::{Entry, EntryKind, FolderPreload};
use ox_core::location::{is_smb_location, parent_location};

use super::session::TabId;
use super::BrowserWindow;
use crate::folder_view::watch::{self, Watch};

const DWELL: Duration = Duration::from_millis(100);
const LIFETIME: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub(super) struct Hover {
    uri: String,
    tab: TabId,
    timer: Option<glib::SourceId>,
    ready: Option<Started>,
}

impl Drop for Hover {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

#[derive(Debug)]
struct Started {
    since: Instant,
    reader: FolderPreload,
    watch: Watch,
    state: Rc<Cell<WatchState>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchState {
    Waiting,
    Changed,
    Adopted,
}

impl BrowserWindow {
    pub(super) fn hover_folder(&self, entry: Option<&Entry>) {
        let slot = &self.imp().folder_hover;
        let candidate = entry.filter(|entry| {
            entry.kind == EntryKind::Directory
                && !entry.is_virtual
                && !entry.is_symlink
                && (entry.uri.starts_with("file:") || entry.uri.starts_with("smb:"))
        });
        if slot.borrow().as_ref().map(|hover| &hover.uri) == candidate.map(|entry| &entry.uri) {
            return;
        }
        slot.take();
        let Some(entry) = candidate else { return };
        let Some(tab) = self.imp().session.borrow().active_id() else {
            return;
        };
        let window = self.downgrade();
        let timer = glib::timeout_add_local_once(DWELL, move || {
            if let Some(window) = window.upgrade() {
                window.start_hover_listing();
            }
        });
        slot.replace(Some(Hover {
            uri: entry.uri.clone(),
            tab,
            timer: Some(timer),
            ready: None,
        }));
    }

    fn may_preload(&self, uri: &str) -> bool {
        let options = self.context().settings_data().preferences.view_options;
        options.preload_folders
            && (!self.is_remote_folder(uri) || options.remote_previews)
            && self
                .context()
                .network()
                .sign_out_registry()
                .check_listing(uri)
                .is_ok()
    }

    fn start_hover_listing(&self) {
        let slot = &self.imp().folder_hover;
        let Some(mut hover) = slot.take() else { return };
        hover.timer = None;
        let tab = hover.tab;
        let uri = &hover.uri;
        // Skip search results elsewhere, server roots, shortcuts and
        // locations which would open a separate window.
        if !self.imp().session.borrow().is_active(tab)
            || parent_location(uri) != self.current_uri()
            || (is_smb_location(uri) && ox_core::location::is_smb_share_root(uri))
            || self.opens_folders_in_own_window()
            || !self.may_preload(uri)
        {
            return;
        }
        // Monitor from the start, so an edit in the hover interval is
        // either cause to discard the reader or a normal folder change.
        let state = Rc::new(Cell::new(WatchState::Waiting));
        let changed = Rc::clone(&state);
        let window = self.downgrade();
        let watch = watch::watch_folder(uri, move || {
            if changed.get() == WatchState::Adopted {
                if let Some(window) = window.upgrade() {
                    window.folder_changed(tab);
                }
            } else {
                changed.set(WatchState::Changed);
            }
        });
        let gone = Rc::clone(&state);
        watch.when_gone(move || gone.set(WatchState::Changed));
        let Ok(reader) = FolderPreload::start(uri) else {
            return;
        };
        hover.ready = Some(Started {
            since: Instant::now(),
            reader,
            watch,
            state,
        });
        let window = self.downgrade();
        hover.timer = Some(glib::timeout_add_local_once(LIFETIME, move || {
            if let Some(window) = window.upgrade() {
                if let Some(hover) = window.imp().folder_hover.borrow_mut().as_mut() {
                    hover.timer = None;
                    hover.ready = None;
                }
            }
        }));
        slot.replace(Some(hover));
    }

    pub(super) fn take_preload(&self, tab: TabId, uri: &str) -> Option<(Watch, FolderPreload)> {
        let mut hover = self.imp().folder_hover.take()?;
        let early = hover.ready.take()?;
        if hover.tab != tab
            || hover.uri != uri
            || early.since.elapsed() >= LIFETIME
            || early.state.get() != WatchState::Waiting
            || !self.may_preload(uri)
        {
            return None;
        }
        early.state.set(WatchState::Adopted);
        Some((early.watch, early.reader))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};

    /// parity: PERF-002, NAV-016
    #[gtk::test]
    fn opening_the_hovered_folder_keeps_its_reader_and_watch() {
        let fixture = Fixture::standard();
        for index in 0..80 {
            fixture.write(&format!("Documents/Note {index}.txt"));
        }
        let test = TestWindow::open(&fixture.uri());
        let window = &test.window;
        let position = test.position_of("Documents");
        let view = window.folder_pane().view_widget();
        let slot = &window.imp().folder_hover;
        wait_until("the pointer over Documents to start reading", || {
            let Some(point) = window
                .folder_pane()
                .owners()
                .widget_at(position)
                .and_then(|row| row.compute_point(&view, &gtk::graphene::Point::new(2.0, 2.0)))
            else {
                return false;
            };
            window.pointer_over_items(&view, Some((point.x().into(), point.y().into())));
            slot.borrow().as_ref().is_some_and(|hover| hover.ready.is_some())
        });
        assert_eq!(window.current_uri(), Some(fixture.uri()));
        let watch = slot
            .borrow()
            .as_ref()
            .and_then(|hover| hover.ready.as_ref())
            .unwrap()
            .watch
            .id();
        window.activate_item(position);
        wait_until("the whole folder", || {
            window.is_listed() && test.names().len() == 80
        });
        let session = window.imp().session.borrow();
        assert_eq!(session.active().unwrap().watch.as_ref().unwrap().id(), watch);
        assert!(slot.borrow().is_none());
    }
}
