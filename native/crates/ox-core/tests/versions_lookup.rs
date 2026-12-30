// SPDX-License-Identifier: AGPL-3.0-only
//! Finding the previous versions of an item (PROP-032) in simulated
//! snapshot folders.
//!
//! `v2.0.0:desktop/tests` has no backend test of the lookup, so each scenario
//! here runs twice: through [`PreviousVersions::find_versions`] and
//! through `PreviousVersions.list` in `v2.0.0:desktop/previous_versions.py`, over
//! the same simulated snapshot folders, and the two outcomes must match
//! (`versions_support`). The GIO provider is checked on real local
//! snapshot folders in `versions_lookup_gio.rs`. Every file is inside a
//! temporary directory.

mod python_support;
mod versions_support;

use ox_core::entry::{Entry, EntryError};
use ox_core::location::ItemKind;
use ox_core::transfer::Cancellation;
use std::cell::Cell;
use std::sync::Arc;

use ox_core::versions::{
    CollectionListing, PreviousVersions, ShadowCopies, ShadowCopyError, ShadowCopyLister, SnapshotLayout,
    SnapshotProvider, VersionsError, NO_VERSIONS_FOUND,
};
use serde_json::{json, Value};
use versions_support::{labels, lookup_in_both_apps, Lookup, TreeProvider};

/// A share whose `work/a.txt` is in two snapshots, missing from one and
/// a link in another. The `.snapshot` collection also holds a file, a
/// link and a snapshot with an unusable name; `#snapshot` cannot be read
/// and `.zfs/snapshot` is missing.
fn share_with_snapshots() -> Value {
    json!({
        "collections": {
            "smb://nas/share/.snapshot": {"entries": [
                {"name": "2026-09-01_1200", "isDir": true, "modified": 1_756_728_000},
                {"name": "2026-09-05_1800", "isDir": true, "modified": 1_757_095_200},
                {"name": "2026-09-03_0900", "isDir": true},
                {"name": "2026-09-04_0900", "isDir": true},
                {"name": "latest", "symlink": true},
                {"name": "readme.txt", "isDir": false},
                {"name": "bad\u{1}name", "isDir": true},
            ]},
            "smb://nas/share/%23snapshot": {"error": "Permission denied"},
            "smb://nas/share/.snapshots": {"entries": [{"name": "5", "isDir": true}]},
        },
        "items": {
            "smb://nas/share/.snapshot/2026-09-01_1200/work": {"name": "work", "isDir": true},
            "smb://nas/share/.snapshot/2026-09-01_1200/work/a.txt": {"name": "a.txt"},
            "smb://nas/share/.snapshot/2026-09-05_1800/work": {"name": "work", "isDir": true},
            "smb://nas/share/.snapshot/2026-09-05_1800/work/a.txt": {"name": "a.txt"},
            "smb://nas/share/.snapshot/2026-09-04_0900/work": {"name": "work", "isDir": true},
            "smb://nas/share/.snapshot/2026-09-04_0900/work/a.txt": {"name": "a.txt", "symlink": true},
            "smb://nas/share/.snapshots/5/snapshot": {"name": "snapshot", "isDir": true},
            "smb://nas/share/.snapshots/5/snapshot/work": {"name": "work", "isDir": true},
            "smb://nas/share/.snapshots/5/snapshot/work/a.txt": {"error": "Input/output error"},
        },
    })
}

/// A share item found in two snapshots, missing from one, a link in
/// another; a file, a link and an unusable name in the collection are
/// not snapshots, and unreadable collections and snapshots are warnings.
///
/// parity: PROP-032
#[test]
fn share_items_are_found_at_the_share_root_and_failures_become_warnings() {
    let lookup = Lookup {
        uri: "smb://nas/share/work/a.txt",
        kind: ItemKind::File,
        tree: share_with_snapshots(),
    };

    let outcome = lookup_in_both_apps(&lookup, |_| {});

    assert_eq!(labels(&outcome), ["2026-09-05_1800", "2026-09-01_1200"]);
    assert_eq!(
        outcome["versions"][0]["uri"],
        "smb://nas/share/.snapshot/2026-09-05_1800/work/a.txt"
    );
    assert_eq!(outcome["versions"][0]["snapshotModified"], 1_757_095_200);
    assert_eq!(
        outcome["warnings"],
        json!([
            "bad\u{1}name: A name cannot contain slashes or control characters.",
            "smb://nas/share/%23snapshot: Permission denied",
            "smb://nas/share/.zfs/snapshot: No such folder",
            "5: Input/output error",
        ])
    );
    assert_eq!(outcome["message"], "");
}

/// parity: PROP-032, PROP-023
#[test]
fn a_configured_source_is_used_and_an_empty_result_explains_itself() {
    let lookup = Lookup {
        uri: "file:///srv/data/reports",
        kind: ItemKind::Folder,
        tree: json!({
            "collections": {
                "file:///srv/history": {"entries": [
                    {"name": "monday", "isDir": true},
                    {"name": "tuesday", "isDir": true},
                ]},
            },
            "items": {},
        }),
    };

    let outcome = lookup_in_both_apps(&lookup, |versions| {
        versions
            .configure("/srv", "/backup/srv", SnapshotLayout::Direct)
            .unwrap();
        versions
            .configure("/srv/data", "/srv/history", SnapshotLayout::Direct)
            .unwrap();
    });

    assert_eq!(outcome["listed"], json!(["file:///srv/history"]));
    assert_eq!(outcome["versions"], json!([]));
    assert_eq!(outcome["message"], NO_VERSIONS_FOUND);
    assert_eq!(outcome["configured"].as_array().map(Vec::len), Some(2));
}

/// A folder is looked up inside itself; in a Snapper collection its
/// files are in `<id>/snapshot`.
///
/// parity: PROP-032
#[test]
fn a_folder_is_found_in_snapper_snapshots_next_to_it() {
    let lookup = Lookup {
        uri: "file:///home/demo",
        kind: ItemKind::Folder,
        tree: json!({
            "collections": {
                "file:///home/demo/.snapshots": {"entries": [
                    {"name": "1", "isDir": true},
                    {"name": "2", "isDir": true},
                ]},
            },
            "items": {
                "file:///home/demo/.snapshots/1/snapshot": {"name": "snapshot", "isDir": true},
                "file:///home/demo/.snapshots/2/snapshot": {"name": "snapshot", "isDir": true},
            },
        }),
    };

    let outcome = lookup_in_both_apps(&lookup, |_| {});

    assert_eq!(
        outcome["listed"],
        json!([
            "file:///home/demo/.snapshot",
            "file:///home/demo/.zfs/snapshot",
            "file:///home/demo/.snapshots",
        ])
    );
    assert_eq!(labels(&outcome), ["2", "1"]);
    assert_eq!(
        outcome["versions"][0]["snapshotRoot"],
        "file:///home/demo/.snapshots/2/snapshot"
    );
}

/// parity: PROP-032, PERF-005
#[test]
fn at_most_one_hundred_versions_are_returned_and_marked_truncated() {
    let snapshots: Vec<Value> = (0..=100)
        .map(|number| json!({"name": format!("s{number:03}"), "isDir": true}))
        .collect();
    let items: serde_json::Map<String, Value> = (0..=100)
        .map(|number| {
            let uri = format!("file:///srv/data/.snapshot/s{number:03}/a.txt");
            (uri, json!({"name": "a.txt"}))
        })
        .collect();
    let lookup = Lookup {
        uri: "file:///srv/data/a.txt",
        kind: ItemKind::File,
        tree: json!({
            "collections": {"file:///srv/data/.snapshot": {"entries": snapshots}},
            "items": items,
        }),
    };

    let outcome = lookup_in_both_apps(&lookup, |_| {});

    assert_eq!(outcome["versions"].as_array().map(Vec::len), Some(100));
    assert_eq!(outcome["truncated"], true);
    assert_eq!(outcome["listed"], json!(["file:///srv/data/.snapshot"]));
    assert_eq!(labels(&outcome)[0], "s099");
}

/// parity: PROP-032
#[test]
fn at_most_eight_warnings_are_kept() {
    let snapshots: Vec<Value> = (0..10)
        .map(|number| json!({"name": format!("day{number}"), "isDir": true}))
        .collect();
    let items: serde_json::Map<String, Value> = (0..10)
        .map(|number| {
            let uri = format!("file:///srv/data/.snapshot/day{number}/a.txt");
            (uri, json!({"error": "Permission denied"}))
        })
        .collect();
    let lookup = Lookup {
        uri: "file:///srv/data/a.txt",
        kind: ItemKind::File,
        tree: json!({
            "collections": {"file:///srv/data/.snapshot": {"entries": snapshots}},
            "items": items,
        }),
    };

    let outcome = lookup_in_both_apps(&lookup, |_| {});

    assert_eq!(outcome["warnings"].as_array().map(Vec::len), Some(8));
    assert_eq!(outcome["warnings"][0], "day0: Permission denied");
    assert_eq!(outcome["message"], NO_VERSIONS_FOUND);
}

/// Ported from `v2.0.0:desktop/tests/snapshot_meta.test.cjs` ("Never disguise
/// mtime as snapshot date"): a version's date comes from its snapshot's
/// name, and a name without one has no date even though the snapshot
/// folder's modification time is known.
///
/// parity: PROP-020, PROP-032
#[test]
fn a_version_is_dated_by_its_snapshot_name_never_by_its_modification_time() {
    let temporary = tempfile::tempdir().unwrap();
    let versions = PreviousVersions::new(temporary.path());
    let provider = TreeProvider::new(json!({
        "collections": {"file:///srv/data/.snapshot": {"entries": [
            {"name": "manual", "isDir": true, "modified": 1_788_658_800},
            {"name": "auto-2026-09-04_16-30", "isDir": true, "modified": 1_788_658_800},
        ]}},
        "items": {
            "file:///srv/data/.snapshot/manual/a.txt": {"name": "a.txt"},
            "file:///srv/data/.snapshot/auto-2026-09-04_16-30/a.txt": {"name": "a.txt"},
        },
    }));

    let list = versions
        .find_versions(&provider, "/srv/data/a.txt", ItemKind::File, &Cancellation::new())
        .unwrap();

    let manual = &list.versions[0];
    let dated = &list.versions[1];
    assert_eq!(manual.label, "manual");
    assert_eq!(manual.snapshot_modified, Some(1_788_658_800));
    assert_eq!(manual.date(), None);
    assert_eq!(
        dated.date().map(|date| date.iso_8601()).as_deref(),
        Some("2026-09-04T16:30")
    );
}

/// A provider whose every query cancels the lookup, as the user closing
/// the Previous versions tab would.
struct CancellingProvider;

impl SnapshotProvider for CancellingProvider {
    fn list_collection(
        &self,
        _: &str,
        _: usize,
        cancel: &Cancellation,
    ) -> Result<CollectionListing, EntryError> {
        cancel.cancel();
        Err(EntryError::Cancelled)
    }

    fn inspect(&self, _: &str, cancel: &Cancellation) -> Result<Entry, EntryError> {
        cancel.cancel();
        Err(EntryError::Cancelled)
    }
}

/// parity: PROP-032
#[test]
fn a_cancelled_lookup_stops_instead_of_reporting_warnings() {
    let temporary = tempfile::tempdir().unwrap();
    let versions = PreviousVersions::new(temporary.path());

    let outcome = versions.find_versions(
        &CancellingProvider,
        "smb://nas/share/a.txt",
        ItemKind::File,
        &Cancellation::new(),
    );

    assert!(matches!(outcome, Err(VersionsError::Cancelled)), "{outcome:?}");
}

/// A collection a lookup could read stays read-only for the session, even
/// once it is no longer configured.
///
/// parity: PROP-024, PROP-032
#[test]
fn a_collection_read_by_a_lookup_becomes_read_only() {
    let temporary = tempfile::tempdir().unwrap();
    let versions = PreviousVersions::new(temporary.path());
    versions
        .configure("/srv/data", "/srv/history", SnapshotLayout::Direct)
        .unwrap();
    let provider = TreeProvider::new(json!({
        "collections": {"file:///srv/history": {"entries": []}},
        "items": {},
    }));
    versions
        .find_versions(&provider, "/srv/data/a.txt", ItemKind::File, &Cancellation::new())
        .unwrap();

    versions.remove_source("/srv/data").unwrap();

    assert!(versions.sources().is_empty());
    assert!(matches!(
        versions.check_writable("/srv/history/monday/a.txt"),
        Err(VersionsError::ReadOnly)
    ));
    assert_eq!(versions.snapshot_roots(), ["file:///srv/history"]);
}

/// A server that names fixed shadow copies, or cannot be asked.
#[derive(Debug)]
struct FixedShadowCopies(Result<Vec<&'static str>, ShadowCopyError>);

impl ShadowCopyLister for FixedShadowCopies {
    fn list(&self, _: &str, _: &Cancellation) -> Result<ShadowCopies, ShadowCopyError> {
        self.0.clone().map(|names| ShadowCopies::from_names(names, false))
    }
}

/// A share item is looked up in each shadow copy its server lists, newest
/// first, as Windows' Previous Versions does: found in one, below a link
/// in another, and not followed into a third whose own folder is a link.
/// The share's snapshot folders are not read then, the live share stays
/// writable and the versions are read-only.
///
/// parity: PROP-032, PROP-024
#[test]
fn a_share_item_is_found_in_the_shadow_copies_its_server_lists() {
    let temporary = tempfile::tempdir().unwrap();
    let server = FixedShadowCopies(Ok(vec![
        "@GMT-2026.11.20-08.00.00",
        "@GMT-2026.11.21-00.30.00",
        "@GMT-2026.11.19-08.00.00",
        "../outside",
    ]));
    let versions = PreviousVersions::new(temporary.path()).with_shadow_copies(Arc::new(server));
    let provider = TreeProvider::new(json!({
        "collections": {"smb://nas/share/.zfs/snapshot": {"entries": [{"name": "auto-1", "isDir": true}]}},
        "items": {
            "smb://nas/share/%40GMT-2026.11.21-00.30.00": {"name": "@GMT-2026.11.21-00.30.00", "isDir": true},
            "smb://nas/share/%40GMT-2026.11.20-08.00.00": {"name": "@GMT-2026.11.20-08.00.00", "isDir": true},
            "smb://nas/share/%40GMT-2026.11.19-08.00.00": {"name": "@GMT-2026.11.19-08.00.00", "symlink": true},
            "smb://nas/share/%40GMT-2026.11.19-08.00.00/work": {"name": "work", "isDir": true},
            "smb://nas/share/%40GMT-2026.11.19-08.00.00/work/a.txt": {"name": "a.txt"},
            "smb://nas/share/%40GMT-2026.11.21-00.30.00/work": {"name": "work", "isDir": true},
            "smb://nas/share/%40GMT-2026.11.21-00.30.00/work/a.txt": {"name": "a.txt"},
            "smb://nas/share/%40GMT-2026.11.20-08.00.00/work": {"name": "work", "symlink": true},
            "smb://nas/share/%40GMT-2026.11.20-08.00.00/work/a.txt": {"name": "a.txt"},
            "smb://nas/share/.zfs/snapshot/auto-1/work/a.txt": {"name": "a.txt"},
        },
    }));

    let list = versions
        .find_versions(
            &provider,
            "smb://nas/share/work/a.txt",
            ItemKind::File,
            &Cancellation::new(),
        )
        .unwrap();

    let labels: Vec<&str> = list
        .versions
        .iter()
        .map(|version| version.label.as_str())
        .collect();
    assert_eq!(labels, ["@GMT-2026.11.21-00.30.00"]);
    let version = &list.versions[0];
    assert_eq!(
        version.entry.uri,
        "smb://nas/share/%40GMT-2026.11.21-00.30.00/work/a.txt"
    );
    assert_eq!(
        version.snapshot_root,
        "smb://nas/share/%40GMT-2026.11.21-00.30.00"
    );
    assert_eq!(
        version.date().map(|date| date.iso_8601()).as_deref(),
        Some("2026-11-21T00:30:00Z")
    );
    assert!(list.warnings.is_empty(), "{:?}", list.warnings);
    assert!(versions.check_writable("smb://nas/share/work/a.txt").is_ok());
    assert!(matches!(
        versions.check_writable(&version.entry.uri),
        Err(VersionsError::ReadOnly)
    ));
    assert!(versions.snapshot_roots().is_empty());
    assert!(provider.into_listed().is_empty());
}

/// A server that cannot be asked is a warning, never "no history"; the
/// share's snapshot folders are read instead, and a configured source
/// still replaces every other place to look.
///
/// parity: PROP-032
#[test]
fn a_server_that_cannot_list_shadow_copies_is_a_warning() {
    let temporary = tempfile::tempdir().unwrap();
    let server = FixedShadowCopies(Err(ShadowCopyError::NoCredential));
    let versions = PreviousVersions::new(temporary.path()).with_shadow_copies(Arc::new(server));
    let provider = TreeProvider::new(json!({"collections": {}, "items": {}}));

    let unasked = versions
        .find_versions(
            &provider,
            "smb://nas/share/a.txt",
            ItemKind::File,
            &Cancellation::new(),
        )
        .unwrap();
    assert_eq!(provider.into_listed().len(), 4);
    let provider = TreeProvider::new(json!({"collections": {}, "items": {}}));
    versions
        .configure("smb://nas/share", "smb://nas/backups", SnapshotLayout::Direct)
        .unwrap();
    let configured = versions
        .find_versions(
            &provider,
            "smb://nas/share/a.txt",
            ItemKind::File,
            &Cancellation::new(),
        )
        .unwrap();

    let expected = format!("smb://nas/share: {}", ShadowCopyError::NoCredential);
    assert!(unasked.warnings.contains(&expected), "{:?}", unasked.warnings);
    assert_eq!(unasked.message(), Some(NO_VERSIONS_FOUND));
    assert!(
        !configured.warnings.contains(&expected),
        "{:?}",
        configured.warnings
    );
}

/// Versions are told newest first while the lookup runs, in whatever order
/// the server lists the snapshots, and a snapshot without the item costs
/// one question instead of one for every folder above it.
///
/// parity: PROP-032
#[test]
fn versions_are_told_newest_first_and_a_missing_item_costs_one_question() {
    /// A [`TreeProvider`] that counts the questions about items.
    struct Counting(TreeProvider, Cell<usize>);
    impl SnapshotProvider for Counting {
        fn list_collection(
            &self,
            uri: &str,
            limit: usize,
            cancel: &Cancellation,
        ) -> Result<CollectionListing, EntryError> {
            self.0.list_collection(uri, limit, cancel)
        }
        fn inspect(&self, uri: &str, cancel: &Cancellation) -> Result<Entry, EntryError> {
            self.1.set(self.1.get() + 1);
            self.0.inspect(uri, cancel)
        }
    }
    let folder = |name: &str| json!({"name": name, "isDir": true});
    let listed = ["2026-01", "2026-03", "2025-12", "2026-02"];
    let mut items = serde_json::Map::new();
    for name in listed {
        let mut at = format!("smb://nas/share/.snapshot/{name}");
        for part in ["work", "plans"] {
            at = format!("{at}/{part}");
            items.insert(at.clone(), folder(part));
        }
        // The two older snapshots do not have the file yet.
        if name >= "2026-02" {
            items.insert(format!("{at}/a.txt"), json!({"name": "a.txt"}));
        }
    }
    let entries: Vec<Value> = listed.iter().map(|name| folder(name)).collect();
    let tree = json!({
        "collections": {"smb://nas/share/.snapshot": {"entries": entries}},
        "items": items,
    });
    let provider = Counting(TreeProvider::new(tree), Cell::new(0));
    let settings = tempfile::tempdir().unwrap();
    let mut told = Vec::new();

    let list = PreviousVersions::new(settings.path())
        .find_versions_as_found(
            &provider,
            "smb://nas/share/work/plans/a.txt",
            ItemKind::File,
            &Cancellation::new(),
            &mut |version| told.push((version.label.clone(), provider.1.get())),
        )
        .expect("the lookup completes");

    // Three questions for each version (the file and the two folders above
    // it), then one for each snapshot without it.
    assert_eq!(told, [("2026-03".to_owned(), 3), ("2026-02".to_owned(), 6)]);
    assert_eq!(provider.1.get(), 8);
    let labels: Vec<&str> = list
        .versions
        .iter()
        .map(|version| version.label.as_str())
        .collect();
    assert_eq!(labels, ["2026-03", "2026-02"]);
}
