// SPDX-License-Identifier: AGPL-3.0-only
//! Listing a tab's folder and keeping it current.
//!
//! Ports `load` and the directory-monitor refresh in `v2.0.0:desktop/ui/app.js`
//! and `v2.0.0:desktop/winspace.py`:
//!
//! - Moving to a folder clears the rows and fills them batch by batch. The
//!   blank list shows at once, and the address bar its progress; only a
//!   listing that takes longer than a moment says "Working on it...", as
//!   Windows Explorer does. Landing pages never show it.
//! - Listing the same folder again (F5, or a change the monitor saw) keeps
//!   the rows on screen and merges the new listing in when it is complete,
//!   so scroll position, keyboard focus and selection survive.
//! - The folder watch lives as long as the tab shows the folder, so changes
//!   made while a listing runs are not lost: they list it once more after.
//! - A location that turns out to be a file opens its folder instead, and
//!   the file itself when the user asked for it.
//! - A share that is not mounted is mounted once, asking for credentials
//!   if needed, and listed again from empty rows (`retry_list` in
//!   winspace.py, NET-004), unless another application asked to show it:
//!   that tab says it is not mounted until the user asks to connect. A
//!   server being signed out is not listed
//!   (NET-023), and a listed SMB location joins the session's Network
//!   list (NET-016).
//! - Network is listed like a folder, as in Windows 11: its listing
//!   discovers the computers on the network, each pass's new ones a batch
//!   (`crate::network::discover_computers`), and records whether
//!   discovery could run, for Network's info bar.
//! - A folder that disappears while shown gives way to the nearest
//!   existing folder above it (NAV-039).
//! - A folder whose drive or share goes away drops its rows and says the
//!   drive or share was disconnected.

mod denied_folder;
mod disconnected;
pub(super) use disconnected::disconnected_message;
mod mount_retry;
mod network_error;
mod removed_folder;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{Entry, EntryError};
use ox_core::integration::FOLDER_CONTENT_TYPE;
use ox_core::location::{
    is_archive_location, is_smb_location, parent_location, remember_cloud_name, unnamed_cloud_folders,
    ArchiveLocation, GALLERY_URI, RECENT_LOCATIONS_URI,
};
use ox_core::search::HiddenItems;

use crate::app_context::add_to_desktop_history;
use crate::folder_view::gallery_view::GalleryCanvas;
use crate::folder_view::item::FileItem;
use crate::folder_view::{loader, reconcile, watch};
use crate::locations::Page;

use super::file_ops::DriveMayHaveChanged;
use super::folder_pane::FolderPane;
use super::listing_state::{ListingEnd, ListingState, ReloadTiming};
use super::session::TabId;
use super::BrowserWindow;
pub(super) use mount_retry::at_remote_home;
use mount_retry::MountRetry;

/// Whether a change to the folder of a tab waits until the tab is shown:
/// a background tab on a network share is not listed again, and so never
/// asks for a sign-in, merely because its folder changed. Local folders in
/// the background stay current, keeping their selection and scroll.
fn waits_until_shown(is_visible: bool, uri: &str) -> bool {
    !is_visible && is_smb_location(uri)
}

/// Why a tab is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoadMode {
    /// The tab moved to this location: start empty, show rows as they come.
    Navigate,
    /// The same location again: keep the rows until the listing is done.
    Reload,
}

/// The start of a load: what is listed, and which load it is.
#[derive(Debug)]
struct LoadStart {
    /// The location the tab shows.
    uri: String,
    /// Results of an older generation are ignored.
    generation: u64,
    /// The previous listing of the location succeeded, so it was shown.
    was_shown: bool,
}

/// How long Gallery's first listing reads before it shows the photos it
/// read so far (HOME-039).
const SHOW_READ_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
/// How long Gallery's first listing reads before it shows the photos read
/// so far as soon as they fill the screen (HOME-040); a listing that ends
/// sooner lays every photo out once.
const SHOW_FULL_SCREEN_AFTER: std::time::Duration = std::time::Duration::from_millis(100);

/// Gallery's first listing, once it shows the photos read so far.
#[derive(Default)]
struct GalleryOpening {
    /// The photos read so far show.
    shown: std::cell::Cell<bool>,
    /// Photos read since, which belong among those on screen, laid out
    /// when the listing ends.
    waiting: RefCell<Vec<Entry>>,
    /// Shows the photos read so far, while it has not.
    timer: RefCell<Option<glib::SourceId>>,
    /// Lets the photos read so far show once they fill the screen.
    early: RefCell<Option<glib::SourceId>>,
    /// The photos read so far may show once they fill the screen.
    may_show_early: std::cell::Cell<bool>,
}

impl GalleryOpening {
    /// Stops the timers that have not fired.
    fn stop_timers(&self) {
        for timer in [self.timer.take(), self.early.take()].into_iter().flatten() {
            timer.remove();
        }
    }
}

/// One listing of one tab.
#[derive(Debug)]
struct LoadRun {
    tab: TabId,
    /// The location listed.
    uri: String,
    /// Results of an older generation are ignored.
    generation: u64,
    mode: LoadMode,
    /// The previous listing of the location succeeded, so it was shown.
    was_shown: bool,
    /// Whether an unmounted share may still be mounted.
    mount_retry: MountRetry,
    /// A reload's rows, held back until the listing is complete.
    held_rows: RefCell<Vec<Entry>>,
    /// Counts the listing as work for the folder's watch while it runs.
    _work: Option<watch::Work>,
}

impl BrowserWindow {
    /// Lists tab `id`'s location.
    pub(super) fn load_tab(&self, id: TabId, mode: LoadMode) {
        let mode = if self.leave_home_page_while_off(id) {
            LoadMode::Navigate
        } else {
            mode
        };
        let is_active = self.imp().session.borrow().is_active(id);
        if is_active {
            // A folder that keeps changing is listed again and again, which
            // must not cut off a name being typed.
            if mode == LoadMode::Navigate {
                self.reset_typeahead();
            }
            // A folder lists itself again as its files change, which must
            // not take away what an operation there has just said.
            if mode == LoadMode::Navigate {
                self.hide_message();
            }
            if mode == LoadMode::Reload {
                self.folder_pane()
                    .model()
                    .tree()
                    .refresh_expanded(self.watch_work(id, watch::Task::Details));
            }
        }
        if mode == LoadMode::Navigate {
            // The user took the tab elsewhere: what an application asked
            // to show no longer holds back a mount.
            if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
                tab.waits_to_mount = false;
            }
            self.supersede_activations(id);
            // The tab goes elsewhere: a location it was still going to is
            // cancelled, and nothing of it lands here (VIEW-068).
            self.cancel_opening(id);
        }
        let Some(start) = self.begin_load(id, mode) else {
            return;
        };
        let early = if mode == LoadMode::Navigate {
            self.take_opened_folder(id, &start.uri)
                .or_else(|| is_active.then(|| self.take_preload(id, &start.uri)).flatten())
        } else {
            None
        };
        let (watch, preload) = early.unzip();
        if start.uri != GALLERY_URI {
            // Leaving Gallery stops watching its photo folders.
            if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
                tab.gallery_watch = None;
            }
        }
        if Page::drawn_at(&start.uri).is_some() {
            self.finish_page(id);
            return;
        }
        if mode == LoadMode::Navigate {
            self.clear_rows(id);
            if is_active {
                let store = self.imp().session.borrow().tab(id).map(|tab| tab.store.clone());
                if let Some(store) = store {
                    self.follow_folder_style(&store, &start.uri);
                }
            }
        }
        let signing_out = self.context().network().sign_out_registry();
        if let Err(refusal) = signing_out.check_listing(&start.uri) {
            self.refuse_listing(id, mode, EntryError::Failed(refusal.to_string()));
            return;
        }
        if is_archive_location(&start.uri) {
            // Nothing to watch inside a ZIP; F5 reads it again.
            if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
                tab.watch = None;
            }
        } else {
            self.keep_watching(id, &start.uri, watch);
        }
        self.redraw_pane(id);
        let listing = self.start_listing(id, &start, mode, MountRetry::Allowed, preload);
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            tab.listing = Some(listing);
        }
    }

    /// Ends tab `id`'s listing with `error` before anything was read; a
    /// cancelled one ends without a message.
    fn refuse_listing(&self, id: TabId, mode: LoadMode, error: EntryError) {
        if error != EntryError::Cancelled {
            self.fail_load(id, mode, error);
        }
        let end = self.imp().session.borrow_mut().end_listing(id);
        if end != ListingEnd::TabClosed {
            self.redraw_pane(id);
        }
    }

    /// Starts a load of tab `id`, or `None` once the tab has closed.
    /// Has tab `id` show the home folder instead of the Home page while
    /// "Open Quick access on Home" is off (NAV-038); whether it did. The
    /// Home page is reached through history, a restored session or a
    /// tab left on it when the setting was turned off, none of which
    /// pass through `resolve_address`.
    fn leave_home_page_while_off(&self, id: TabId) -> bool {
        if self.context().settings_data().preferences.home_quick_access {
            return false;
        }
        let home_folder = self.imp().locations.borrow().home_uri();
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else {
                return false;
            };
            if !crate::locations::is_home_alias(tab.uri()) {
                return false;
            }
            tab.history.replace_current(&home_folder);
        }
        if self.imp().session.borrow().is_active(id) {
            self.render_navigation();
        }
        true
    }

    fn begin_load(&self, id: TabId, mode: LoadMode) -> Option<LoadStart> {
        let mut session = self.imp().session.borrow_mut();
        let tab = session.tab_mut(id)?;
        let was_shown = tab.error.is_none();
        let generation = tab.begin_load();
        tab.reloading = mode == LoadMode::Reload;
        let uri = tab.uri().to_owned();
        Some(LoadStart {
            uri,
            generation,
            was_shown,
        })
    }

    /// A landing page needs no listing and no watch: it is listed as soon
    /// as it is shown.
    fn finish_page(&self, id: TabId) {
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            tab.listing_state = ListingState::Listed;
            tab.watch = None;
            // A page has no first item to give the keyboard: a request
            // made for it ends here, not on the next folder listed.
            tab.first_item_focus = super::session::FirstItemFocus::None;
        }
        // A page lists no files: the rows of the folder the tab left go,
        // so nothing hidden behind the page can be selected, cut, copied
        // or deleted (SEL-004).
        self.clear_rows(id);
        if !self.imp().session.borrow().is_active(id) {
            self.redraw_pane(id);
            return;
        }
        self.render_landing();
        self.update_content();
    }

    fn clear_rows(&self, id: TabId) {
        let Some(store) = self.tab_store(id) else { return };
        // Another folder, or a failed reload: its groups start expanded.
        for pane in self.folder_panes() {
            pane.model().expand_groups_of(&store);
        }
        self.change_model(|| store.remove_all());
    }

    /// Watches `uri` for tab `id`, keeping the existing watch when the tab
    /// already watches it. Watching starts before the listing, so changes
    /// made during a first listing are seen too.
    fn keep_watching(&self, id: TabId, uri: &str, early: Option<watch::Watch>) {
        // Recent locations and Network are no folders to watch; F5 lists
        // them again. Network drops the watch of the folder the tab left,
        // whose changes would otherwise list Network again.
        if Page::from_uri(uri) == Some(Page::Network) {
            if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
                tab.watch = None;
            }
            return;
        }
        if uri == RECENT_LOCATIONS_URI {
            return;
        }
        if uri == GALLERY_URI {
            self.watch_gallery(id);
            return;
        }
        let watched = self
            .imp()
            .session
            .borrow()
            .tab(id)
            .and_then(|tab| tab.watch.as_ref().map(|watch| watch.uri().to_owned()));
        if watched.as_deref() == Some(uri) {
            return;
        }
        let watch = early.unwrap_or_else(|| {
            watch::watch_folder(
                uri,
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move || window.folder_changed(id)
                ),
            )
        });
        self.follow_watch_health(&watch);
        watch.when_gone(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.folder_unmounted(id)
        ));
        watch.while_changing(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            false,
            move || window.imp().session.borrow().is_on_screen(id)
        ));
        // Listing an item again that is written to would end its rename.
        watch.wait_while(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            false,
            move || window.imp().session.borrow().is_on_screen(id) && window.edits_a_name()
        ));
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            tab.watch = Some(watch);
        }
    }

    /// Counts work for tab `id`'s folder until dropped, so that a folder
    /// which keeps changing is listed again only after a rest.
    pub(super) fn watch_work(&self, id: TabId, task: watch::Task) -> Option<watch::Work> {
        let session = self.imp().session.borrow();
        session.tab(id)?.watch.as_ref().map(|watch| watch.work(task))
    }

    /// The watched folder changed: list it again, or once more after the
    /// listing that is running now. A network folder in a background tab
    /// waits until the tab is shown (TAB-056).
    pub(super) fn folder_changed(&self, id: TabId) {
        {
            let mut session = self.imp().session.borrow_mut();
            let is_visible = session.is_on_screen(id);
            let Some(tab) = session.tab_mut(id) else { return };
            if waits_until_shown(is_visible, tab.uri()) {
                tab.changed_while_hidden = true;
                return;
            }
        }
        let timing = {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else { return };
            tab.listing_state.schedule_reload()
        };
        if timing == ReloadTiming::AfterRunningListing {
            return;
        }
        if self.imp().session.borrow().is_active(id) {
            self.save_selection();
        }
        self.load_tab(id, LoadMode::Reload);
    }

    /// Lists Gallery for tab `id`: the photos of its folders, read on a
    /// thread of their own (HOME-019, HOME-039).
    fn list_gallery_tab(&self, mode: LoadMode, run: Rc<LoadRun>, batch_run: Rc<LoadRun>) -> loader::Listing {
        let hidden = if self.folder_pane().model().shows_hidden() {
            HiddenItems::Include
        } else {
            HiddenItems::Skip
        };
        // A first listing shows nothing until it read for a moment, then
        // the photos read so far, and keeps those on screen as they are
        // while it reads on (HOME-039); a listing again keeps the rows
        // until it ends anyway.
        let opening = (mode == LoadMode::Navigate).then(|| self.open_gallery_progressively(&run));
        let batch_opening = opening.clone();
        crate::folder_view::gallery::list_gallery(
            self.gallery_folders(),
            hidden,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |entries| match &batch_opening {
                    Some(opening) if opening.shown.get() => {
                        window.receive_gallery_batch(&batch_run, entries, opening);
                    }
                    Some(opening) => {
                        window.receive_batch(&batch_run, entries);
                        window.show_gallery_read_if_full(&batch_run, opening);
                    }
                    None => window.receive_batch(&batch_run, entries),
                }
            ),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |result| {
                    let id = run.tab;
                    if let Some(opening) = &opening {
                        opening.stop_timers();
                        // The photos that waited, among those on screen,
                        // in one change.
                        let waiting = opening.waiting.take();
                        if result.is_ok() && !waiting.is_empty() {
                            window.receive_batch(&run, waiting);
                        }
                    }
                    window.finish_load(&run, result);
                    if opening.is_some() {
                        window.hold_gallery_layout(id, false);
                        window.keep_gallery_rows_steady(id, false);
                    }
                }
            ),
        )
    }

    /// Holds the layout of Gallery's first listing in `run` until it read
    /// for [`SHOW_READ_AFTER`], then shows the photos read so far.
    fn open_gallery_progressively(&self, run: &Rc<LoadRun>) -> Rc<GalleryOpening> {
        let opening = Rc::new(GalleryOpening::default());
        self.hold_gallery_layout(run.tab, true);
        let early = glib::timeout_add_local_once(
            SHOW_FULL_SCREEN_AFTER,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                run,
                #[strong]
                opening,
                move || {
                    opening.early.replace(None);
                    opening.may_show_early.set(true);
                    window.show_gallery_read_if_full(&run, &opening);
                }
            ),
        );
        let timer = glib::timeout_add_local_once(
            SHOW_READ_AFTER,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                run,
                #[strong]
                opening,
                move || {
                    // Fired: nothing is left to remove.
                    opening.timer.replace(None);
                    window.show_gallery_read(&run, &opening);
                }
            ),
        );
        opening.early.replace(Some(early));
        opening.timer.replace(Some(timer));
        opening
    }

    /// Shows the photos Gallery's first listing read so far, and keeps
    /// those on screen still from then on (HOME-039).
    fn show_gallery_read(&self, run: &LoadRun, opening: &GalleryOpening) {
        if opening.shown.get() || !self.imp().session.borrow().accepts(run.tab, run.generation) {
            return;
        }
        opening.stop_timers();
        opening.shown.set(true);
        self.keep_gallery_rows_steady(run.tab, true);
        self.hold_gallery_layout(run.tab, false);
    }

    /// Shows the photos read so far once they fill the screen, from
    /// [`SHOW_FULL_SCREEN_AFTER`] on, without waiting for
    /// [`SHOW_READ_AFTER`] (HOME-040): a large library's newest folder is
    /// read first, so its photos are those at the top.
    fn show_gallery_read_if_full(&self, run: &LoadRun, opening: &GalleryOpening) {
        let full = self
            .gallery_canvas_of(run.tab)
            .is_some_and(|canvas| canvas.would_fill_screen());
        if opening.may_show_early.get() && full {
            self.show_gallery_read(run, opening);
        }
    }

    /// Adds `entries`, photos Gallery's first listing read after showing
    /// some, without moving those on screen (HOME-039): older ones go
    /// below them and, once the view left the top, newer ones above
    /// them, each in a change of its own; those that belong among them,
    /// or above them while the view shows the top, wait for the end.
    fn receive_gallery_batch(&self, run: &LoadRun, entries: Vec<Entry>, opening: &GalleryOpening) {
        if !self.imp().session.borrow().accepts(run.tab, run.generation) {
            return;
        }
        let canvas = self.gallery_canvas_of(run.tab);
        let Some((Some(newest), Some(oldest))) = canvas.as_ref().and_then(GalleryCanvas::kept_dates) else {
            self.receive_batch(run, entries);
            return;
        };
        let at_top = canvas.as_ref().is_none_or(GalleryCanvas::at_top);
        let (mut below, mut above) = (Vec::new(), Vec::new());
        let mut waiting = opening.waiting.borrow_mut();
        for entry in entries {
            match crate::folder_view::sort_roles::photo_date(&entry) {
                Some(date) if date < oldest => below.push(entry),
                Some(date) if date > newest && !at_top => above.push(entry),
                _ => waiting.push(entry),
            }
        }
        drop(waiting);
        for part in [below, above] {
            if !part.is_empty() {
                self.receive_batch(run, part);
            }
        }
    }

    fn start_listing(
        &self,
        id: TabId,
        start: &LoadStart,
        mode: LoadMode,
        mount_retry: MountRetry,
        preload: Option<ox_core::entry::FolderPreload>,
    ) -> loader::Listing {
        let run = Rc::new(LoadRun {
            tab: id,
            uri: start.uri.clone(),
            generation: start.generation,
            was_shown: start.was_shown,
            mode,
            mount_retry,
            held_rows: RefCell::default(),
            _work: self.watch_work(id, watch::Task::Listing),
        });
        let batch_run = Rc::clone(&run);
        if Page::from_uri(&start.uri) == Some(Page::Network) {
            return loader::list_network(
                self.context().network().discoverer(),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |entries| window.receive_batch(&batch_run, entries)
                ),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |computers| window.context().remember_computers(computers)
                ),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |problem: Option<crate::network::DiscoveryProblem>| {
                        window.finish_network_listing(&run, problem.map(|problem| problem.reason()));
                    }
                ),
            );
        }
        // A computer Network found lists its shares and its other services.
        if let Some(computer) = self.context().network().computer_at(&start.uri) {
            return loader::list_computer(
                computer,
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |entries| window.receive_batch(&batch_run, entries)
                ),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |result| window.finish_load(&run, result)
                ),
            );
        }
        if start.uri == GALLERY_URI {
            return self.list_gallery_tab(mode, run, batch_run);
        }
        if let Some(inside) = ArchiveLocation::from_uri(&start.uri) {
            return loader::list_archive_folder(
                self.imp().kept_archive.borrow().clone(),
                &inside,
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |entries| window.receive_batch(&batch_run, entries)
                ),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |result: Result<String, EntryError>| {
                        let notice = result.as_ref().ok().cloned().unwrap_or_default();
                        window.finish_load(&run, result.map(|_| ()));
                        window.show_listing_notice(&run, &notice);
                    }
                ),
            );
        }
        loader::list_folder_with_preload(
            &start.uri,
            preload,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |entries| window.receive_batch(&batch_run, entries)
            ),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |result| window.finish_load(&run, result)
            ),
        )
    }

    fn receive_batch(&self, run: &LoadRun, entries: Vec<Entry>) {
        if !self.imp().session.borrow().accepts(run.tab, run.generation) {
            return;
        }
        if run.mode == LoadMode::Reload {
            run.held_rows.borrow_mut().extend(entries);
            return;
        }
        let items: Vec<FileItem> = entries.into_iter().map(FileItem::new).collect();
        if let Some(store) = self.tab_store(run.tab) {
            if items.iter().any(|item| item.entry().is_hidden) {
                self.expect_hidden_items(&store);
            }
            store.splice(store.n_items(), 0, &items);
            if self.scrolls_once_listed(run.tab) {
                for pane in self.folder_panes() {
                    if pane.model().shows_store(&store) {
                        pane.show_all_rows();
                    }
                }
            }
        }
        self.redraw_pane(run.tab);
    }

    /// Whether tab `id` goes to an item or a scroll position once it is
    /// listed, for which the rows on the way are laid out before.
    fn scrolls_once_listed(&self, id: TabId) -> bool {
        self.imp().session.borrow().tab(id).is_some_and(|tab| {
            tab.reveals_selection
                || tab.renames_selection
                || tab.scroll_after_listing.is_some_and(|scroll| scroll > 0.0)
        })
    }

    fn finish_load(&self, run: &LoadRun, result: Result<(), EntryError>) {
        let id = run.tab;
        if !self.imp().session.borrow().accepts(id, run.generation) {
            return;
        }
        let is_listed = result.is_ok();
        let waits_to_mount = self
            .imp()
            .session
            .borrow()
            .tab(id)
            .is_some_and(|tab| tab.waits_to_mount);
        let may_mount = run.mount_retry == MountRetry::Allowed && !waits_to_mount;
        if run.mode == LoadMode::Reload {
            self.keep_selection_of_open_menu(id);
        }
        match result {
            // In one change: the details pane would else show nothing for a
            // moment, and stop what it plays, when a selected item changed.
            Ok(()) if run.mode == LoadMode::Reload => self.change_model(|| {
                self.merge_rows(id, run.held_rows.take());
                self.select_again(id);
            }),
            Ok(()) | Err(EntryError::Cancelled) => {}
            Err(EntryError::NotDirectory(_)) => {
                self.open_folder_of_file(id, run.mode);
                return;
            }
            Err(error @ EntryError::NotFound(_)) if run.mode == LoadMode::Reload && run.was_shown => {
                self.leave_removed_folder(run, error);
                return;
            }
            Err(error) if error.needs_mount() && may_mount => {
                self.mount_and_list_again(run);
                return;
            }
            Err(error @ EntryError::PermissionDenied(_)) if self.may_leave_denied_folder(run) => {
                self.leave_denied_folder(run, &error);
                return;
            }
            Err(error) => self.fail_load(id, run.mode, error),
        }
        if is_listed {
            // NET-016: a listed share joins Network for the session only.
            self.context().remember_network(&run.uri);
            // OPEN-025: a folder on disk or on a share that was visited and
            // listed joins the desktop's recent list; the landing pages and
            // the Recycle Bin are not places to reopen.
            let is_folder = run.uri.starts_with("file://") || run.uri.starts_with("smb://");
            let remembers = self.context().recent_policy().remember;
            if run.mode == LoadMode::Navigate && is_folder && remembers {
                add_to_desktop_history(&run.uri, FOLDER_CONTENT_TYPE);
            }
            // SRCH-041: a folder the user went to and that listed counts
            // towards indexing frequently opened folders; a refresh, or a
            // listing that failed or was superseded, does not. The cache
            // ignores it while that switch is off.
            if run.mode == LoadMode::Navigate && self.imp().session.borrow().is_active(id) {
                self.context().search_cache().folder_opened(&run.uri);
            }
            if run.mode == LoadMode::Navigate {
                self.name_cloud_folders(&run.uri);
            }
        }
        let end = self.imp().session.borrow_mut().end_listing(id);
        if end == ListingEnd::TabClosed {
            return;
        }
        self.apply_measured_folder_sizes(id);
        if is_listed {
            self.read_git_status(id);
        }
        if self.imp().session.borrow().is_active(id) {
            crate::startup_trace::window_listed(self);
            self.restore_selection(id);
            // The drive may have become read-only, or writable, since its
            // folder was last asked about, at the same address.
            let may_have_changed = if run.mode == LoadMode::Reload || run.mount_retry == MountRetry::Used {
                DriveMayHaveChanged::Yes
            } else {
                DriveMayHaveChanged::No
            };
            self.recheck_read_only_drive(may_have_changed);
            self.update_content();
            self.update_details_pane();
            self.focus_new_file_list();
            if run.mode == LoadMode::Navigate {
                self.focus_first_item_if_asked(id, run.generation);
            }
            self.restore_scroll_after_listing(id);
            self.folder_pane().move_keyboard_onto_an_item_once_drawn();
            self.restore_expanded_after_listing(id);
            self.reveal_located_item(id);
            if is_listed {
                // Searches keep a separate result store. A cache refresh
                // may have merged the old listing while this reload was
                // running; show the completed listing's matches now.
                self.refresh_search_after_listing();
            }
        } else {
            self.finish_beside_listing(id);
            // Its progress ring gives way to its icon (SRCH-048).
            self.render_tabs();
        }
        if end == ListingEnd::ListAgain {
            self.folder_changed(id);
        }
    }

    /// Looks up the names of the Google Drive folders on the way to `uri`
    /// that no listing gave, as when a tab is restored or an address is
    /// typed, and shows them in the titles and breadcrumbs (DEV-013).
    fn name_cloud_folders(&self, uri: &str) {
        let unnamed = unnamed_cloud_folders(uri);
        if unnamed.is_empty() {
            return;
        }
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            for folder in unnamed {
                let info = gio::File::for_uri(&folder)
                    .query_info_future(
                        "standard::display-name",
                        gio::FileQueryInfoFlags::NONE,
                        glib::Priority::DEFAULT_IDLE,
                    )
                    .await;
                if let Ok(info) = info {
                    remember_cloud_name(&folder, &info.display_name());
                }
            }
            if let Some(window) = window.upgrade() {
                window.render_location();
            }
        });
    }

    /// Ends a listing of Network: `problem` says why discovery could not
    /// run, which the info bar shows while Network is in front, or is
    /// `None` when it ran. The listing itself succeeded, with what it
    /// found.
    fn finish_network_listing(&self, run: &LoadRun, problem: Option<String>) {
        if !self.imp().session.borrow().accepts(run.tab, run.generation) {
            return;
        }
        self.network().set_discovery_problem(problem);
        self.finish_load(run, Ok(()));
        self.show_network_info_bar();
    }

    /// Shows `notice`, what a ZIP's listing left out, in the message line
    /// while the tab that listed it is in front, as the "Compressed
    /// folder" window shows it under its list (ARC-004, ARC-026).
    fn show_listing_notice(&self, run: &LoadRun, notice: &str) {
        let session = self.imp().session.borrow();
        let is_shown = session.is_active(run.tab) && session.accepts(run.tab, run.generation);
        drop(session);
        if is_shown && !notice.is_empty() {
            self.show_message(notice);
        }
    }

    /// Merges a completed reload into the rows, keeping unchanged items.
    fn merge_rows(&self, id: TabId, entries: Vec<Entry>) {
        let Some(store) = self.tab_store(id) else { return };
        if entries.iter().any(|entry| entry.is_hidden) {
            self.expect_hidden_items(&store);
        }
        // A folder expanded in place stays so when its item changes, and the
        // view where it is: GTK loses its place with the folder's contents.
        let mut panes = self.folder_panes();
        panes.retain(|pane| pane.model().shows_store(&store));
        self.change_model(|| {
            let place =
                |pane: &&FolderPane| (pane.scroll_position(), pane.model().tree().expanded_contents());
            let before: Vec<_> = panes.iter().map(place).collect();
            self.update_shown_rows(&store, entries);
            for (pane, (position, expanded)) in panes.iter().zip(before) {
                let work = Rc::new(self.watch_work(id, watch::Task::Details));
                if pane.model().tree().expand_again(expanded, &work) && pane.is_mapped() {
                    pane.restore_scroll_position(position);
                }
            }
        });
    }

    /// Makes `store` hold `entries` in place, however many change, around
    /// the rows the panes that show it hold.
    pub(super) fn update_shown_rows(&self, store: &gio::ListStore, entries: Vec<Entry>) {
        self.change_model(|| {
            reconcile::update_shown(store, entries, || {
                let panes = self.folder_panes().into_iter();
                let panes = panes.filter(|pane| pane.model().shows_store(store));
                panes.flat_map(FolderPane::held_items).collect()
            });
        });
    }

    /// Readies the folder panes that show `store` for hidden items, before
    /// they are added to it.
    fn expect_hidden_items(&self, store: &gio::ListStore) {
        for pane in self.folder_panes() {
            pane.model().expect_hidden_items(store);
        }
    }

    /// Records why a listing failed and stops watching a folder that cannot
    /// be read. A failed reload shows the error instead of stale rows; a
    /// first listing keeps the rows that arrived, with the error above them.
    fn fail_load(&self, id: TabId, mode: LoadMode, error: EntryError) {
        if mode == LoadMode::Reload {
            self.clear_rows(id);
        }
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            tab.error = Some(error);
            tab.watch = None;
        }
    }

    /// Has tab `id`, listed again to show what an operation left, keep its
    /// selection instead while a menu is open on it.
    fn keep_selection_of_open_menu(&self, id: TabId) {
        let is_active = self.imp().session.borrow().is_active(id);
        if !is_active || !self.has_open_menu() {
            return;
        }
        let selected = self.folder_pane().model().selected_uris();
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            if std::mem::take(&mut tab.yields_to_new_selection) {
                tab.selected = selected;
                tab.reveals_selection = false;
                tab.renames_selection = false;
            }
        }
    }

    /// Selects what was selected in tab `id`, if it is in front, again
    /// after its rows changed, when some of it is not any more.
    fn select_again(&self, id: TabId) {
        let selected = {
            let session = self.imp().session.borrow();
            let tab = session.tab(id).filter(|_| session.is_active(id));
            tab.map(|tab| tab.selected.clone()).unwrap_or_default()
        };
        let model = self.folder_pane().model();
        if u32::try_from(selected.len()).is_ok_and(|count| count > model.summary().count) {
            model.select_uris(&selected);
        }
    }

    /// Selects the tab's saved selection again, and scrolls to its first
    /// item when a Show in folder request asked for that, or starts
    /// renaming it when Tab moved a rename on to it (OPS-012).
    fn restore_selection(&self, id: TabId) {
        let (selected, reveals, renames) = {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else { return };
            // A share left unmounted for another application has no rows:
            // what it asked to select waits for the listing after Try again.
            if tab.waits_to_mount && tab.error.is_some() {
                return;
            }
            tab.yields_to_new_selection = false;
            (
                tab.selected.clone(),
                std::mem::take(&mut tab.reveals_selection),
                std::mem::take(&mut tab.renames_selection),
            )
        };
        self.change_model(|| self.folder_pane().model().select_uris(&selected));
        let model = self.folder_pane().model();
        let positions = model.selected_positions();
        match (reveals || renames, positions.as_slice()) {
            // One item, such as the one after a deletion, also becomes the
            // range anchor.
            (true, [only]) => self.change_model(|| self.folder_pane().select_and_reveal(*only)),
            (true, [first, ..]) => self.folder_pane().reveal(*first),
            _ => {}
        }
        if let Some(&first) = positions.first().filter(|_| reveals || renames) {
            self.finish_revealing(first, renames);
        }
    }

    /// Scrolls the item at `position`, just revealed, whole into view once
    /// the list has laid its rows out, then renames it in place when
    /// `renames`. A row just added at the end of a long list is past the
    /// end the list measured before it, so the first scroll stops a row
    /// short and its name field would take no keys (OPS-001, OPS-002).
    /// Any input meanwhile drops the rename, as the user moved on.
    fn finish_revealing(&self, position: u32, renames: bool) {
        /// Frames to wait for the row to show whole before renaming anyway.
        const MOST_FRAMES: u32 = 10;
        let pane = self.folder_pane();
        let view = pane.view_widget();
        if pane.shows_whole_item(position) || !view.is_mapped() {
            if renames {
                self.continue_renaming();
            }
            return;
        }
        let Some(clock) = self.frame_clock() else {
            if renames {
                self.continue_renaming();
            }
            return;
        };
        let generation = self.imp().input_generation.get();
        let frames = Rc::new(std::cell::Cell::new(0));
        let handler: Rc<std::cell::Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        // After each frame is painted, so the rows are laid out: no motion,
        // only a look at where the row ended up, as `keep_top` does.
        let watch = Rc::clone(&handler);
        let painted = clock.connect_after_paint(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |clock| {
                let stop = || {
                    if let Some(id) = watch.take() {
                        clock.disconnect(id);
                    }
                };
                frames.set(frames.get() + 1);
                let pane = window.folder_pane();
                let selected = pane.model().first_selected();
                let Some(selected) = selected.filter(|_| window.imp().input_generation.get() == generation)
                else {
                    stop();
                    return;
                };
                if !pane.shows_whole_item(selected) && frames.get() < MOST_FRAMES {
                    pane.scroll_into_view(selected);
                    clock.request_phase(gtk::gdk::FrameClockPhase::PAINT);
                    return;
                }
                stop();
                if renames {
                    window.continue_renaming();
                }
            }
        ));
        handler.set(Some(painted));
        clock.request_phase(gtk::gdk::FrameClockPhase::PAINT);
    }

    /// Asks the listing of the active tab's location, the one the
    /// navigation just started, or the next one when none started yet, to
    /// put the keyboard on its first item, unselected: another application
    /// opened the folder, or it was typed into the address bar and opened
    /// with Enter. Windows 11 File Explorer then rings the first item, so
    /// the first Down selects the second (SEL-020). Called once the
    /// navigation went ahead; the request ends with that listing, so a
    /// landing page or a later navigation never inherits it
    /// ([`super::session::FirstItemFocus`]).
    pub(super) fn focus_first_item_when_listed(&self) {
        if let Some(tab) = self.imp().session.borrow_mut().active_mut() {
            tab.focus_first_item_of_listing();
        }
    }

    /// Gives the first item of tab `id`, just listed, the keyboard without
    /// selecting it, with the focus ring shown, when its location was
    /// opened as [`Self::focus_first_item_when_listed`] asks and nothing
    /// is selected there; the next Up or Down moves on from it
    /// ([`Self::step_from_ringed_item`]). A text field that has the
    /// keyboard keeps it.
    fn focus_first_item_if_asked(&self, id: TabId, generation: u64) {
        let asked = self
            .imp()
            .session
            .borrow_mut()
            .tab_mut(id)
            .is_some_and(|tab| tab.takes_first_item_focus(generation));
        let pane = self.folder_pane();
        if !asked || self.focus_is_in_text_field() || !pane.lists_items() || pane.model().n_items() == 0 {
            return;
        }
        if !pane.model().selected_positions().is_empty() {
            return;
        }
        pane.focus_view();
        pane.focus_item(0);
        self.set_focus_visible(true);
        self.imp().ringed_item.set(Some(0));
    }

    /// Puts the view back where a moved tab (TAB-039) or Back and Forward
    /// (NAV-008) left it, now that its items are listed: the scroll
    /// position, and, while the list has keyboard focus, the first
    /// selected item as the current one.
    fn restore_scroll_after_listing(&self, id: TabId) {
        let scroll = {
            let mut session = self.imp().session.borrow_mut();
            session
                .tab_mut(id)
                .and_then(|tab| tab.scroll_after_listing.take())
        };
        let Some(scroll) = scroll else { return };
        let pane = self.folder_pane();
        if let (true, Some(current)) = (pane.view_has_focus(), pane.model().first_selected()) {
            pane.focus_item(current);
        }
        pane.restore_scroll_position(scroll);
    }

    /// The tab's location is a file: show its folder (or home) in place of
    /// the file, and open the file when the user navigated to it. A reload
    /// never opens anything, so a folder replaced by a file cannot start an
    /// application by itself (`load()` in app.js, `not-directory`).
    fn open_folder_of_file(&self, id: TabId, mode: LoadMode) {
        let home = self.imp().locations.borrow().home_uri();
        let file = {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else { return };
            let file = tab.uri().to_owned();
            let folder = parent_location(&file).unwrap_or(home);
            tab.history.replace_current(&folder);
            tab.listing_state.stop();
            tab.watch = None;
            file
        };
        if self.imp().session.borrow().is_active(id) {
            self.render_navigation();
        }
        // A file inside a ZIP is selected in its folder, not opened
        // (ARC-026).
        if let Some(inside) = ArchiveLocation::from_uri(&file) {
            // A path typed through the ZIP names the file like a folder
            // (`Docs/a.txt/`); the row is the file's own location.
            let item = inside.member(inside.member.trim_end_matches('/')).uri();
            if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
                tab.selected = vec![item];
                tab.reveals_selection = true;
            }
            self.load_tab(id, LoadMode::Navigate);
            return;
        }
        self.load_tab(id, LoadMode::Navigate);
        if mode == LoadMode::Navigate {
            self.open_file_location(id, &file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: TAB-056
    #[test]
    fn only_a_background_network_tab_waits_to_be_shown() {
        assert!(waits_until_shown(false, "smb://nas/media"));
        assert!(!waits_until_shown(true, "smb://nas/media"));
        assert!(!waits_until_shown(false, "file:///home/demo"));
    }
}
