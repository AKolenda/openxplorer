// SPDX-License-Identifier: AGPL-3.0-only
//! Start one directory listing while the pointer rests on its row.
//! Only navigation to that child in the same tab can take it over.
//! Nothing is added to history or displayed until the usual open checks
//! have succeeded.
//!
//! A folder on an SMB share is preloaded too while it is the one item
//! selected, or named by the address being typed: every request to a
//! share is several round trips to its server.
//!
//! For the same reason a share's folder is opened by its listing
//! ([`BrowserWindow::open_share_folder`]). `GVfs` serves one request at a
//! time per share, so asking first whether the item is still a folder
//! nearly doubled the wait for its rows. A folder that lists answers that
//! question itself; one that does not is asked about as any other item,
//! so what is said and done about it stays the same.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::{Entry, EntryError, EntryKind, FolderPreload};
use ox_core::location::{is_smb_location, is_smb_share_root, parent_location, smb_share_of};

use super::session::TabId;
use super::BrowserWindow;
use crate::folder_view::watch::{self, Watch};

const DWELL: Duration = Duration::from_millis(100);
const LIFETIME: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub(super) struct Hover {
    uri: String,
    tab: TabId,
    named: Named,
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

/// What named the folder a preload is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    /// Its row in the folder shown.
    Row,
    /// The address being typed.
    Address,
}

#[derive(Debug)]
struct Started {
    /// The folder listed, as going there spells it.
    uri: String,
    since: Instant,
    reader: FolderPreload,
    watch: Watch,
    state: Rc<Cell<WatchState>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchState {
    Waiting,
    Changed,
    /// The folder shows in this tab now.
    Adopted(TabId),
}

impl Started {
    /// Starts watching and listing `uri`, watching first, so an edit made
    /// meanwhile is either cause to discard the reader or a normal folder
    /// change.
    fn new(window: &BrowserWindow, uri: &str) -> Result<Self, EntryError> {
        let state = Rc::new(Cell::new(WatchState::Waiting));
        let changed = Rc::clone(&state);
        let window = window.downgrade();
        let watch = watch::watch_folder(uri, move || {
            if let WatchState::Adopted(tab) = changed.get() {
                if let Some(window) = window.upgrade() {
                    window.folder_changed(tab);
                }
            } else {
                changed.set(WatchState::Changed);
            }
        });
        let gone = Rc::clone(&state);
        watch.when_gone(move || gone.set(WatchState::Changed));
        Ok(Self {
            uri: uri.to_owned(),
            since: Instant::now(),
            reader: FolderPreload::start(uri)?,
            watch,
            state,
        })
    }

    /// Hands the listing over to `tab`, which shows the folder now.
    fn adopt(self, tab: TabId) -> (Watch, FolderPreload) {
        self.state.set(WatchState::Adopted(tab));
        (self.watch, self.reader)
    }
}

/// A folder on a share whose first rows are read, for the tab that goes
/// there next. Dropping it cancels its listing.
#[derive(Debug)]
pub(super) struct OpenedFolder {
    started: Started,
    /// Its listing began before the user opened it.
    was_preloaded: bool,
}

/// Whether the share location `uri` is named like a file of a known type,
/// which is asked about before it is listed.
fn is_named_like_a_file(uri: &str) -> bool {
    let name = uri.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    // The end of a version number is a manual page's ending too.
    let has_ending = name
        .rsplit_once('.')
        .is_some_and(|(_, ending)| ending.contains(|c: char| c.is_ascii_alphabetic()));
    if is_smb_share_root(uri) || !has_ending {
        return false;
    }
    let name = glib::Uri::unescape_string(name, None).unwrap_or_else(|| name.into());
    let (_, is_uncertain) = gtk::gio::content_type_guess(Some(name.as_str()), None::<&[u8]>);
    !is_uncertain
}

impl BrowserWindow {
    /// Opens the folder `uri` of an SMB share by listing it, taking over
    /// its preload if there is one: ready once its first rows are read.
    ///
    /// # Errors
    ///
    /// Why its listing failed, or [`EntryError::NotSupported`] for a
    /// location on no share, or one being signed out. Except for a share to
    /// mount first, look the item up as any other, which says why.
    pub(super) async fn open_share_folder(&self, uri: &str) -> Result<OpenedFolder, EntryError> {
        if smb_share_of(uri).is_none() || !self.network_allows_listing(uri) {
            return Err(EntryError::NotSupported(String::new()));
        }
        #[cfg(test)]
        crate::test_support::held::wait_while_held(uri).await;
        // As the navigation that takes the listing over spells it.
        let uri = self.resolve_address(uri)?;
        let tab = self.imp().session.borrow().active_id();
        let preloaded = tab.and_then(|tab| self.take_started(tab, &uri));
        let was_preloaded = preloaded.is_some();
        let started = match preloaded {
            Some(started) => started,
            None => Started::new(self, &uri)?,
        };
        started.reader.opened().await?;
        Ok(OpenedFolder {
            started,
            was_preloaded,
        })
    }

    /// Opens the address `uri` as [`Self::open_share_folder`] does; `None`
    /// when it has to be looked up as any other address, as one named like
    /// a file always is.
    pub(super) async fn open_share_address(&self, uri: &str) -> Option<OpenedFolder> {
        if is_named_like_a_file(uri) {
            return None;
        }
        self.open_share_folder(uri).await.ok()
    }

    /// Whether no server is being signed out of that `uri` is on.
    fn network_allows_listing(&self, uri: &str) -> bool {
        self.context()
            .network()
            .sign_out_registry()
            .check_listing(uri)
            .is_ok()
    }

    /// Runs `navigate`, whose tab takes over the listing of `opened` when
    /// it goes to that folder.
    pub(super) fn with_opened_folder<R>(
        &self,
        opened: Option<OpenedFolder>,
        navigate: impl FnOnce() -> R,
    ) -> R {
        self.imp().opened_folder.replace(opened);
        let result = navigate();
        self.imp().opened_folder.take();
        result
    }

    /// The listing of the folder `uri` that tab `id` was opened with.
    pub(super) fn take_opened_folder(&self, id: TabId, uri: &str) -> Option<(Watch, FolderPreload)> {
        let opened = self.imp().opened_folder.take()?;
        if opened.started.uri != uri || opened.started.state.get() != WatchState::Waiting {
            return None;
        }
        if opened.was_preloaded {
            self.check_preloaded_folder(id, uri);
        }
        Some(opened.started.adopt(id))
    }

    /// Asks whether the preloaded folder `uri` tab `id` opened was still
    /// there by then, as no change on a share is seen: if not, it is listed
    /// again, which leaves it.
    fn check_preloaded_folder(&self, id: TabId, uri: &str) {
        let uri = uri.to_owned();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let is_gone = match super::activation::query_entry(&uri).await {
                    Ok(entry) => !entry.is_dir,
                    Err(error) => matches!(error, EntryError::NotFound(_) | EntryError::NotDirectory(_)),
                };
                let shows_it = |tab: &super::session::Tab| tab.uri() == uri;
                let is_shown = window.imp().session.borrow().tab(id).is_some_and(shows_it);
                if is_gone && is_shown {
                    window.folder_changed(id);
                }
            }
        ));
    }

    /// Preloads the one item selected when it is a folder on a share, as
    /// Enter opens it next.
    pub(super) fn preload_selected_folder(&self) {
        let model = self.folder_pane().model();
        if model.summary().count != 1 {
            return;
        }
        let selected = model.first_selected().and_then(|position| model.item(position));
        if let Some(item) = selected.filter(|item| is_smb_location(&item.entry().uri)) {
            self.hover_folder(Some(item.entry()));
        }
    }

    /// Preloads the folder `uri` of a share, named by the address being
    /// typed, as Enter opens it next.
    pub(super) fn preload_typed_folder(&self, uri: &str) {
        if smb_share_of(uri).is_some() {
            self.preload_when_settled(uri, Named::Address);
        }
    }

    pub(super) fn hover_folder(&self, entry: Option<&Entry>) {
        let candidate = entry.filter(|entry| {
            entry.kind == EntryKind::Directory
                && !entry.is_virtual
                && !entry.is_symlink
                && (entry.uri.starts_with("file:") || entry.uri.starts_with("smb:"))
        });
        match candidate {
            Some(entry) => self.preload_when_settled(&entry.uri, Named::Row),
            None => drop(self.imp().folder_hover.take()),
        }
    }

    /// Stops the preload of the folder whose row the pointer was over,
    /// unless `under_pointer`, the item there now, is that folder.
    pub(super) fn keep_hovered_folder(&self, under_pointer: Option<&Entry>) {
        let slot = &self.imp().folder_hover;
        let is_elsewhere = slot.borrow().as_ref().is_some_and(|hover| {
            matches!(hover.named, Named::Row) && under_pointer.is_none_or(|entry| entry.uri != hover.uri)
        });
        if is_elsewhere {
            drop(slot.take());
        }
    }

    /// Lists `uri` once it was the folder `named` for a moment.
    fn preload_when_settled(&self, uri: &str, named: Named) {
        let slot = &self.imp().folder_hover;
        if slot.borrow().as_ref().is_some_and(|hover| hover.uri == uri) {
            return;
        }
        slot.take();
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
            uri: uri.to_owned(),
            tab,
            named,
            timer: Some(timer),
            ready: None,
        }));
    }

    fn may_preload(&self, uri: &str) -> bool {
        let options = self.context().settings_data().preferences.view_options;
        options.preload_folders
            && (!self.is_remote_folder(uri) || options.remote_previews)
            && self.network_allows_listing(uri)
            && !ox_core::entry::is_silent(uri)
    }

    fn start_hover_listing(&self) {
        let slot = &self.imp().folder_hover;
        let Some(mut hover) = slot.take() else { return };
        hover.timer = None;
        let tab = hover.tab;
        let uri = &hover.uri;
        // Skip search results elsewhere, server roots, shortcuts and
        // locations which would open a separate window.
        let skips_row = || {
            parent_location(uri) != self.current_uri()
                || (is_smb_location(uri) && is_smb_share_root(uri))
                || self.opens_folders_in_own_window()
        };
        if !self.imp().session.borrow().is_active(tab)
            || (hover.named == Named::Row && skips_row())
            || !self.may_preload(uri)
        {
            return;
        }
        // `GVfs` escapes a name on a share otherwise than the address the
        // folder opens at does.
        let opens_at = if is_smb_location(uri) {
            self.resolve_address(uri).unwrap_or_else(|_| uri.clone())
        } else {
            uri.clone()
        };
        let Ok(started) = Started::new(self, &opens_at) else {
            return;
        };
        hover.ready = Some(started);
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
        self.take_started(tab, uri).map(|started| started.adopt(tab))
    }

    /// The preload of `uri` for `tab`, if it is still good.
    fn take_started(&self, tab: TabId, uri: &str) -> Option<Started> {
        let mut hover = self.imp().folder_hover.take()?;
        let early = hover.ready.take()?;
        let is_good = hover.tab == tab
            && early.uri == uri
            && early.since.elapsed() < LIFETIME
            && early.state.get() == WatchState::Waiting
            && self.may_preload(uri);
        is_good.then_some(early)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};

    #[test]
    fn only_a_share_address_named_like_a_file_is_looked_up_first() {
        for file in ["Report.pdf", "Plans/Site%20plan.docx", "photo.JPG"] {
            assert!(
                is_named_like_a_file(&format!("smb://studio-nas/media/{file}")),
                "{file}"
            );
        }
        for folder in ["", "/", "/Plans", "/Plans/2026.03", "/Release%201.2/"] {
            assert!(
                !is_named_like_a_file(&format!("smb://studio-nas/media{folder}")),
                "{folder}"
            );
        }
        assert!(!is_named_like_a_file("smb://studio-nas/archive.zip"), "a share");
    }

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
