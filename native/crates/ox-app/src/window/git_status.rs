// SPDX-License-Identifier: AGPL-3.0-only
//! Git status in folders of a Git repository (Settings › Files & folders
//! › "Show Git status and branch in repositories", on by default; Pure
//! Windows mode turns it off, as Windows 11 File Explorer shows neither).
//!
//! Once a folder on this computer is listed, its repository's status is
//! read off the GTK thread with [`ox_core::git::folder_status`]: each
//! item that is not clean then says what Git says of it in the Details
//! view's "Git status" column, which shows only in such a folder, and the
//! status bar shows the branch, how far it is from its upstream, and on
//! a click copies its name. Nothing is read, and `git` never runs, while
//! the setting is off or for a location that is not a folder on this
//! computer: a share, an archive, the Recycle Bin or a landing page. A
//! folder on a network mount or `GVfs`'s FUSE folders is refused by
//! [`ox_core::git::repository_of`].
//!
//! The status is read again whenever the folder is listed again, as when
//! its items change or F5 is pressed; a commit, which changes only the
//! repository's own `.git` folder, shows after F5.

use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::git::{FolderStatus, GitCancel};
use ox_core::location::{is_archive_location, location_kind, LocationKind};

use super::folder_pane::FolderPane;
use super::session::TabId;
use super::BrowserWindow;
use crate::folder_view::item::FileItem;
use crate::folder_view::sorting::SortColumn;
use crate::folder_view::watch::Task;

/// What a tab knows of its folder's Git status.
#[derive(Debug, Default)]
pub(super) struct TabGit {
    /// The status, with the location it was read for.
    known: Option<(String, Rc<FolderStatus>)>,
    /// Items of the tab may carry a status from before.
    marked: bool,
    /// The location the latest read was started for.
    tried: Option<String>,
    /// Stops the read that runs.
    running: Option<GitCancel>,
    /// Numbers the reads, so the answer of an earlier one is dropped.
    run: u64,
}

impl TabGit {
    /// Forgets the status and stops a running read, whose answer is then
    /// dropped as an earlier read's.
    fn forget(&mut self) {
        if let Some(running) = self.running.take() {
            running.cancel();
        }
        self.known = None;
        self.tried = None;
        self.run = self.run.wrapping_add(1);
    }

    /// The status known for the folder at `uri`.
    fn status_for(&self, uri: &str) -> Option<&Rc<FolderStatus>> {
        self.known
            .as_ref()
            .filter(|(known, _)| known == uri)
            .map(|(_, status)| status)
    }
}

impl Drop for TabGit {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.cancel();
        }
    }
}

/// The folder whose Git status may be read for the location `uri` while
/// the setting is `enabled`: a folder on this computer, never a share, an
/// archive, the Recycle Bin or a page.
pub(crate) fn git_folder(uri: &str, enabled: bool) -> Option<PathBuf> {
    if !enabled || location_kind(uri) != LocationKind::Local || is_archive_location(uri) {
        return None;
    }
    let (path, _) = glib::filename_from_uri(uri).ok()?;
    path.is_absolute().then_some(path)
}

/// The file name of `item`, as Git names it.
fn file_name(item: &FileItem) -> Option<OsString> {
    let file = gio::File::for_uri(&item.entry().uri);
    file.path()?.file_name().map(std::ffi::OsStr::to_owned)
}

impl BrowserWindow {
    /// Whether Settings shows Git status.
    fn shows_git_status(&self) -> bool {
        self.context().settings_data().preferences.show_git_status
    }

    /// Reads the Git status of tab `id`'s folder again, after it was
    /// listed. The status known from before stays on its items meanwhile.
    pub(super) fn read_git_status(&self, id: TabId) {
        self.apply_git_status(id);
        self.start_git_read(id);
    }

    /// Starts reading the Git status of tab `id`'s folder, when it is one
    /// whose status may be read; else forgets what the tab knew.
    fn start_git_read(&self, id: TabId) {
        let enabled = self.shows_git_status();
        let start = {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else { return };
            let uri = tab.uri().to_owned();
            let Some(folder) = git_folder(&uri, enabled) else {
                tab.git.forget();
                drop(session);
                self.apply_git_status(id);
                self.show_git_state();
                return;
            };
            if let Some(running) = tab.git.running.take() {
                running.cancel();
            }
            let cancel = GitCancel::new();
            tab.git.run = tab.git.run.wrapping_add(1);
            tab.git.running = Some(cancel.clone());
            tab.git.tried = Some(uri.clone());
            (tab.git.run, uri, folder, cancel)
        };
        let (run, uri, folder, cancel) = start;
        // Held weakly while Git reads, and taken only once it answers: a
        // window closed meanwhile goes, and its tab cancels the read.
        let window = self.downgrade();
        let work = self.watch_work(id, Task::Details);
        glib::spawn_future_local(async move {
            let _work = work;
            let read = gio::spawn_blocking(move || ox_core::git::folder_status(&folder, &cancel)).await;
            if let Some(window) = window.upgrade() {
                window.receive_git_status(id, run, &uri, read.ok().flatten());
            }
        });
    }

    /// Keeps what Git said of tab `id`'s folder at `uri`, when it answers
    /// read `run`, the tab's latest, and shows it.
    fn receive_git_status(&self, id: TabId, run: u64, uri: &str, status: Option<FolderStatus>) {
        {
            let mut session = self.imp().session.borrow_mut();
            let Some(tab) = session.tab_mut(id) else { return };
            if tab.git.run != run || tab.uri() != uri {
                return;
            }
            tab.git.running = None;
            tab.git.known = status.map(|status| (uri.to_owned(), Rc::new(status)));
        }
        self.apply_git_status(id);
        self.show_git_state();
    }

    /// Gives each item of tab `id` the status its folder's Git status
    /// says, or none, and has the views draw and sort the items that
    /// changed again.
    ///
    /// The views are told that items changed only while they sort or group
    /// by Git status, and once for all of them: each time costs a pass over
    /// every item, and telling them of each of 20,000 new files by itself
    /// held the window for eight seconds. A row GTK already drew keeps its
    /// cells through `items_changed` of the same item, so the panes holding
    /// the tab's items draw the column again, as a measured Size is.
    fn apply_git_status(&self, id: TabId) {
        let (store, status, shown_on) = {
            let mut session = self.imp().session.borrow_mut();
            let is_shown = session.is_active(id) || session.beside_active() == Some(id);
            let Some(tab) = session.tab_mut(id) else { return };
            // Most folders are in no repository: their items are not
            // looked through again and again for a status to take away.
            let has_status = tab.git.status_for(tab.uri()).is_some();
            if !tab.git.marked && !has_status {
                return;
            }
            tab.git.marked = has_status;
            (
                tab.store.clone(),
                tab.git.status_for(tab.uri()).cloned(),
                is_shown.then_some(tab.side),
            )
        };
        // The first and last position whose item's status changed.
        let mut changed: Option<(u32, u32)> = None;
        for position in 0..store.n_items() {
            let Some(item) = store.item(position).and_downcast::<FileItem>() else {
                continue;
            };
            let shown = status
                .as_ref()
                .and_then(|status| status.status_of(&file_name(&item)?));
            if item.set_git_status(shown) {
                changed = Some((changed.map_or(position, |(first, _)| first), position));
            }
        }
        let Some((first, last)) = changed else { return };
        // The pane of a tab out of sight keeps its rows too.
        let panes = self.folder_panes();
        let holds_items = |pane: &FolderPane| pane.model().shows_store(&store);
        if panes
            .iter()
            .any(|pane| holds_items(pane) && pane.model().is_arranged_by(SortColumn::GitStatus))
        {
            let count = last + 1 - first;
            store.items_changed(first, count, count);
        }
        // Rows of a search in the shown folder may be the folder's items.
        let shown = shown_on.map(|side| self.pane_on(side));
        for pane in panes {
            if holds_items(pane) || shown == Some(pane) {
                pane.details().redraw_column(SortColumn::GitStatus);
            }
        }
    }

    /// Shows the Git status column in each shown pane whose folder's
    /// status is known, and the active pane's branch in the status bar;
    /// a shown folder whose status was never read is read now.
    pub(super) fn show_git_state(&self) {
        let enabled = self.shows_git_status();
        let shown = {
            let session = self.imp().session.borrow();
            let Some(active) = session.active() else { return };
            let state = |tab: &super::session::Tab| {
                let status = tab.git.status_for(tab.uri()).cloned().filter(|_| enabled);
                let unread = enabled
                    && !tab.is_busy()
                    && tab.git.tried.as_deref() != Some(tab.uri())
                    && git_folder(tab.uri(), enabled).is_some();
                (tab.id, tab.side, status, unread)
            };
            std::iter::once(active)
                .chain(active.beside())
                .map(state)
                .collect::<Vec<_>>()
        };
        let mut branch_shown = false;
        for (index, (id, side, status, unread)) in shown.into_iter().enumerate() {
            self.pane_on(side)
                .details()
                .show_git_status_column(status.is_some());
            if index == 0 {
                let branch = status
                    .as_ref()
                    .map(|status| (&status.branch, status.root.as_path()));
                self.status_bar().show_git_branch(branch);
                branch_shown = true;
            }
            if unread {
                self.start_git_read(id);
            }
        }
        if !branch_shown {
            self.status_bar().show_git_branch(None);
        }
    }

    /// Follows Settings turning Git status on or off: off forgets every
    /// tab's status and stops its reads, so the column and the branch
    /// hide; on reads the shown folders' status.
    pub(super) fn follow_git_status_preference(&self) {
        if !self.shows_git_status() {
            let forgotten: Vec<TabId> = {
                let mut session = self.imp().session.borrow_mut();
                let mut forgotten = Vec::new();
                session.change_panes(|tab| {
                    if tab.git.tried.is_some() || tab.git.known.is_some() {
                        tab.git.forget();
                        forgotten.push(tab.id);
                    }
                });
                forgotten
            };
            for id in forgotten {
                self.apply_git_status(id);
            }
        }
        self.show_git_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `git` is never asked about a location that is not a folder on this
    /// computer, nor about any while the setting is off.
    #[test]
    fn only_folders_on_this_computer_are_read_and_only_while_on() {
        assert_eq!(
            git_folder("file:///home/demo/Projects/site", true),
            Some(PathBuf::from("/home/demo/Projects/site"))
        );
        assert_eq!(
            git_folder("file:///home/demo/My%20Projects", true),
            Some(PathBuf::from("/home/demo/My Projects"))
        );
        assert_eq!(git_folder("file:///home/demo/Projects/site", false), None);
        for uri in [
            "smb://server.example/share/repo",
            "sftp://demo@server.example/home/demo/repo",
            "dav://server.example/repo",
            "nfs://server.example/export/repo",
            "trash:///",
            "recent:///",
            "network:///",
            "about:home",
            "archive://file%3A%2F%2F%2Fhome%2Fdemo%2Frepo.zip/",
        ] {
            assert_eq!(git_folder(uri, true), None, "{uri}");
        }
    }
}
