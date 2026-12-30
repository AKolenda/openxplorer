// SPDX-License-Identifier: AGPL-3.0-only
//! Folder listing on the GTK main loop.
//!
//! Ports `enumerate_folder` in `v2.0.0:desktop/gio_backend.py` by running
//! ox-core's [`entry::enumerate_folder_for_view`] as a main-loop task. That
//! reads on threads of its own and delivers rows in batches: an everyday
//! folder in one, the first rows of a larger one within a moment, and later
//! ones merged for a quarter second so large folders are not re-sorted per
//! row. Hidden items are listed too; the folder model filters them, so
//! "Show hidden files" needs no reload.
//!
//! Dropping a [`Listing`] cancels it (the GIO futures cancel their
//! `GCancellable` when dropped). Failures are classified by ox-core's
//! [`EntryError`], so the window can tell a file from a missing folder or
//! an unmounted share.

use std::future::Future;

use gtk::glib;
use ox_core::archive::{ArchiveBrowser, ArchiveEntryKind, ArchiveError, ArchiveListing, KeptIndex};
use ox_core::entry::{self, Entry, EntryError};
use ox_core::location::ArchiveLocation;
use ox_core::location::RECENT_LOCATIONS_URI;
use ox_core::network::{service_row_name, DiscoveredComputer};
use ox_core::transfer::Cancellation;

use super::recent_locations::list_recent_locations;
use crate::archive_view::{archive_browser, listing_notice};
use crate::network::{discover_computers, Discoverer, DiscoveryProblem};

/// A running listing. Dropping it cancels the listing.
#[derive(Debug)]
pub(crate) struct Listing {
    /// The listing task, aborted when the listing is dropped; `None` once
    /// detached.
    task: Option<glib::JoinHandle<()>>,
}

impl Drop for Listing {
    fn drop(&mut self) {
        // Dropping a JoinHandle only detaches the task; aborting it is what
        // stops the listing and cancels its GIO futures.
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Listing {
    /// A listing that runs `work` on the main loop, such as mounting a
    /// share before it is listed again. Dropping it cancels `work`.
    pub(crate) fn spawn(work: impl Future<Output = ()> + 'static) -> Self {
        Self {
            task: Some(glib::spawn_future_local(work)),
        }
    }

    /// Lets the work run to its end without this handle, as the work
    /// itself does once it has its answer: dropping the handle from inside
    /// the task would abort the task that is running.
    pub(crate) fn detach(mut self) {
        drop(self.task.take());
    }
}

/// Lists `uri`, calling `on_batch` with rows as they arrive and `on_done`
/// once at the end. Recent locations are listed from the desktop's
/// recently used list (SIDE-026). Neither is called after the [`Listing`] is dropped.
pub(crate) fn list_folder(
    uri: &str,
    on_batch: impl Fn(Vec<Entry>) + 'static,
    on_done: impl FnOnce(Result<(), EntryError>) + 'static,
) -> Listing {
    list_folder_with_preload(uri, None, on_batch, on_done)
}

/// Continue a hovered folder's reader, or start one on demand.
pub(crate) fn list_folder_with_preload(
    uri: &str,
    preload: Option<entry::FolderPreload>,
    on_batch: impl Fn(Vec<Entry>) + 'static,
    on_done: impl FnOnce(Result<(), EntryError>) + 'static,
) -> Listing {
    let uri = uri.to_owned();
    Listing::spawn(async move {
        #[cfg(test)]
        crate::test_support::held::wait_while_held(&uri).await;
        #[cfg(test)]
        crate::test_support::held::wait_while_held(&crate::test_support::held::listing_key(&uri)).await;
        let result = if uri == RECENT_LOCATIONS_URI {
            list_recent_locations(on_batch).await
        } else if let Some(reader) = preload {
            reader.finish(on_batch).await
        } else {
            entry::enumerate_folder_for_view(&uri, on_batch).await
        };
        on_done(result);
    })
}

/// Lists Network (`network:///`) as Windows Explorer does, like a folder:
/// the computers `discoverer` finds, one row per device, each pass's new
/// ones in a batch to `on_batch` (HOME-007, HOME-008), and every computer
/// found so far to `on_pass` after each pass. `on_done` gets why
/// discovery could not run, or `None` when it ran; either way the listing
/// succeeded, with what it found. None is called after the [`Listing`] is
/// dropped, which drops the passes still to come.
pub(crate) fn list_network(
    discoverer: Discoverer,
    on_batch: impl Fn(Vec<Entry>) + 'static,
    on_pass: impl Fn(&[DiscoveredComputer]) + 'static,
    on_done: impl FnOnce(Option<DiscoveryProblem>) + 'static,
) -> Listing {
    Listing::spawn(async move {
        #[cfg(test)]
        crate::test_support::held::wait_while_held(ox_core::location::NETWORK_URI).await;
        let discovered = discover_computers(
            &discoverer,
            |computers| on_batch(computers.into_iter().map(computer_entry).collect()),
            on_pass,
        )
        .await;
        on_done(discovered.err());
    })
}

/// The row of a computer Network found: it opens the computer, `\\host`,
/// which lists its shares and its other services.
fn computer_entry(computer: DiscoveredComputer) -> Entry {
    Entry::network_computer(computer.uri, computer.name)
}

/// The rows of `computer`'s services besides SMB, such as "Harbor Files
/// (SFTP)", each a shortcut to the service.
pub(crate) fn service_entries(computer: &DiscoveredComputer) -> Vec<Entry> {
    computer
        .services
        .iter()
        .map(|service| Entry::network_service(service.uri.clone(), service_row_name(service)))
        .collect()
}

/// Lists the computer `computer` opens as (`\\host`): its SMB shares, as
/// `GVfs`'s SMB browser lists them, after its other services, so nothing
/// it advertised is lost (NET-036). A computer without an SMB server lists
/// only its services; one whose SMB server cannot be listed still lists
/// them, unless the server only needs mounting first, which `on_done`'s
/// error asks the window to do.
pub(crate) fn list_computer(
    computer: DiscoveredComputer,
    on_batch: impl Fn(Vec<Entry>) + 'static,
    on_done: impl FnOnce(Result<(), EntryError>) + 'static,
) -> Listing {
    Listing::spawn(async move {
        #[cfg(test)]
        crate::test_support::held::wait_while_held(&crate::test_support::held::listing_key(&computer.uri))
            .await;
        let services = service_entries(&computer);
        let has_services = !services.is_empty();
        if has_services {
            on_batch(services);
        }
        if !computer.has_smb {
            on_done(Ok(()));
            return;
        }
        let result = entry::enumerate_folder(&computer.uri, on_batch).await;
        let result = match result {
            Err(error @ (EntryError::NotMounted(_) | EntryError::Cancelled)) => Err(error),
            Err(error) if has_services => {
                glib::g_debug!(
                    ox_core::LOG_DOMAIN,
                    "The shares of {} could not be listed: {error}",
                    computer.name
                );
                Ok(())
            }
            other => other,
        };
        on_done(result);
    })
}

/// Cancels the archive reader's work when the listing that owns it is
/// dropped (the reader runs on a worker thread, which aborting the task
/// alone would not stop).
struct CancelOnDrop(Cancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Lists the folder `location` inside a ZIP (ARC-026), as one batch of
/// read-only rows, then calls `on_done`. The archive reader applies its
/// usual rules, and lists a large compressed TAR from `kept`: unsafe names and links are left out, and at most 5,000
/// rows are listed; `on_done` gets the notice that says so, as the
/// "Compressed folder" window shows it under its list, or an empty one.
pub(crate) fn list_archive_folder(
    kept: KeptIndex,
    location: &ArchiveLocation,
    on_batch: impl Fn(Vec<Entry>) + 'static,
    on_done: impl FnOnce(Result<String, EntryError>) + 'static,
) -> Listing {
    let location = location.clone();
    Listing::spawn(async move {
        let browser = archive_browser().with_kept_index(kept);
        let guard = CancelOnDrop(Cancellation::new());
        match archive_listing(&browser, &location, &guard.0).await {
            Ok(listing) => {
                // Names and sizes from the archive: a panic while they are
                // turned into rows is logged, and the archive is reported
                // damaged instead of aborting the app (crash_guard).
                let rows = crate::crash_guard::guarded("an archive's listing", || {
                    let notice = listing_notice(&listing);
                    let rows: Vec<Entry> = listing
                        .entries
                        .into_iter()
                        .map(|member| {
                            let (is_dir, size) = match member.kind {
                                ArchiveEntryKind::Folder => (true, None),
                                ArchiveEntryKind::File { size, .. } => (false, Some(size)),
                            };
                            let uri = location.member(&member.member).uri();
                            Entry::archive_member(uri, member.name, is_dir, size, member.modified)
                        })
                        .collect();
                    (rows, notice)
                });
                match rows {
                    Some((rows, notice)) => {
                        on_batch(rows);
                        on_done(Ok(notice));
                    }
                    None => on_done(Err(EntryError::Failed(ArchiveError::DamagedArchive.to_string()))),
                }
            }
            Err(error) => on_done(Err(error)),
        }
        drop(guard);
    })
}

/// The listing of the folder `location`, or [`EntryError::NotDirectory`]
/// when it names a file: a file's own location, or a path typed through
/// the ZIP (which always ends in `/`) to a file. A folder typed without
/// its `/` is listed as the folder. A name the ZIP does not have is
/// [`EntryError::NotFound`], as for a folder on disk.
async fn archive_listing(
    browser: &ArchiveBrowser,
    location: &ArchiveLocation,
    cancel: &Cancellation,
) -> Result<ArchiveListing, EntryError> {
    let archive = location.archive_uri.clone();
    let list = |prefix: String| browser.list_in_background(archive.clone(), prefix, cancel.clone());
    let failure = |error: ArchiveError| match error {
        ArchiveError::Cancelled => EntryError::Cancelled,
        error => EntryError::Failed(error.to_string()),
    };
    let Some(parent) = location.parent() else {
        return list(String::new()).await.map_err(failure);
    };
    let name = location
        .segments()
        .last()
        .map(|name| (*name).to_owned())
        .unwrap_or_default();
    if location.is_folder() {
        let listing = list(location.member.clone()).await.map_err(failure)?;
        if !listing.entries.is_empty() {
            return Ok(listing);
        }
        // An empty listing is an empty folder, a file, or nothing at all.
        let siblings = list(parent.member).await.map_err(failure)?;
        let kind = siblings
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.kind);
        return match kind {
            Some(ArchiveEntryKind::Folder) => Ok(listing),
            Some(ArchiveEntryKind::File { .. }) => Err(EntryError::NotDirectory(name)),
            None => Err(EntryError::NotFound(name)),
        };
    }
    let siblings = list(parent.member).await.map_err(failure)?;
    match siblings
        .entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.kind)
    {
        Some(ArchiveEntryKind::Folder) => list(format!("{}/", location.member)).await.map_err(failure),
        Some(ArchiveEntryKind::File { .. }) => Err(EntryError::NotDirectory(name)),
        None => Err(EntryError::NotFound(name)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::test_support::harness::{wait_until, Fixture};

    /// What a listing delivered.
    #[derive(Debug, Default)]
    struct Delivered {
        batches: Cell<u32>,
        done: Cell<bool>,
    }

    /// Lists `uri`, counting into `delivered`.
    fn counted_listing(uri: &str, delivered: &Rc<Delivered>) -> Listing {
        let batches = Rc::clone(delivered);
        let done = Rc::clone(delivered);
        list_folder(
            uri,
            move |_| batches.batches.set(batches.batches.get() + 1),
            move |_| done.done.set(true),
        )
    }

    /// A superseded listing is dropped, and nothing of it arrives, not even
    /// while a listing of the same folder runs to its end.
    ///
    /// parity: NAV-016
    #[gtk::test]
    fn a_dropped_listing_delivers_no_rows_and_no_end() {
        let fixture = Fixture::with_files(300);
        let dropped = Rc::new(Delivered::default());
        let kept = Rc::new(Delivered::default());

        drop(counted_listing(&fixture.uri(), &dropped));
        let _listing = counted_listing(&fixture.uri(), &kept);
        wait_until("the kept listing to end", || kept.done.get());

        assert!(kept.batches.get() > 0);
        assert_eq!(dropped.batches.get(), 0);
        assert!(!dropped.done.get());
    }

    /// Stop drops a listing of Network: a discovery pass that answers
    /// after it lists nothing and ends nothing.
    ///
    /// parity: SAFE-013
    #[gtk::test]
    fn a_discovery_pass_that_answers_after_stop_is_ignored() {
        let delivered = Rc::new(Delivered::default());
        let batches = Rc::clone(&delivered);
        let done = Rc::clone(&delivered);
        let found = ox_core::network::Discovery {
            servers: vec![ox_core::network::DiscoveredServer {
                uri: "smb://nas/".into(),
                label: "NAS".into(),
                name: "NAS".into(),
                host: "nas".into(),
            }],
            warnings: Vec::new(),
        };
        let slow = Discoverer::finding_after(std::time::Duration::from_millis(100), found);

        drop(list_network(
            slow,
            move |_| batches.batches.set(batches.batches.get() + 1),
            |_| {},
            move |_| done.done.set(true),
        ));
        crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));

        assert_eq!(delivered.batches.get(), 0);
        assert!(!delivered.done.get());
    }
}
