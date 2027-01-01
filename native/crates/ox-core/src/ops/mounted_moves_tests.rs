// SPDX-License-Identifier: AGPL-3.0-only
//! A move never empties a drive or share mounted inside what is moved. The
//! tests run in a user and mount namespace of their own ([`BindMount`]):
//! bind mounts of temporary folders, and memory file systems, stand in for
//! shares and drives, so no real one is ever touched.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::location::file_uri;
use crate::mounted_shares::is_being_asked;
use crate::test_support::{in_private_mount_namespace, temporary_folder, BindMount, SilentShare};
use crate::transfer::{Cancellation, ConflictPolicy, FailedItem, FailureAnswer, TransferMode};

/// The folder "Projects" with the mount point "Share" in it, another
/// drive, and what the user was asked.
pub(super) struct Bed {
    root: tempfile::TempDir,
    _stick: BindMount,
    /// The items "Move by copying?" was asked about.
    agreed: Arc<Mutex<Vec<String>>>,
    /// The failed items the user skipped, with why.
    pub(super) skipped: Arc<Mutex<Vec<(String, String)>>>,
}

/// What the share holds, before and after.
const SHARE: [&str; 3] = ["Budget.txt", "Client", "Client/Letter.txt"];

impl Bed {
    pub(super) fn new() -> Self {
        let root = temporary_folder();
        for folder in [
            "home/Projects/Share",
            "home/Projects/Zoo",
            "share/Client",
            "disk",
            "Stick",
        ] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        for file in [
            "home/Notes.txt",
            "home/Projects/Plan.txt",
            "home/Projects/Zoo/List.txt",
            "share/Budget.txt",
            "share/Client/Letter.txt",
        ] {
            fs::write(root.path().join(file), file).unwrap();
        }
        // A rename between two mounts is refused, as between two drives.
        let stick = BindMount::new(&root.path().join("disk"), &root.path().join("Stick"));
        Self {
            root,
            _stick: stick,
            agreed: Arc::default(),
            skipped: Arc::default(),
        }
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    pub(super) fn mount_the_share(&self) -> BindMount {
        BindMount::new(&self.path("share"), &self.path("home/Projects/Share"))
    }

    /// A context whose user agrees to every move by copying and skips every
    /// item that fails.
    fn context(&self) -> OperationContext {
        let (agreed, skipped) = (Arc::clone(&self.agreed), Arc::clone(&self.skipped));
        OperationContext {
            move_by_copying: Some(MoveByCopyingAsker::new(move |item| {
                agreed.lock().unwrap().push(item.name.clone());
                true
            })),
            item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
                skipped
                    .lock()
                    .unwrap()
                    .push((item.name.clone(), item.error.clone()));
                FailureAnswer::Skip
            })),
            ..OperationContext::default()
        }
    }

    /// [`Self::context`] with the app's check for previous versions, which
    /// looks through every folder that is moved or deleted.
    pub(super) fn checking_context(&self) -> OperationContext {
        OperationContext {
            protection: WriteProtection::new(|_: &str| Ok(())),
            ..self.context()
        }
    }

    fn transfer(
        &self,
        mode: TransferMode,
        names: &[&str],
        into: &str,
        policy: ConflictPolicy,
    ) -> TransferOutcome {
        self.transfer_in(&self.context(), mode, names, into, policy)
    }

    pub(super) fn transfer_in(
        &self,
        context: &OperationContext,
        mode: TransferMode,
        names: &[&str],
        into: &str,
        policy: ConflictPolicy,
    ) -> TransferOutcome {
        let request = TransferRequest {
            mode,
            uris: names.iter().map(|name| file_uri(&self.path(name))).collect(),
            destination_folder: Some(file_uri(&self.path(into))),
            policy,
        };
        block_on(run_transfer(&request, context, |_| {})).unwrap()
    }

    /// Every item below `folder`, with what the files hold.
    pub(super) fn tree(&self, folder: &str) -> BTreeMap<String, String> {
        let mut found = BTreeMap::new();
        collect(&self.path(folder), "", &mut found);
        found
    }

    pub(super) fn names(&self, folder: &str) -> Vec<String> {
        self.tree(folder).into_keys().collect()
    }

    fn inside_refusal(&self, mount_point: &str) -> String {
        format!(
            "A drive or share is mounted at {}, inside the item being moved. Nothing was moved. \
             Unmount it first.",
            self.path(mount_point).display()
        )
    }
}

fn collect(folder: &Path, above: &str, found: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{above}{}", entry.file_name().to_string_lossy());
        if entry.file_type().unwrap().is_dir() {
            found.insert(name.clone(), String::new());
            collect(&entry.path(), &format!("{name}/"), found);
        } else {
            found.insert(name, fs::read_to_string(entry.path()).unwrap());
        }
    }
}

pub(super) fn block_on<F: std::future::Future>(operation: F) -> F::Output {
    gio::glib::MainContext::new().block_on(operation)
}

/// Starts a test in its own mount namespace, or returns from it.
macro_rules! in_own_mounts {
    ($name:literal) => {
        if !in_private_mount_namespace(concat!(module_path!(), "::", $name)) {
            return;
        }
    };
}
pub(super) use in_own_mounts;

/// A folder with a share mounted in it is not moved to another drive: the
/// user is told before anything is copied, the other items move, and the
/// share keeps every file. Copying the folder still takes them along.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_move_to_another_drive_leaves_a_mounted_share_alone() {
    in_own_mounts!("a_move_to_another_drive_leaves_a_mounted_share_alone");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    let before = (bed.tree("share"), bed.tree("home/Projects"));

    let outcome = bed.transfer(
        TransferMode::Move,
        &["home/Projects", "home/Notes.txt"],
        "Stick",
        ConflictPolicy::Skip,
    );

    assert_eq!(bed.tree("share"), before.0, "the share keeps everything");
    assert_eq!(bed.tree("home/Projects"), before.1, "and the folder too");
    assert_eq!(bed.names("Stick"), ["Notes.txt"], "nothing of it was copied");
    assert_eq!(*bed.agreed.lock().unwrap(), ["Notes.txt"], "no needless question");
    assert_eq!(
        *bed.skipped.lock().unwrap(),
        [("Projects".to_owned(), bed.inside_refusal("home/Projects/Share"))]
    );
    assert_eq!(outcome.result.done, [file_uri(&bed.path("home/Notes.txt"))]);

    bed.transfer(
        TransferMode::Copy,
        &["home/Projects"],
        "Stick",
        ConflictPolicy::Skip,
    );
    for name in SHARE {
        assert!(
            bed.path("Stick/Projects/Share").join(name).exists(),
            "{name} is copied"
        );
    }
    assert_eq!(bed.tree("share"), before.0);
}

/// The mount point itself is not moved to another drive either, and the
/// system keeps it where it is on the same one.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_mount_point_is_not_moved() {
    in_own_mounts!("a_mount_point_is_not_moved");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    let before = bed.tree("share");

    bed.transfer(
        TransferMode::Move,
        &["home/Projects/Share"],
        "Stick",
        ConflictPolicy::Skip,
    );
    bed.transfer(
        TransferMode::Move,
        &["home/Projects/Share"],
        "home",
        ConflictPolicy::Skip,
    );

    assert_eq!(bed.tree("share"), before);
    assert_eq!(bed.tree("home/Projects/Share"), before);
    assert!(bed.names("Stick").is_empty());
    assert!(!bed.path("home/Share").exists());
    let skipped = bed.skipped.lock().unwrap();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(
        skipped[0].1,
        format!(
            "{} is where a drive or share is mounted, so it was not moved. Unmount it first.",
            bed.path("home/Projects/Share").display()
        )
    );
}

/// A file something is mounted on is a mount point as well.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_file_something_is_mounted_on_is_not_moved() {
    in_own_mounts!("a_file_something_is_mounted_on_is_not_moved");
    let bed = Bed::new();
    let _mounted = BindMount::new(&bed.path("share/Budget.txt"), &bed.path("home/Notes.txt"));

    bed.transfer(
        TransferMode::Move,
        &["home/Notes.txt", "home/Projects/Plan.txt"],
        "Stick",
        ConflictPolicy::Skip,
    );

    assert_eq!(bed.names("Stick"), ["Plan.txt"]);
    assert_eq!(bed.names("share"), SHARE);
    let skipped = bed.skipped.lock().unwrap();
    assert!(
        skipped[0].1.contains("is where a drive or share is mounted"),
        "{skipped:?}"
    );
}

/// A second drive of this computer inside the folder is kept like a share,
/// as a permanent delete keeps it, however deep it is.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_second_drive_inside_the_folder_is_kept_too() {
    in_own_mounts!("a_second_drive_inside_the_folder_is_kept_too");
    let bed = Bed::new();
    let _drive = BindMount::memory(&bed.path("home/Projects/Zoo"));
    fs::write(bed.path("home/Projects/Zoo/Photo.jpg"), "photo").unwrap();
    let before = bed.tree("home/Projects");

    bed.transfer(
        TransferMode::Move,
        &["home/Projects"],
        "Stick",
        ConflictPolicy::Skip,
    );

    assert_eq!(bed.tree("home/Projects"), before);
    assert!(bed.names("Stick").is_empty());
    assert_eq!(
        bed.skipped.lock().unwrap()[0].1,
        bed.inside_refusal("home/Projects/Zoo")
    );
}

/// On one drive a move is a rename, which takes the mounted share along and
/// removes nothing.
///
/// parity: XFER-011
#[test]
fn a_move_on_one_drive_takes_the_mount_along() {
    in_own_mounts!("a_move_on_one_drive_takes_the_mount_along");
    let bed = Bed::new();
    fs::create_dir(bed.path("home/Archive")).unwrap();
    let share = bed.mount_the_share();
    let before = bed.tree("home/Projects");

    let outcome = bed.transfer(
        TransferMode::Move,
        &["home/Projects"],
        "home/Archive",
        ConflictPolicy::Skip,
    );

    assert_eq!(outcome.result.done.len(), 1, "{:?}", outcome.result);
    assert!(bed.agreed.lock().unwrap().is_empty());
    assert!(!bed.path("home/Projects").exists());
    assert_eq!(bed.tree("home/Archive/Projects"), before);
    // Put back so that it is unmounted where it was mounted.
    fs::rename(bed.path("home/Archive/Projects"), bed.path("home/Projects")).unwrap();
    drop(share);
    assert_eq!(bed.names("share"), SHARE);
}

/// A share mounted after the move began is copied with the folder, but
/// nothing on it is removed, nor anything of the folder.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_share_mounted_while_the_copy_runs_is_kept() {
    in_own_mounts!("a_share_mounted_while_the_copy_runs_is_kept");
    let bed = Bed::new();
    let before = bed.tree("share");
    let mounted = Arc::new(Mutex::new(None));
    let (mounting, source, target) = (
        Arc::clone(&mounted),
        bed.path("share"),
        bed.path("home/Projects/Share"),
    );
    let context = OperationContext {
        // The last moment before the copy starts.
        move_by_copying: Some(MoveByCopyingAsker::new(move |_| {
            *mounting.lock().unwrap() = Some(BindMount::new(&source, &target));
            true
        })),
        ..bed.context()
    };

    let outcome = bed.transfer_in(
        &context,
        TransferMode::Move,
        &["home/Projects"],
        "Stick",
        ConflictPolicy::Skip,
    );

    assert_eq!(bed.tree("share"), before);
    assert_eq!(
        bed.names("home/Projects"),
        [
            "Plan.txt",
            "Share",
            "Share/Budget.txt",
            "Share/Client",
            "Share/Client/Letter.txt",
            "Zoo",
            "Zoo/List.txt"
        ]
    );
    assert!(bed.path("Stick/Projects/Share/Budget.txt").exists());
    let told = outcome.result.errors.join("\n");
    assert!(told.contains("Nothing on it was removed."), "{told}");
    mounted.lock().unwrap().take();
}

/// A move that merges into a folder of the same name goes item by item, so
/// a share merged into a folder of its name is refused before anything
/// moves: each file on it would otherwise move by itself.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_merge_does_not_empty_a_mounted_share() {
    in_own_mounts!("a_merge_does_not_empty_a_mounted_share");
    for policy in [None, Some(ConflictPolicy::Replace)] {
        let bed = Bed::new();
        let _share = bed.mount_the_share();
        fs::create_dir_all(bed.path("Stick/Projects/Share")).unwrap();
        fs::create_dir_all(bed.path("home/Archive/Projects/Share")).unwrap();
        let before = (bed.tree("share"), bed.tree("home/Projects"));

        for into in ["Stick", "home/Archive"] {
            if let Some(policy) = policy {
                bed.transfer(TransferMode::Move, &["home/Projects"], into, policy);
                let skipped = bed.skipped.lock().unwrap().pop().expect("it was refused");
                assert_eq!(skipped.1, bed.inside_refusal("home/Projects/Share"));
            } else {
                let scan = block_on(scan_name_conflicts(
                    TransferMode::Move,
                    &[file_uri(&bed.path("home/Projects"))],
                    &file_uri(&bed.path(into)),
                    &Cancellation::new(),
                ))
                .unwrap();
                let refused = block_on(run_resolved_transfer(&scan, &[], &bed.context(), |_| {}));
                let message = refused.expect_err("the merge is refused").to_string();
                assert!(message.contains("so it was not moved"), "{message}");
            }
            assert_eq!(bed.tree("share"), before.0, "{into}");
            assert_eq!(bed.tree("home/Projects"), before.1, "{into}");
            assert_eq!(
                bed.names(into)
                    .iter()
                    .filter(|name| name.contains(".txt"))
                    .count(),
                0
            );
        }
    }
}

/// A merging move that replaces, as the engine makes one by itself, is
/// refused as a whole too, on the same drive as well: it empties the
/// folder item by item.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_replacing_merge_on_one_drive_moves_nothing() {
    in_own_mounts!("a_replacing_merge_on_one_drive_moves_nothing");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    fs::create_dir_all(bed.path("home/Archive/Projects")).unwrap();
    let before = bed.tree("home/Projects");

    bed.transfer(
        TransferMode::Move,
        &["home/Projects"],
        "home/Archive",
        ConflictPolicy::Replace,
    );

    assert_eq!(bed.tree("home/Projects"), before);
    assert!(bed.names("home/Archive/Projects").is_empty());
    assert_eq!(
        bed.skipped.lock().unwrap()[0].1,
        bed.inside_refusal("home/Projects/Share")
    );
}

/// A merge into a folder that has nothing of the share's name moves the
/// rest and leaves the share, which is asked about by itself.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_merge_moves_the_rest_and_leaves_the_share() {
    in_own_mounts!("a_merge_moves_the_rest_and_leaves_the_share");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    fs::create_dir_all(bed.path("Stick/Projects")).unwrap();
    let before = bed.tree("share");

    let scan = block_on(scan_name_conflicts(
        TransferMode::Move,
        &[file_uri(&bed.path("home/Projects"))],
        &file_uri(&bed.path("Stick")),
        &Cancellation::new(),
    ))
    .unwrap();
    block_on(run_resolved_transfer(&scan, &[], &bed.context(), |_| {})).unwrap();

    assert_eq!(bed.tree("share"), before);
    assert_eq!(bed.tree("home/Projects/Share"), before);
    assert_eq!(
        bed.names("Stick"),
        [
            "Projects",
            "Projects/Plan.txt",
            "Projects/Zoo",
            "Projects/Zoo/List.txt"
        ]
    );
    assert_eq!(bed.skipped.lock().unwrap().len(), 1);
}

/// Undo and Redo of a move to another drive are such moves too: a share
/// mounted meanwhile, in the copy or back in the folder, is kept.
///
/// parity: OPS-029, XFER-013, XFER-015
#[test]
fn undo_and_redo_of_a_move_keep_a_share_mounted_meanwhile() {
    in_own_mounts!("undo_and_redo_of_a_move_keep_a_share_mounted_meanwhile");
    let bed = Bed::new();
    let before = bed.tree("share");
    let moved = bed.transfer(
        TransferMode::Move,
        &["home/Projects"],
        "Stick",
        ConflictPolicy::Skip,
    );
    let undo = moved.undo.expect("it can be undone");
    assert!(!bed.path("home/Projects").exists());

    let on_the_stick = BindMount::new(&bed.path("share"), &bed.path("Stick/Projects/Share"));
    block_on(reverse(&undo, &bed.context(), |_| {})).unwrap();
    assert_eq!(bed.tree("share"), before, "Undo keeps it");
    assert!(!bed.path("home/Projects").exists());
    assert_eq!(
        bed.skipped.lock().unwrap().pop().expect("it was refused").1,
        bed.inside_refusal("Stick/Projects/Share")
    );
    drop(on_the_stick);

    let undone = block_on(reverse(&undo, &bed.context(), |_| {})).unwrap();
    let redo = undone.inverse.expect("it can be redone");
    assert!(bed.path("home/Projects/Plan.txt").exists());
    let _share = bed.mount_the_share();
    block_on(reverse(&redo, &bed.context(), |_| {})).unwrap();
    assert_eq!(bed.tree("share"), before, "Redo keeps it");
    assert!(bed.path("home/Projects/Plan.txt").exists());
    assert!(bed.names("Stick").is_empty());
}

/// Undo of a copy deletes the copy, never the share it was copied from.
///
/// parity: OPS-029, XFER-015
#[test]
fn undo_of_a_copy_leaves_the_share_alone() {
    in_own_mounts!("undo_of_a_copy_leaves_the_share_alone");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    let before = bed.tree("share");
    let copied = bed.transfer(
        TransferMode::Copy,
        &["home/Projects"],
        "Stick",
        ConflictPolicy::Skip,
    );

    let undo = copied.undo.expect("it can be undone");
    block_on(reverse_deleting(
        &undo,
        &removed_by_undo(&undo),
        &bed.context(),
        |_| {},
    ))
    .unwrap();

    assert!(!bed.path("Stick/Projects").exists(), "{:?}", bed.names("Stick"));
    assert_eq!(bed.tree("share"), before);
    assert_eq!(bed.tree("home/Projects/Share"), before);
}

/// What the mount table alone refuses is refused at once: a share that
/// does not answer is not asked, neither by the count before a permanent
/// delete, nor by the measure and the checks before a move to another
/// drive, nor when the mount point itself is selected. The other items go.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_silent_share_does_not_hold_what_is_refused() {
    in_own_mounts!("a_silent_share_does_not_hold_what_is_refused");
    let bed = Bed::new();
    let Some(_share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    fs::write(bed.path("home/Old.txt"), "old").unwrap();
    let inside = bed.path("home/Projects/Share").display().to_string();

    for (mode, item, more) in [
        (TransferMode::Delete, "home/Projects", "home/Old.txt"),
        (TransferMode::Move, "home/Projects", "home/Notes.txt"),
        (
            TransferMode::Delete,
            "home/Projects/Share",
            "home/Projects/Plan.txt",
        ),
        (
            TransferMode::Trash,
            "home/Projects/Share",
            "home/Projects/Zoo/List.txt",
        ),
        (TransferMode::Move, "home/Projects/Share", "home/Projects/Zoo"),
    ] {
        let request = TransferRequest {
            mode,
            uris: [item, more].map(|name| file_uri(&bed.path(name))).to_vec(),
            destination_folder: (mode == TransferMode::Move).then(|| file_uri(&bed.path("Stick"))),
            policy: ConflictPolicy::Skip,
        };

        let outcome = block_on(run_transfer(&request, &bed.checking_context(), |_| {})).unwrap();

        let (_, error) = bed.skipped.lock().unwrap().pop().expect("it was refused");
        assert!(
            error.contains(&inside) && error.contains("Unmount it first."),
            "{mode:?} {item}: {error}"
        );
        assert_eq!(
            outcome.result.done,
            [file_uri(&bed.path(more))],
            "{mode:?} {item}"
        );
        assert!(!bed.path(more).exists());
        assert!(!is_being_asked(&bed.path("home/Projects")), "{mode:?} {item}");
    }
    assert!(bed.path("home/Projects").exists());
}

/// The app's paste plans a move first, and that asks a share no more than
/// the move.
///
/// parity: XFER-013, XFER-015
#[test]
fn a_silent_share_does_not_hold_a_paste() {
    in_own_mounts!("a_silent_share_does_not_hold_a_paste");
    let bed = Bed::new();
    let Some(_share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    let uris = ["home/Projects", "home/Notes.txt"].map(|name| file_uri(&bed.path(name)));
    let scan = block_on(scan_name_conflicts(
        TransferMode::Move,
        &uris,
        &file_uri(&bed.path("Stick")),
        &Cancellation::new(),
    ))
    .unwrap();

    let outcome = block_on(run_resolved_transfer(&scan, &[], &bed.checking_context(), |_| {})).unwrap();

    assert_eq!(outcome.result.done, uris[1..]);
    assert_eq!(bed.names("Stick"), ["Notes.txt"]);
    assert_eq!(
        bed.skipped.lock().unwrap()[0].1,
        bed.inside_refusal("home/Projects/Share")
    );
    assert!(!is_being_asked(&bed.path("home/Projects")));
}

/// What only renames the folder works with a share in it that does not
/// answer, or whose program is gone: a move on one drive, its Undo, Rename
/// and the Recycle Bin. Nothing on the share is changed by any of them.
///
/// parity: XFER-011, XFER-020
#[test]
fn a_folder_is_renamed_around_a_dead_share() {
    in_own_mounts!("a_folder_is_renamed_around_a_dead_share");
    for is_silent in [true, false] {
        let bed = Bed::new();
        fs::create_dir(bed.path("home/Archive")).unwrap();
        let Some(mut share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
            return;
        };
        if !is_silent {
            share.crash();
        }
        let context = bed.checking_context();

        let moved = bed.transfer_in(
            &context,
            TransferMode::Move,
            &["home/Projects"],
            "home/Archive",
            ConflictPolicy::Skip,
        );
        assert!(bed.path("home/Archive/Projects/Plan.txt").exists());
        block_on(reverse(&moved.undo.expect("it can be undone"), &context, |_| {})).unwrap();
        assert!(bed.path("home/Projects/Plan.txt").exists());

        block_on(rename_item(
            &file_uri(&bed.path("home/Projects")),
            "Plans",
            &context,
        ))
        .unwrap();
        assert!(bed.path("home/Plans/Plan.txt").exists());

        let request = TransferRequest {
            mode: TransferMode::Trash,
            uris: vec![file_uri(&bed.path("home/Plans"))],
            destination_folder: None,
            policy: ConflictPolicy::Skip,
        };
        let recycled = block_on(run_transfer(&request, &context, |_| {})).unwrap();
        assert_eq!(recycled.result.done.len(), 1, "{:?}", recycled.result);
        assert!(!bed.path("home/Plans").exists());
        assert!(bed.skipped.lock().unwrap().is_empty());
    }
}

/// The check for previous versions still goes into a share that answers.
///
/// parity: XFER-020
#[test]
fn a_share_that_answers_is_still_checked() {
    in_own_mounts!("a_share_that_answers_is_still_checked");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    let context = OperationContext {
        protection: WriteProtection::new(|uri: &str| {
            if uri.ends_with("/Client/Letter.txt") {
                return Err(crate::transfer::TransferError::failed("protected"));
            }
            Ok(())
        }),
        ..bed.context()
    };
    fs::create_dir(bed.path("home/Archive")).unwrap();

    bed.transfer_in(
        &context,
        TransferMode::Move,
        &["home/Projects"],
        "home/Archive",
        ConflictPolicy::Skip,
    );

    assert!(bed.path("home/Projects/Plan.txt").exists());
    assert_eq!(bed.skipped.lock().unwrap().pop().unwrap().1, "protected");
}
