// SPDX-License-Identifier: AGPL-3.0-only
//! What a copy or move that never finished left behind (OPS-038).
//!
//! The Python app cancelled every job when its web interface crashed and
//! asked the user to inspect any `.winspace-transfer-*.part` folders
//! before removing them. The native app has no separate interface process;
//! what can still happen is that the app itself stops mid-copy (a crash, a
//! kill, a power cut). While a copy or move runs, a mark in the cache
//! directory names its destination folders, and the run holds a lock on
//! it. A mark that can be locked on the next start belongs to a run that
//! never finished; locks, unlike process ids, also tell that inside the
//! Flatpak's own process namespace and after a reboot. Its folders are
//! searched for the engine's private staging and backup items, and the
//! user is told where they are. Nothing that holds anything is deleted,
//! because the staging item of an interrupted move may hold the only copy.
//! An empty staging folder, which every item of a run gets for itself and
//! which a kill between two steps leaves, holds nothing: it is removed as
//! an empty folder, which the file system refuses for any other, and is
//! not worth a report. An item a rename left under its hidden name is the
//! user's own and has a name of another form, so an empty folder among them
//! is told about like any other and never removed.
//!
//! A copy or move also keeps a transfer journal
//! ([`crate::transfer::JournalFolder`]): the first window then offers to
//! resume a run that never finished ("Unfinished file operation"), and
//! this report leaves out the staging the journal names, which that
//! question covers.

use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use gio::prelude::*;

use super::context::on_worker;
use super::error::OpsError;
use crate::random::random_hex;
use crate::transfer::{
    is_own_backup_name, is_own_rename_name, is_own_staging_name, JournalFolder, ResumePoint, TransferError,
    TransferMode, UnfinishedTransfer,
};

/// The random bytes that keep two marks apart.
const MARK_BYTES: usize = 16;

/// The marks of running copies and moves, in one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedMarks {
    folder: PathBuf,
}

/// The mark of one running copy or move, locked while it lives; dropping
/// it, when the run ends in any way but a crash, removes the mark.
#[derive(Debug)]
pub struct UnfinishedMark {
    path: PathBuf,
    /// The open mark, whose lock says that its run is still going.
    _lock: fs::File,
}

impl Drop for UnfinishedMark {
    fn drop(&mut self) {
        // A mark that cannot be removed is reported as a false alarm on
        // the next start, which lists nothing when no staging is left.
        let _ = fs::remove_file(&self.path);
    }
}

impl UnfinishedMarks {
    /// Marks kept in `folder`.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// Marks kept in the user's cache directory, beside the app's other
    /// `winspace` data. A cleared cache only loses a report.
    pub fn in_cache_directory() -> Self {
        Self::new(
            glib::user_cache_dir()
                .join("winspace")
                .join("unfinished-operations"),
        )
    }

    /// Marks a copy or move into `destinations` as running.
    ///
    /// # Errors
    ///
    /// When the mark cannot be written. The operation may still run; it
    /// only cannot be reported after a crash.
    pub fn mark(&self, destinations: &[String]) -> io::Result<UnfinishedMark> {
        fs::create_dir_all(&self.folder)?;
        let path = self.folder.join(random_hex(MARK_BYTES)?);
        let mut file = fs::File::create_new(&path)?;
        file.lock()?;
        file.write_all(destinations.join("\n").as_bytes())?;
        Ok(UnfinishedMark { path, _lock: file })
    }

    /// The staging and backup items that runs which never finished left in
    /// their destination folders, as URIs; their marks are removed, and so
    /// are empty staging folders, which are not among them.
    ///
    /// # Errors
    ///
    /// Only when the worker stops; unreadable marks and folders are
    /// skipped.
    pub async fn collect_leftovers(&self) -> Result<Vec<String>, OpsError> {
        let marks = self.clone();
        on_worker(move || Ok(marks.collect_leftovers_blocking(&[]))).await
    }

    /// [`Self::collect_leftovers`] without the staging items in
    /// `journalled`, which the question about an unfinished copy covers and
    /// which stay as they are, also empty ones.
    ///
    /// # Errors
    ///
    /// As [`Self::collect_leftovers`].
    pub async fn collect_leftovers_besides(&self, journalled: Vec<String>) -> Result<Vec<String>, OpsError> {
        let marks = self.clone();
        on_worker(move || {
            let journalled: Vec<gio::File> = journalled.iter().map(|uri| gio::File::for_uri(uri)).collect();
            Ok(marks.collect_leftovers_blocking(&journalled))
        })
        .await
    }

    /// [`Self::collect_leftovers`] without `journalled`, on the calling
    /// thread.
    fn collect_leftovers_blocking(&self, journalled: &[gio::File]) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mut leftovers: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            // A mark whose lock is held belongs to a run still going, in
            // this or another window's process.
            let Ok(mut mark) = fs::File::open(&path) else {
                continue;
            };
            if mark.try_lock().is_err() {
                continue;
            }
            let mut destinations = String::new();
            let _ = mark.read_to_string(&mut destinations);
            // A drive that is not plugged in, or a share not mounted yet: its
            // folder is asked about again at the next start.
            let mut absent: Vec<&str> = Vec::new();
            for folder in destinations.lines() {
                let Some(found) = own_leftovers_in(folder) else {
                    absent.push(folder);
                    continue;
                };
                for item in found {
                    if !leftovers.contains(&item) {
                        leftovers.push(item);
                    }
                }
            }
            if absent.is_empty() || is_older_than(&mark, ABSENT_KEPT) {
                let _ = fs::remove_file(&path);
            } else if absent.len() < destinations.lines().count() {
                let _ = fs::write(&path, absent.join("\n"));
            }
        }
        leftovers.retain(|uri| {
            let item = gio::File::for_uri(uri);
            !journalled.iter().any(|staging| staging.equal(&item))
        });
        // Asked once the staging is listed: a run that made one of them has
        // had its mark since before, and an empty folder it is about to fill
        // is not touched.
        if !leftovers.is_empty() && !self.has_running() {
            leftovers.retain(|uri| !remove_empty_staging(uri));
        }
        leftovers
    }

    /// Whether a copy or move runs now, in this or another window's
    /// process; also true when that cannot be told.
    fn has_running(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.folder) else {
            return true;
        };
        entries
            .flatten()
            .any(|entry| fs::File::open(entry.path()).is_ok_and(|mark| mark.try_lock().is_err()))
    }
}

/// The journals of copies and moves that never finished, each claimed
/// until it is dropped ([`JournalFolder::collect`]).
///
/// # Errors
///
/// Only when the worker stops; unreadable journals are skipped.
pub async fn collect_unfinished_transfers(
    folder: JournalFolder,
) -> Result<Vec<UnfinishedTransfer>, OpsError> {
    on_worker(move || Ok(folder.collect())).await
}

/// How long a mark about a folder that cannot be listed is kept: a folder
/// that never comes back is not asked about for ever.
const ABSENT_KEPT: Duration = Duration::from_hours(60 * 24);

/// Whether `file` was written longer than `age` ago.
fn is_older_than(file: &fs::File, age: Duration) -> bool {
    let written = file.metadata().and_then(|metadata| metadata.modified());
    written.is_ok_and(|written| written.elapsed().is_ok_and(|elapsed| elapsed > age))
}

/// Whether the item `file` is gone from a folder that is there. With the
/// folder missing as well, its drive may only not be plugged in.
fn is_gone(file: &gio::File) -> bool {
    let is_missing = |file: &gio::File| {
        file.query_info(
            gio::FILE_ATTRIBUTE_STANDARD_TYPE,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .is_err_and(|error| error.matches(gio::IOErrorEnum::NotFound))
    };
    is_missing(file) && file.parent().is_none_or(|folder| !is_missing(&folder))
}

/// Of `uris`, the items a resumed `mode` run still has to copy or move: a
/// move leaves out the items that are gone, which it moved before the
/// journal could record it; one whose folder is not there either is kept
/// and reported, as its drive may not be plugged in. A copy keeps them all, so a missing one is
/// reported.
///
/// # Errors
///
/// Only when the worker stops.
pub async fn items_to_resume(mode: TransferMode, uris: Vec<String>) -> Result<Vec<String>, OpsError> {
    if mode != TransferMode::Move {
        return Ok(uris);
    }
    on_worker(move || {
        Ok(uris
            .into_iter()
            .filter(|uri| !is_gone(&gio::File::for_uri(uri)))
            .collect())
    })
    .await
}

/// "Discard staging": removes the staging `transfer` names, only while it
/// is still the engine's own, then its journal
/// ([`UnfinishedTransfer::discard_staging`]).
///
/// # Errors
///
/// For a move, and when the staging cannot be removed; the journal is
/// then kept for the next start.
pub async fn discard_unfinished(transfer: UnfinishedTransfer) -> Result<(), OpsError> {
    on_worker(move || transfer.discard_staging().map_err(OpsError::from)).await
}

/// Removes the journal of `transfer` without touching anything it names.
pub async fn forget_unfinished(transfer: UnfinishedTransfer) {
    let _ = on_worker(move || {
        transfer.forget();
        Ok(())
    })
    .await;
}

/// Once a resumed run ended: removes the interrupted item's staging when
/// the run did not take it over ([`ResumePoint::clean_up`]).
///
/// # Errors
///
/// What to tell the user about staging that was kept, with its location.
pub async fn clean_up_resumed(point: ResumePoint) -> Result<(), String> {
    let mode = point.mode();
    let cleaned = on_worker(move || Ok(point.clean_up())).await;
    match cleaned {
        Ok(Ok(())) => Ok(()),
        Ok(Err((uri, error))) => Err(kept_staging_message(mode, &uri, &error)),
        Err(error) => Err(error.to_string()),
    }
}

/// What to tell the user about the staging `uri` a resumed `mode` run
/// kept, for `error`: a move's staging whose original is gone is kept on
/// purpose; any other was not removed for the reason `error` gives.
fn kept_staging_message(mode: TransferMode, uri: &str, error: &TransferError) -> String {
    let file = gio::File::for_uri(uri);
    let shown = file
        .path()
        .map_or_else(|| uri.to_owned(), |path| path.display().to_string());
    let kept_on_purpose = matches!(error, TransferError::RecoveryRequired(_));
    let message = match mode {
        TransferMode::Move if kept_on_purpose => {
            crate::i18n::message_id("The interrupted move left an incomplete staging folder at {location}. Inspect it before removing it.")
        }
        TransferMode::Move => {
            crate::i18n::message_id("The interrupted move left an incomplete staging folder at {location}, and it could not be removed. {error}")
        }
        _ => crate::i18n::message_id("The interrupted copy left an incomplete staging folder at {location}, and it could not be removed. {error}"),
    };
    crate::i18n::format_message(
        crate::i18n::gettext_static(message),
        &[("location", &shown), ("error", &error.to_string())],
    )
}

/// The title of the question about a copy or move that never finished.
pub const UNFINISHED_TRANSFER_TITLE: &str = crate::i18n::message_id("Unfinished file operation");

/// What the question says about `transfer`, whose destination folder is
/// called `folder`, such as that the app stopped while copying 12 items
/// to Backup (1.4 GB of 3.2 GB copied).
pub fn unfinished_transfer_message(transfer: &UnfinishedTransfer, folder: &str) -> String {
    let count = u64::try_from(transfer.item_count()).unwrap_or(u64::MAX);
    let pattern = match transfer.mode() {
        TransferMode::Move => crate::i18n::ngettext(
            "OpenXplorer stopped while moving {count} item to {folder}",
            "OpenXplorer stopped while moving {count} items to {folder}",
            count,
        ),
        _ => crate::i18n::ngettext(
            "OpenXplorer stopped while copying {count} item to {folder}",
            "OpenXplorer stopped while copying {count} items to {folder}",
            count,
        ),
    };
    let sentence = crate::i18n::format_message(
        &pattern,
        &[("count", &crate::format::group_digits(count)), ("folder", folder)],
    );
    let copied = transfer.copied_bytes();
    let progress = match transfer.total_bytes() {
        Some(total) if total > 0 => Some(crate::i18n::format_message(
            "{copied} of {total} copied",
            &[
                ("copied", &crate::format::pretty_bytes(copied.min(total))),
                ("total", &crate::format::pretty_bytes(total)),
            ],
        )),
        _ if copied > 0 => Some(crate::i18n::format_message(
            "{copied} copied",
            &[("copied", &crate::format::pretty_bytes(copied))],
        )),
        _ => None,
    };
    match progress {
        Some(progress) => crate::i18n::format_message(
            "{sentence} ({progress}).",
            &[("sentence", &sentence), ("progress", &progress)],
        ),
        None => crate::i18n::format_message("{sentence}.", &[("sentence", &sentence)]),
    }
}

/// The note under the question about an interrupted move, whose staging
/// is never discarded.
pub const UNFINISHED_MOVE_NOTE: &str = crate::i18n::message_id(
    "Discard staging is not available after an interrupted move: its staging may hold the only copy of an item. Inspect the folder instead.",
);

/// The title of the dialog that reports leftovers.
pub const UNFINISHED_TITLE: &str = crate::i18n::message_id("File operations did not finish");

/// The most leftovers the dialog lists by name.
const LISTED_LEFTOVERS: usize = 10;

/// What the dialog says about `leftovers`, URIs from
/// [`UnfinishedMarks::collect_leftovers`]: local items by path.
pub fn leftovers_message(leftovers: &[String]) -> String {
    let mut lines: Vec<String> = leftovers
        .iter()
        .take(LISTED_LEFTOVERS)
        .map(|uri| {
            let file = gio::File::for_uri(uri);
            file.path()
                .map_or_else(|| uri.clone(), |path| path.display().to_string())
        })
        .collect();
    if leftovers.len() > LISTED_LEFTOVERS {
        lines.push(crate::i18n::format_message(
            "…and {count} more",
            &[("count", &(leftovers.len() - LISTED_LEFTOVERS).to_string())],
        ));
    }
    crate::i18n::format_message("OpenXplorer stopped before a copy or move finished. It left these private items:\n\n{items}\n\nInspect them before removing them: an interrupted move may have left the only copy of an item there.", &[("items", &lines.join("\n"))])
}

/// Removes the engine's own staging folder at `uri` when it is empty;
/// whether it did. The system's own removal of an empty folder is all that
/// is asked for, which refuses a folder that holds anything, a file and a
/// link, so nothing can be lost here. A location without a path keeps it.
fn remove_empty_staging(uri: &str) -> bool {
    let item = gio::File::for_uri(uri);
    let is_staging = item
        .basename()
        .and_then(|name| name.to_str().map(is_own_staging_name))
        .unwrap_or(false);
    is_staging && item.path().is_some_and(|path| fs::remove_dir(path).is_ok())
}

/// The staging, half-renamed and backup items directly in `folder`, without following
/// links; `None` when it cannot be listed.
fn own_leftovers_in(folder: &str) -> Option<Vec<String>> {
    let directory = gio::File::for_uri(folder);
    let Ok(listing) = directory.enumerate_children(
        gio::FILE_ATTRIBUTE_STANDARD_NAME,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    ) else {
        return None;
    };
    let mut found = Vec::new();
    while let Ok(Some(info)) = listing.next_file(gio::Cancellable::NONE) {
        let name = info.name();
        let is_own = name.to_str().is_some_and(|name| {
            is_own_staging_name(name) || is_own_rename_name(name) || is_own_backup_name(name)
        });
        if is_own {
            found.push(directory.child(&name).uri().to_string());
        }
    }
    let _ = listing.close(gio::Cancellable::NONE);
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: OPS-038
    #[test]
    fn a_run_that_never_finished_reports_its_staging_and_a_finished_one_nothing() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let marks = UnfinishedMarks::new(temp.path().join("marks"));
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("the target");
        let staging = format!(".winspace-transfer-{}.part", "a".repeat(32));
        fs::create_dir(target.join(&staging)).expect("the staging folder");
        fs::write(target.join(&staging).join("payload"), b"part").expect("what it staged");
        fs::write(target.join("kept.txt"), b"kept").expect("an ordinary file");
        let target_uri = gio::File::for_path(&target).uri().to_string();

        drop(marks.mark(std::slice::from_ref(&target_uri)).expect("a mark"));
        let after_finished_run = marks.collect_leftovers_blocking(&[]);
        let running = marks.mark(std::slice::from_ref(&target_uri)).expect("a mark");
        let while_it_runs = marks.collect_leftovers_blocking(&[]);
        // A crash: the mark stays, and nothing holds its lock any more.
        let crashed = marks.folder.join("0123456789abcdef");
        fs::write(&crashed, &target_uri).expect("a crashed run's mark");
        let after_crash = marks.collect_leftovers_blocking(&[]);
        let once_reported = marks.collect_leftovers_blocking(&[]);

        assert!(after_finished_run.is_empty());
        assert!(while_it_runs.is_empty(), "a running copy keeps its mark");
        assert!(running.path.is_file(), "and it is not removed");
        assert!(!crashed.exists(), "a reported mark is removed");
        drop(running);
        assert_eq!(after_crash, [format!("{target_uri}/{staging}")]);
        assert!(once_reported.is_empty(), "the mark is removed once reported");
        assert!(target.join(&staging).is_dir(), "nothing is deleted");
        let message = leftovers_message(&after_crash);
        assert!(message.contains(&target.join(&staging).display().to_string()));
        assert!(message.ends_with("may have left the only copy of an item there."));
    }

    /// What a killed run left on a drive that is not plugged in at the next
    /// start is told once the drive is back.
    ///
    /// parity: OPS-038
    #[test]
    fn leftovers_on_an_absent_drive_are_told_when_it_is_back() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let marks = UnfinishedMarks::new(temp.path().join("marks"));
        let stick = temp.path().join("stick");
        let replaced = format!(".winspace-replaced-{}.backup", "a".repeat(32));
        let here = temp.path().join("here");
        fs::create_dir(&here).expect("a folder that is there");
        fs::create_dir_all(&marks.folder).expect("the marks");
        let uri = |path: &std::path::Path| gio::File::for_path(path).uri().to_string();
        fs::write(marks.folder.join("0123"), [uri(&here), uri(&stick)].join("\n")).expect("a mark");

        assert!(marks.collect_leftovers_blocking(&[]).is_empty(), "not plugged in");
        fs::create_dir(&stick).expect("plugged in");
        fs::write(stick.join(&replaced), b"the only copy").expect("what the run left");

        let told = marks.collect_leftovers_blocking(&[]);
        assert_eq!(told, [format!("{}/{replaced}", uri(&stick))]);
        assert!(marks.collect_leftovers_blocking(&[]).is_empty(), "told once");
    }

    /// An item of an interrupted move whose folder is not there was not
    /// moved: its drive is not plugged in.
    ///
    /// parity: OPS-038
    #[test]
    fn items_on_an_absent_drive_are_still_to_move() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let uri = |name: &str| gio::File::for_path(temp.path().join(name)).uri().to_string();
        let uris = vec![uri("moved.txt"), uri("stick/photo.jpg")];

        let left = glib::MainContext::new()
            .block_on(items_to_resume(TransferMode::Move, uris))
            .expect("checked");

        assert_eq!(left, [uri("stick/photo.jpg")]);
    }

    /// An empty staging folder a killed run left is removed and not told
    /// about; one that holds something, one the journal covers, a user's
    /// folder and, while another copy runs, every one stay.
    ///
    /// parity: OPS-038
    #[test]
    fn only_empty_staging_folders_of_the_engine_are_removed_unsaid() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let marks = UnfinishedMarks::new(temp.path().join("marks"));
        let target = temp.path().join("target");
        let staging = |letter: &str| target.join(format!(".winspace-transfer-{}.part", letter.repeat(32)));
        let (empty, full, journalled) = (staging("a"), staging("b"), staging("c"));
        let users = target.join(".empty.part");
        for folder in [&empty, &full, &journalled, &users] {
            fs::create_dir_all(folder).expect("a folder");
        }
        fs::write(full.join("payload"), b"the only copy").expect("a staged file");
        let target_uri = gio::File::for_path(&target).uri().to_string();
        fs::create_dir_all(&marks.folder).expect("the marks");
        let crash = || fs::write(marks.folder.join("0123456789abcdef"), &target_uri).expect("a mark");
        let covered = [gio::File::for_path(&journalled)];

        let running = marks.mark(&["file:///elsewhere".to_owned()]).expect("a mark");
        crash();
        assert_eq!(marks.collect_leftovers_blocking(&covered).len(), 2);
        assert!(empty.is_dir(), "another copy may be about to fill it");
        drop(running);
        crash();
        let leftovers = marks.collect_leftovers_blocking(&covered);

        assert_eq!(leftovers, [gio::File::for_path(&full).uri().to_string()]);
        assert!(!empty.exists());
        assert_eq!(fs::read(full.join("payload")).expect("kept"), b"the only copy");
        assert!(journalled.is_dir() && users.is_dir());
    }

    /// An empty folder of the user that a rename left under its hidden name
    /// is told about and stays, also when a copy into the same folder was
    /// killed as well.
    ///
    /// parity: OPS-038, OPS-053
    #[test]
    fn an_empty_folder_left_by_a_rename_is_never_removed() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let marks = UnfinishedMarks::new(temp.path().join("marks"));
        let target = temp.path().join("target");
        let hidden = crate::transfer::rename_name().expect("a name");
        fs::create_dir_all(target.join(&hidden)).expect("the user's folder");
        fs::create_dir_all(&marks.folder).expect("the marks");
        let target_uri = gio::File::for_path(&target).uri().to_string();
        for _ in 0..2 {
            fs::write(marks.folder.join("0123"), &target_uri).expect("a mark");
            let told = marks.collect_leftovers_blocking(&[]);
            assert_eq!(
                told,
                [gio::File::for_path(target.join(&hidden)).uri().to_string()]
            );
            assert!(target.join(&hidden).is_dir());
        }
    }
}
