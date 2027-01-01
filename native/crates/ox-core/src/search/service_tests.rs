// SPDX-License-Identifier: AGPL-3.0-only
//! Index service tests that need the crate's internals: lowered limits, a
//! scan a stopped app left running, and the changed-folder limit. The
//! other `LiveTests` of `v2.0.0:desktop/tests/test_v05.py` run against the public
//! API in `tests/search_live.rs`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::changes::ChangedItem;
use super::error::SearchError;
use super::fixtures::{found_names, root_state, wait_until, LocalRoot};
use super::index::SearchIndex;
use super::limits::ServiceLimits;
use super::reader::{FolderReader, GioFolderReader};
use super::root::{Caching, HiddenItems, RootStatus, UpdateMode};
use super::scan::ListedItem;
use super::service::{IndexService, IndexSettings};
use super::watch::stall;
use crate::location::file_uri;

/// Ported from `v2.0.0:desktop/tests/test_v05.py::LiveTests::test_watch_limit_fallback_is_reported`
/// (the service half; the watch half is in `watch.rs`).
///
/// parity: SRCH-022, SRCH-028, SRCH-029
#[test]
fn a_folder_beyond_the_watch_limit_falls_back_to_timed_checks() {
    let local = LocalRoot::new();
    let limits = ServiceLimits {
        watched_folders: 1,
        ..ServiceLimits::default()
    };
    let service = local.start_service(limits);
    service.refresh(&local.root).unwrap();
    local.tick_until(&service, "the first scan is ready", |root| {
        root.status == RootStatus::Ready
    });

    fs::create_dir(local.tree.join("extra")).unwrap();

    local.tick_until(&service, "the watch limit is reported", |root| {
        root.watch_error.is_some()
    });
    let root = local.state();
    assert_eq!(root.update_mode, UpdateMode::LiveWithTimedFallback);
    assert!(root.update_mode.as_str().contains("fallback"));
    assert_eq!(
        root.watch_error.as_deref(),
        Some("Live watch limit reached (8192 directories). Unwatched directories use timed checks.")
    );
}

/// Safety rule "at most a million entries per root", reached with a limit
/// of three: the scan stores three of five files and stops with the limit
/// message.
///
/// parity: SRCH-032
#[test]
fn a_scan_stops_storing_at_the_entry_limit() {
    let local = LocalRoot::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
        fs::write(local.tree.join(name), "x").unwrap();
    }
    let limits = ServiceLimits {
        entries_per_root: 3,
        ..ServiceLimits::default()
    };

    let service = local.start_service(limits);

    local.tick_until(&service, "the scan stops", |root| {
        root.status == RootStatus::Incomplete
    });
    let root = local.state();
    assert_eq!(root.status.as_str(), "Incomplete / offline");
    assert_eq!(
        root.error.as_deref(),
        Some(
            "Some folders could not be read. One-million-entry limit reached. \
             Select smaller roots; additional entries were not indexed."
        )
    );
    assert_eq!(root.entry_count, 3);
}

/// Safety rule "at most a million entries per folder", reached with a
/// limit of one: a live update of a folder that grew to two files stores
/// neither and reports the check as failed. A full scan counts entries
/// per root instead, so the first scan stores the first file.
///
/// parity: SRCH-030, SRCH-032
#[test]
fn a_live_update_leaves_a_folder_beyond_the_entry_limit_as_it_was() {
    let local = LocalRoot::new();
    fs::write(local.tree.join("first.txt"), "x").unwrap();
    let limits = ServiceLimits {
        entries_per_folder: 1,
        ..ServiceLimits::default()
    };
    let service = local.start_service(limits);
    local.tick_until(&service, "the first scan is ready", |root| {
        root.status == RootStatus::Ready
    });

    fs::write(local.tree.join("second.txt"), "x").unwrap();

    local.tick_until(&service, "the update fails", |root| {
        root.update_mode == UpdateMode::OfflineChecks
    });
    let root = local.state();
    assert_eq!(root.update_mode.as_str(), "Offline / incomplete checks");
    assert_eq!(
        root.watch_error.as_deref(),
        Some("Directory exceeds the one-million-entry safety limit.")
    );
    assert_eq!(root.entry_count, 1);
    assert!(found_names(&local.index, "second").is_empty());
}

/// Safety rule "at most 10,000 folders per live update", reached with a
/// limit of two: a moved-in tree three folders deep is stored down to the
/// second folder, and the update stops with the limit message.
///
/// parity: SRCH-030, SRCH-032
#[test]
fn a_live_update_stops_at_the_new_folder_limit() {
    let local = LocalRoot::new();
    let limits = ServiceLimits {
        folders_per_update: 2,
        ..ServiceLimits::default()
    };
    let service = local.start_service(limits);
    local.tick_until(&service, "the first scan is ready", |root| {
        root.status == RootStatus::Ready
    });
    let outside = local.tree.with_file_name("outside");
    let deepest = outside.join("level1/level2/level3");
    fs::create_dir_all(&deepest).unwrap();

    fs::rename(outside.join("level1"), local.tree.join("level1")).unwrap();

    local.tick_until(&service, "the update stops", |root| {
        root.update_mode == UpdateMode::OfflineChecks
    });
    let root = local.state();
    assert_eq!(
        root.watch_error.as_deref(),
        Some("Many new directories appeared; use Refresh for a complete scan.")
    );
    assert_eq!(found_names(&local.index, "level2"), ["level2"]);
    assert!(found_names(&local.index, "level3").is_empty());
}

/// parity: SRCH-025
#[test]
fn the_next_owner_marks_a_scan_left_running_as_interrupted() {
    let local = LocalRoot::new();
    // A scan an application stopped in the middle of.
    local.index.begin_scan(&local.root).unwrap();

    let service = local.start_service(ServiceLimits::default());

    assert!(service.is_owner());
    let root = local.state();
    assert_eq!(root.status, RootStatus::Interrupted);
    assert_eq!(
        root.error.as_deref(),
        Some("Refresh to finish the interrupted scan.")
    );
}

/// Safety rule "only the index owner recovers": a second window opening
/// the cache never marks the owner's running scan as interrupted.
///
/// parity: SRCH-025, SRCH-027
#[test]
fn a_second_process_leaves_the_owners_scan_alone() {
    let local = LocalRoot::new();
    let owner = local.start_service(ServiceLimits::default());
    // The owner's scan is running.
    local.index.begin_scan(&local.root).unwrap();

    let second = local.start_service(ServiceLimits::default());

    assert!(owner.is_owner());
    assert!(!second.is_owner());
    assert_eq!(local.state().status, RootStatus::Indexing);
}

/// parity: SRCH-029
#[test]
fn too_many_changed_folders_force_a_full_rescan() {
    let local = LocalRoot::new();
    let service = local.start_service(ServiceLimits::default());
    let mut state = service.shared.state();
    for number in 0..=8192 {
        let folder = format!("{}/{number}", local.root);
        state.record_dirty_folder(&local.root, &folder, ChangedItem::Unknown, Instant::now());
    }
    assert!(state.forced_rescans.is_empty());

    let last = format!("{}/last", local.root);
    state.record_dirty_folder(&local.root, &last, ChangedItem::Unknown, Instant::now());

    assert!(state.forced_rescans.contains(&local.root));
    assert_eq!(state.dirty.len(), 1);
}

/// A watched folder that becomes build output, such as a `venv` that gets
/// its `pyvenv.cfg` after it was indexed, leaves the cache with what was
/// stored below it, and is no longer watched.
///
/// parity: SRCH-030, SRCH-031
#[test]
fn a_folder_that_becomes_a_virtual_environment_leaves_the_cache() {
    let local = LocalRoot::new();
    fs::create_dir(local.tree.join("venv")).unwrap();
    fs::write(local.tree.join("venv/left_pad.py"), "x").unwrap();
    let service = local.start_service(ServiceLimits::default());
    local.tick_until(&service, "the first scan is ready", |root| {
        root.status == RootStatus::Ready
    });
    assert_eq!(found_names(&local.index, "left_pad"), ["left_pad.py"]);

    fs::write(local.tree.join("venv/pyvenv.cfg"), "home = /usr/bin").unwrap();

    local.tick_until(&service, "the virtual environment leaves the cache", |root| {
        found_names(&local.index, "left_pad").is_empty() && root.watch_count == 1
    });
    assert!(found_names(&local.index, "venv").is_empty());
}

/// A cached search finds names by their words; `tag:blue` then shows only
/// the hits tagged blue, read with each hit since the cache keeps no tags.
#[test]
fn a_cached_search_narrows_to_a_colour_tag() {
    use crate::tags::{self, TagColour};

    let _switch = tags::test_switch();
    let local = LocalRoot::new();
    if !tags::keeps_user_attributes(&local.tree) {
        return;
    }
    for name in ["report blue.txt", "report plain.txt"] {
        fs::write(local.tree.join(name), "x").unwrap();
    }
    tags::set_colour(&local.tree.join("report blue.txt"), TagColour::Blue, true).unwrap();
    let service = local.start_service(super::limits::ServiceLimits::default());
    service.refresh(&local.root).unwrap();
    local.tick_until(&service, "the first scan is ready", |root| {
        root.status == RootStatus::Ready
    });
    assert_eq!(
        found_names(&local.index, "report"),
        ["report blue.txt", "report plain.txt"]
    );
    let before = tags::set_enabled(true);
    let typed = super::TypedQuery::parse("report tag:blue");
    assert_eq!(typed.words, "report");
    let matcher = typed.facets.matcher(&glib::DateTime::now_local().unwrap());
    let shown: Vec<String> = super::fixtures::search(&local.index, &typed.words)
        .into_iter()
        .map(super::SearchHit::into_entry)
        .filter(|entry| matcher.matches(entry))
        .map(|entry| entry.name)
        .collect();
    tags::set_enabled(before);
    assert_eq!(shown, ["report blue.txt"]);
}

/// Reads folders as the app does, but one below a folder that does not
/// answer waits, as on a mounted share whose server is gone. Notes every
/// two folders read at once.
#[derive(Clone, Default)]
struct StallingReader {
    shared: Arc<(Mutex<Reads>, Condvar)>,
}

#[derive(Default)]
struct Reads {
    silent: HashSet<String>,
    /// The folders being read now, those that do not answer included.
    now: Vec<String>,
    most_at_once: usize,
    /// How many folders were read while another of the same root was.
    beside_their_own: usize,
}

impl StallingReader {
    fn silence(&self, folder: &str) {
        self.shared.0.lock().unwrap().silent.insert(folder.to_owned());
    }

    fn answer(&self) {
        self.shared.0.lock().unwrap().silent.clear();
        self.shared.1.notify_all();
    }

    fn look<T>(&self, look: impl FnOnce(&Reads) -> T) -> T {
        look(&self.shared.0.lock().unwrap())
    }
}

impl FolderReader for StallingReader {
    fn read_folder(
        &self,
        folder: &str,
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
        receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
    ) -> Result<(), SearchError> {
        let (reads, answered) = &*self.shared;
        {
            let mut reads = reads.lock().unwrap();
            reads.beside_their_own += usize::from(reads.now.iter().any(|other| other == folder));
            reads.now.push(folder.to_owned());
            reads.most_at_once = reads.most_at_once.max(reads.now.len());
            let _reads = answered
                .wait_while(reads, |reads| reads.silent.contains(folder))
                .unwrap();
        }
        // Long enough for another thread, if there is one, to begin too.
        std::thread::sleep(Duration::from_millis(20));
        let read = GioFolderReader.read_folder(folder, hidden_items, cancellable, receive);
        let mut reads = reads.lock().unwrap();
        let position = reads.now.iter().position(|other| other == folder).unwrap();
        reads.now.remove(position);
        read
    }
}

/// Two indexed folders, `share` chosen first, with a file each.
struct TwoRoots {
    base: tempfile::TempDir,
    index: SearchIndex,
    reader: StallingReader,
    limits: ServiceLimits,
}

impl TwoRoots {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let index = SearchIndex::open(&base.path().join("index")).unwrap();
        for name in ["share", "documents"] {
            let folder = base.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(format!("first in {name}.txt")), "x").unwrap();
            let uri = file_uri(&folder);
            index
                .configure(&uri, Caching::Enabled, name, HiddenItems::Skip)
                .unwrap();
        }
        Self {
            base,
            index,
            reader: StallingReader::default(),
            limits: ServiceLimits {
                held_up_after: Duration::from_millis(200),
                ..ServiceLimits::default()
            },
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.base.path().join(name)
    }

    fn uri(&self, name: &str) -> String {
        file_uri(&self.path(name))
    }

    /// Starts the service, the share's scan first.
    fn start(&self) -> IndexService {
        let reader = Box::new(self.reader.clone());
        let service =
            IndexService::start_with_limits(self.index.clone(), reader, Box::new(|| {}), self.limits)
                .unwrap();
        service.refresh(&self.uri("share")).unwrap();
        service
    }

    fn is_ready(&self, name: &str) -> bool {
        root_state(&self.index, &self.uri(name)).status == RootStatus::Ready
    }
}

/// Ticks `service` until `done` holds.
fn tick_until(service: &IndexService, what: &str, done: impl Fn() -> bool) {
    wait_until(what, || service.tick(&IndexSettings::default()).unwrap(), done);
}

/// An indexed folder whose share does not answer used to hold up the one
/// thread that reads, so a search found nothing new in any folder.
///
/// parity: SRCH-028, SRCH-030
#[test]
fn a_folder_that_does_not_answer_holds_up_no_other() {
    let roots = TwoRoots::new();
    roots.reader.silence(&roots.uri("share"));
    let service = roots.start();

    tick_until(&service, "the other folder is indexed", || {
        roots.is_ready("documents")
    });
    fs::write(roots.path("documents").join("second in documents.txt"), "x").unwrap();
    tick_until(&service, "its new file is found", || {
        found_names(&roots.index, "second in documents").len() == 1
    });
    assert!(!roots.is_ready("share"));

    fs::write(roots.path("share").join("second in share.txt"), "x").unwrap();
    roots.reader.answer();
    tick_until(&service, "the share is indexed once it answers", || {
        roots.is_ready("share") && found_names(&roots.index, "in share").len() == 2
    });
    assert_eq!(roots.reader.look(|reads| reads.beside_their_own), 0);
    service.shut_down();
}

/// Folders are still read one at a time, as long as they answer, and again
/// once one that did not has answered.
///
/// parity: SRCH-025
#[test]
fn folders_that_answer_are_read_one_at_a_time() {
    let roots = TwoRoots::new();
    let service = roots.start();
    let changed = [roots.uri("share"), roots.uri("documents")];
    let is_idle = || {
        let state = service.shared.state();
        state.updates.is_empty() && state.scans.is_empty() && state.dirty.is_empty()
    };
    tick_until(&service, "both are indexed", || {
        roots.is_ready("share") && roots.is_ready("documents") && is_idle()
    });
    assert_eq!(roots.reader.look(|reads| reads.most_at_once), 1);

    roots.reader.silence(&changed[0]);
    for folder in &changed {
        service.folder_changed(folder).unwrap();
    }
    tick_until(&service, "both are read", || {
        roots.reader.look(|reads| reads.most_at_once) == 2
    });
    roots.reader.answer();
    tick_until(&service, "neither is read any more", is_idle);
    roots.reader.shared.0.lock().unwrap().most_at_once = 0;

    for _ in 0..5 {
        for folder in &changed {
            service.folder_changed(folder).unwrap();
        }
        tick_until(&service, "both are read again", is_idle);
    }
    assert_eq!(roots.reader.look(|reads| reads.most_at_once), 1);
    service.shut_down();
}

/// A folder is opened to be watched before its contents are read. One that
/// does not answer then must leave the service's state free: every tick,
/// and every change the app reports after a file operation, needs it.
///
/// parity: SRCH-028
#[test]
fn a_folder_that_does_not_open_leaves_the_state_free() {
    let roots = TwoRoots::new();
    let stalled = stall::stall(&roots.uri("share"));
    let service = roots.start();
    wait_until(
        "the share's scan runs",
        || {},
        || root_state(&roots.index, &roots.uri("share")).status == RootStatus::Indexing,
    );
    std::thread::sleep(Duration::from_millis(100));

    let (sender, answered) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            service.folder_changed(&roots.uri("documents")).unwrap();
            service.tick(&IndexSettings::default()).unwrap();
            sender.send(()).unwrap();
        });
        let answer = answered.recv_timeout(Duration::from_secs(5));
        if answer.is_err() {
            drop(stalled);
            panic!("the state is locked");
        }
        tick_until(&service, "the other folder is indexed", || {
            roots.is_ready("documents")
        });
        drop(stalled);
    });
    service.shut_down();
}
