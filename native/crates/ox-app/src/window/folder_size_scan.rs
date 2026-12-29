// SPDX-License-Identifier: AGPL-3.0-only
//! Measuring folders on request (PROP-026, PROP-027, PROP-029).
//!
//! Ports `scanFolderSizes`, `receiveFolderSize` and `stopSizeScan` of
//! `v2.0.0:desktop/ui/app.js`. Calculate folder size measures the selected
//! folders, Calculate folder sizes every folder shown, and Properties the
//! folder it describes. A window runs one scan at a time and measures the
//! folders of a run one after another; the bar at the bottom follows the
//! scan, and Cancel scan stops the running folder and the ones after it.
//! Results last for the window's session and show in the Size column.
//! Opening a folder never measures it.
//!
//! Results are recorded at once and shown a few times a second
//! ([`SHOW_EVERY`]): small folders are measured far faster than the rows of
//! every tab can be gone through, sorted and drawn for each.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::EntryError;
use ox_core::location::{is_smb_server, split_location, LocationKind};
use ox_core::sizes::{scan_folder_size_in_background, FolderSize, ScanStatus, SizeError};
use ox_core::transfer::Cancellation;

use crate::folder_view::item::FileItem;
use crate::folder_view::sorting::SortColumn;
use crate::properties::{
    progress_text, size_key, FolderSizeState, FolderSizes, RunEnd, RunPosition, SizeScanStrip,
};

use super::actions::plain_action;
use super::session::TabId;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Shown when a request names no folder that can be measured.
const NO_FOLDER: &str = crate::i18n::message_id("Select a folder or share to calculate its size.");
/// Shown when a scan is asked for while one runs.
const SCAN_RUNNING: &str = crate::i18n::message_id("Cancel or finish the current folder-size scan first.");

/// The least time between two showings of what was measured.
const SHOW_EVERY: Duration = Duration::from_millis(250);
/// How many times as long as a showing took the next one waits, at least,
/// so showing sizes takes a tenth of the window's time at most: with many
/// large tabs on a slow computer one takes longer than usual.
const SHOW_REST: u32 = 9;

/// The run in progress.
#[derive(Debug)]
struct SizeRun {
    /// Identifies the run, so progress of an earlier one is dropped.
    number: u64,
    /// Stops the folder being measured.
    cancel: Cancellation,
    /// Set once the user pressed Cancel scan.
    is_cancelled: bool,
    /// Which folder of how many is being measured.
    position: RunPosition,
    /// The folder being measured, as it was asked for; `None` between two
    /// folders. Progress crosses threads, so a report can arrive after its
    /// folder's result, and must not overwrite it.
    measuring: Option<String>,
}

/// Which folder of which run a progress report belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FolderScanId {
    /// The run's number.
    run: u64,
    /// The folder's position in the run.
    index: usize,
}

/// How far a run is, for the bar.
#[derive(Debug)]
struct RunProgress {
    /// Which folder of how many this is about.
    position: RunPosition,
    /// The folder, as it was asked for.
    uri: String,
    /// Its totals so far.
    size: FolderSize,
}

impl SizeRun {
    /// The folder `scan` names, while this run still measures it.
    fn measuring(&self, scan: FolderScanId) -> Option<&str> {
        let is_current = self.number == scan.run && self.position.index == scan.index;
        self.measuring.as_deref().filter(|_| is_current)
    }
}

/// The window's measured folder sizes and its running scan.
#[derive(Debug, Default)]
pub(super) struct SizeScans {
    /// The bar at the bottom; set by `install_size_scans`.
    strip: OnceCell<SizeScanStrip>,
    /// What every scan of this window found.
    measured: RefCell<FolderSizes>,
    /// The run in progress, if any.
    run: RefCell<Option<SizeRun>>,
    /// The number of the latest run.
    runs: Cell<u64>,
    /// The folders, by [`size_key`], whose rows do not show yet what
    /// `measured` holds.
    unshown: RefCell<HashSet<String>>,
    /// The totals so far of the folder being measured, which the bar does
    /// not say yet.
    unshown_progress: RefCell<Option<RunProgress>>,
    /// When the next showing may be; `None` before the first.
    next_showing: Cell<Option<Instant>>,
    /// A showing is scheduled.
    showing_scheduled: Cell<bool>,
}

impl BrowserWindow {
    fn size_scans(&self) -> &SizeScans {
        &self.imp().size_scans
    }

    /// The bar at the bottom of the window.
    pub(super) fn size_strip(&self) -> &SizeScanStrip {
        self.size_scans()
            .strip
            .get()
            .expect("BrowserWindow::new installs the size-scan bar")
    }

    /// Puts the size-scan bar above the status bar and adds the
    /// folder-size actions.
    pub(super) fn install_size_scans(&self) {
        let strip = SizeScanStrip::default();
        if let Some(column) = self.status_bar().parent().and_downcast::<gtk::Box>() {
            column.insert_child_after(&strip, self.status_bar().prev_sibling().as_ref());
        }
        self.size_scans().strip.set(strip).expect("installed once");
        self.add_action_entries([
            plain_action(WindowAction::CalculateFolderSize, |window| {
                let selected = window.folder_pane().model().selected_items();
                window.calculate_folder_sizes(&selected);
            }),
            plain_action(WindowAction::CalculateFolderSizes, |window| {
                let shown = window.shown_items();
                window.calculate_folder_sizes(&shown);
            }),
            plain_action(WindowAction::CancelSizeScan, BrowserWindow::stop_size_scan),
            gtk::gio::ActionEntry::builder(WindowAction::CalculateFolderSizeOf.name())
                .parameter_type(Some(glib::VariantTy::STRING))
                .activate(|window: &BrowserWindow, _, target| {
                    if let Some(uri) = target.and_then(glib::Variant::str) {
                        // A pinned share may be unmounted: the run mounts it
                        // once (NET-004, see `scan_mounting_once`).
                        window.start_size_run(vec![uri.to_owned()]);
                    }
                })
                .build(),
        ]);
    }

    /// Why a Calculate folder size command is disabled, when it is one.
    pub(super) fn size_refusal(&self, action: WindowAction) -> Option<&'static str> {
        let is_running = self.size_scans().run.borrow().is_some();
        match action {
            WindowAction::CalculateFolderSize | WindowAction::CalculateFolderSizes if is_running => Some(
                ox_core::i18n::gettext_static("A folder size calculation is already running."),
            ),
            WindowAction::CalculateFolderSize => {
                Some(ox_core::i18n::gettext_static("Select a folder first."))
            }
            _ => None,
        }
    }

    /// The items the folder view shows, in display order.
    fn shown_items(&self) -> Vec<FileItem> {
        let model = self.folder_pane().model();
        (0..model.n_items())
            .filter_map(|position| model.item(position))
            .collect()
    }

    /// Enables Calculate folder size for a selection with a folder, and
    /// both commands only while no scan runs.
    pub(super) fn update_size_actions(&self) {
        let is_idle = self.size_scans().run.borrow().is_none();
        let selected = self.folder_pane().model().selected_items();
        let has_folder = selected.iter().any(|item| item.entry().is_dir);
        self.set_action_enabled(WindowAction::CalculateFolderSize, is_idle && has_folder);
        self.set_action_enabled(WindowAction::CalculateFolderSizes, is_idle);
    }

    /// Measures the folders among `items`.
    fn calculate_folder_sizes(&self, items: &[FileItem]) {
        let folders = items
            .iter()
            .filter(|item| item.entry().is_dir)
            .map(|item| item.entry().navigation_uri().to_owned())
            .collect();
        self.start_size_run(folders);
    }

    /// Measures `uris` one after another: folders and shares only, each
    /// once, never a whole server (`scanFolderSizes`).
    fn start_size_run(&self, uris: Vec<String>) {
        if self.size_scans().run.borrow().is_some() {
            self.show_message(ox_core::i18n::gettext_static(SCAN_RUNNING));
            return;
        }
        let folders = measurable_folders(uris);
        if folders.is_empty() {
            self.show_message(ox_core::i18n::gettext_static(NO_FOLDER));
            return;
        }
        let number = self.size_scans().runs.get().wrapping_add(1);
        self.size_scans().runs.set(number);
        self.size_scans().run.replace(Some(SizeRun {
            number,
            cancel: Cancellation::new(),
            is_cancelled: false,
            position: RunPosition {
                index: 0,
                total: folders.len(),
            },
            measuring: None,
        }));
        self.size_strip().start();
        self.update_size_actions();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move { window.measure_folders(number, folders).await }
        ));
    }

    /// Measures each folder of run `number` in turn, then shows how the
    /// run ended.
    async fn measure_folders(&self, number: u64, folders: Vec<String>) {
        let mut complete = 0;
        let mut partial = 0;
        for (index, uri) in folders.iter().enumerate() {
            let Some(cancel) = self.begin_folder(index, uri) else {
                break;
            };
            let scan = FolderScanId { run: number, index };
            let result = self.scan_mounting_once(scan, uri, cancel).await;
            match self.finish_folder(uri, result) {
                Some(true) => complete += 1,
                Some(false) => partial += 1,
                None => {}
            }
        }
        self.show_measured_sizes();
        let is_cancelled = self.size_scans().run.take().is_some_and(|run| run.is_cancelled);
        let end = if is_cancelled {
            RunEnd::Cancelled
        } else {
            RunEnd::Finished { complete, partial }
        };
        self.size_strip().show_end(end);
        self.update_size_actions();
    }

    /// Measures the folder at `uri`. A share that is not mounted is
    /// mounted once and measured again, as `mount_retry` of the Python
    /// app's size worker; a failed mount is reported instead.
    async fn scan_mounting_once(
        &self,
        scan: FolderScanId,
        uri: &str,
        cancel: Cancellation,
    ) -> Result<FolderSize, SizeError> {
        let progress = self.size_progress_sender(scan);
        let first = scan_folder_size_in_background(uri.to_owned(), cancel.clone(), progress).await;
        let needs_mount = matches!(&first, Err(SizeError::Read(error)) if error.needs_mount());
        if !needs_mount || cancel.is_cancelled() {
            return first;
        }
        if let Err(error) = self.network().mount(uri).await {
            return Err(SizeError::Read(EntryError::Failed(error.to_string())));
        }
        let progress = self.size_progress_sender(scan);
        scan_folder_size_in_background(uri.to_owned(), cancel, progress).await
    }

    /// Marks the folder at `uri` as being measured and returns its
    /// cancellation, or `None` once the run was cancelled.
    fn begin_folder(&self, index: usize, uri: &str) -> Option<Cancellation> {
        let cancel = {
            let mut run = self.size_scans().run.borrow_mut();
            let run = run.as_mut()?;
            if run.is_cancelled {
                return None;
            }
            run.position.index = index;
            run.measuring = Some(uri.to_owned());
            run.cancel.clone()
        };
        let scanning = FolderSizeState::Measured(zero_size(uri));
        self.receive_folder_size(uri, scanning);
        Some(cancel)
    }

    /// Records how measuring `uri` ended. `Some(true)` for a complete
    /// total, `Some(false)` for a partial or failed one, `None` when the
    /// user cancelled before the folder was read.
    fn finish_folder(&self, uri: &str, result: Result<FolderSize, SizeError>) -> Option<bool> {
        let mut is_first = false;
        if let Some(run) = self.size_scans().run.borrow_mut().as_mut() {
            run.measuring = None;
            is_first = run.position.index == 0;
        }
        let state = match result {
            Ok(size) => FolderSizeState::Measured(size),
            Err(SizeError::Read(EntryError::Cancelled)) => {
                self.forget_folder_size(uri);
                return None;
            }
            Err(error) => FolderSizeState::Unavailable(error.to_string()),
        };
        let is_complete = state.is_complete();
        self.receive_folder_size(uri, state);
        if is_first {
            // The first size shows at once, not with the next ones.
            self.show_measured_sizes();
        }
        Some(is_complete)
    }

    /// Where the worker thread sends the totals while the folder `scan`
    /// names is measured: to this window, on the main thread.
    fn size_progress_sender(&self, scan: FolderScanId) -> impl FnMut(&FolderSize) + Send + 'static {
        let window = glib::SendWeakRef::from(self.downgrade());
        move |size: &FolderSize| {
            let size = size.clone();
            let window = window.clone();
            glib::MainContext::default().invoke(move || {
                if let Some(window) = window.upgrade() {
                    window.receive_progress(scan, &size);
                }
            });
        }
    }

    /// Shows the totals of the folder `scan` names so far, unless its
    /// result, or another folder or run, came first.
    fn receive_progress(&self, scan: FolderScanId, size: &FolderSize) {
        let (uri, position) = {
            let run = self.size_scans().run.borrow();
            let Some(run) = run.as_ref() else {
                return;
            };
            let Some(uri) = run.measuring(scan) else {
                return;
            };
            (uri.to_owned(), run.position)
        };
        let progress = RunProgress {
            position,
            uri: uri.clone(),
            size: size.clone(),
        };
        self.size_scans().unshown_progress.replace(Some(progress));
        if position.index == 0 {
            // The bar says at once what is being measured.
            self.show_size_progress();
        }
        if size.status == ScanStatus::Scanning {
            self.receive_folder_size(&uri, FolderSizeState::Measured(size.clone()));
        }
    }

    /// Has the bar say the latest totals of the folder being measured, if
    /// it does not yet.
    fn show_size_progress(&self) {
        let Some(progress) = self.size_scans().unshown_progress.take() else {
            return;
        };
        let is_cancelled = match self.size_scans().run.borrow().as_ref() {
            Some(run) => run.is_cancelled,
            None => return,
        };
        let name = self.imp().locations.borrow().base_name(&progress.uri);
        let text = progress_text(progress.position, &name, &progress.size, is_cancelled);
        self.size_strip().show_progress(&text);
    }

    /// Cancel scan: stops the run; Dismiss: hides the finished bar.
    fn stop_size_scan(&self) {
        let mut run = self.size_scans().run.borrow_mut();
        let Some(run) = run.as_mut() else {
            self.size_strip().set_visible(false);
            return;
        };
        run.is_cancelled = true;
        run.cancel.cancel();
        self.size_strip().show_cancelling();
    }

    /// Ends the window's folder-size run as its window closes: the folder
    /// being measured stops at its next entry and the folders still
    /// waiting are not measured, so a closed window leaves nothing walking
    /// the disk or a share (PROP-029).
    pub(super) fn end_size_scans(&self) {
        if let Some(run) = self.size_scans().run.borrow_mut().as_mut() {
            run.is_cancelled = true;
            run.cancel.cancel();
        }
    }

    /// The cancellation of the run in progress, for tests.
    #[cfg(test)]
    pub(super) fn size_run_cancellation(&self) -> Option<Cancellation> {
        let run = self.size_scans().run.borrow();
        run.as_ref().map(|run| run.cancel.clone())
    }

    /// What this window measured for the folder at `uri`, for tests.
    #[cfg(test)]
    pub(super) fn measured_folder_size(&self, uri: &str) -> Option<FolderSizeState> {
        self.size_scans().measured.borrow().get(uri).cloned()
    }

    /// Records `state` for the folder at `uri` and has it shown wherever the
    /// folder is.
    fn receive_folder_size(&self, uri: &str, state: FolderSizeState) {
        self.size_scans().measured.borrow_mut().set(uri, state);
        self.show_size_soon(uri);
    }

    /// Forgets the folder at `uri` again, as if it had never been
    /// measured: its scan was cancelled before it read anything.
    fn forget_folder_size(&self, uri: &str) {
        self.size_scans().measured.borrow_mut().remove(uri);
        self.show_size_soon(uri);
    }

    /// Shows what is known about the folder at `uri` now, or, when sizes
    /// were shown just before, with all that is measured until the next
    /// showing.
    fn show_size_soon(&self, uri: &str) {
        let scans = self.size_scans();
        scans.unshown.borrow_mut().insert(size_key(uri).to_owned());
        if scans.showing_scheduled.get() {
            return;
        }
        let wait = scans.next_showing.get().map_or(Duration::ZERO, |next| {
            next.saturating_duration_since(Instant::now())
        });
        if wait.is_zero() {
            self.show_measured_sizes();
            return;
        }
        scans.showing_scheduled.set(true);
        glib::timeout_add_local_once(
            wait,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move || {
                    window.size_scans().showing_scheduled.set(false);
                    window.show_measured_sizes();
                }
            ),
        );
    }

    /// Shows how far the run is in the bar, and every size measured since
    /// the last showing wherever its folder is: the rows of every tab, and
    /// their order where sizes decide it. Nothing else in the window says a
    /// measured size.
    fn show_measured_sizes(&self) {
        self.show_size_progress();
        let scans = self.size_scans();
        let unshown = scans.unshown.take();
        if unshown.is_empty() {
            return;
        }
        let started = Instant::now();
        let stores: Vec<gtk::gio::ListStore> = {
            let session = self.imp().session.borrow();
            session.panes().map(|tab| tab.store.clone()).collect()
        };
        let mut changed = HashSet::new();
        for store in stores {
            let marked = self.mark_rows(&store, |item| {
                unshown.contains(size_key(item.entry().navigation_uri()))
            });
            self.sort_marked_rows(&store, &marked);
            changed.extend(marked.into_iter().map(|(_, item)| item));
        }
        // GTK keeps a row's cells bound when its item is reported changed
        // but is the same object: the Size cells on screen are bound again,
        // so a folder measured while its row shows says its size at once.
        if !changed.is_empty() {
            for pane in self.folder_panes() {
                pane.details().redraw_cells_of(SortColumn::Size, &changed);
            }
        }
        let now = Instant::now();
        let rest = SHOW_EVERY.max((now - started) * SHOW_REST);
        scans.next_showing.set(Some(now + rest));
    }

    /// Gives the folders of `store` that `wanted` holds of what is known
    /// about their size. Those it changed, with their positions.
    fn mark_rows(
        &self,
        store: &gtk::gio::ListStore,
        wanted: impl Fn(&FileItem) -> bool,
    ) -> Vec<(u32, FileItem)> {
        let measured = self.size_scans().measured.borrow();
        (0..store.n_items())
            .filter_map(|position| Some((position, store.item(position).and_downcast::<FileItem>()?)))
            .filter(|(_, item)| wanted(item))
            .filter(|(_, item)| item.set_folder_size(measured.get(item.entry().navigation_uri()).cloned()))
            .collect()
    }

    /// Has the views of `store` put the `marked` rows, just given other
    /// sizes, where they belong now. Told in one change, and only where
    /// sizes decide the order: a change of the items also ends a selection
    /// being dragged and a rename about to start.
    fn sort_marked_rows(&self, store: &gtk::gio::ListStore, marked: &[(u32, FileItem)]) {
        let ([(first, _), ..], [.., (last, _)]) = (marked, marked) else {
            return;
        };
        let decides_order =
            |pane: &&super::FolderPane| pane.model().shows_store(store) && pane.model().orders_by_size();
        if self.folder_panes().iter().any(decides_order) {
            let count = last + 1 - first;
            store.items_changed(*first, count, count);
        }
    }

    /// Gives the rows of tab `id` the sizes measured this session, after
    /// the tab was listed again.
    pub(super) fn apply_measured_folder_sizes(&self, id: TabId) {
        let Some(store) = self.tab_store(id) else {
            return;
        };
        if self.size_scans().measured.borrow().is_empty() {
            return;
        }
        let marked = self.mark_rows(&store, |item| item.entry().is_dir && item.folder_size().is_none());
        self.sort_marked_rows(&store, &marked);
    }
}

/// The folders of `uris` a scan can measure, each once: local folders and
/// SMB shares, never a whole server (`scanFolderSizes`).
fn measurable_folders(uris: Vec<String>) -> Vec<String> {
    let mut folders: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for uri in uris {
        let kind = split_location(&uri).map(|parts| parts.kind());
        let is_measurable =
            matches!(kind, Ok(LocationKind::Local | LocationKind::Smb)) && !is_smb_server(&uri);
        if is_measurable && known.insert(size_key(&uri).to_owned()) {
            folders.push(uri);
        }
    }
    folders
}

/// The totals of a scan of `uri` that has not counted anything yet.
fn zero_size(uri: &str) -> FolderSize {
    FolderSize {
        uri: uri.to_owned(),
        bytes: 0,
        allocated: Some(0),
        files: 0,
        folders: 0,
        entries: 0,
        skipped: 0,
        errors: 0,
        status: ScanStatus::Scanning,
        elapsed: Duration::ZERO,
        finished_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: PROP-026
    #[test]
    fn only_folders_and_shares_are_measured_each_once() {
        let uris = vec![
            "file:///home/demo/Projects".to_owned(),
            "file:///home/demo/Projects/".to_owned(),
            "smb://nas/".to_owned(),
            "smb://nas/media".to_owned(),
            "mtp://phone/DCIM".to_owned(),
        ];

        let folders = measurable_folders(uris);

        assert_eq!(folders, ["file:///home/demo/Projects", "smb://nas/media"]);
    }
}
