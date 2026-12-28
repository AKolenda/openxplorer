// SPDX-License-Identifier: AGPL-3.0-only
//! The desktop's recently used list, `$XDG_DATA_HOME/recently-used.xbel`,
//! which every GTK and KDE application shares, changed off the main thread.
//!
//! `GtkRecentManager` reads, rewrites and flushes the whole list on the main
//! thread for every change, and reads it once more each time anybody changed
//! it. [`RecentlyUsed`] leaves the same file behind (`GLib`'s
//! `GBookmarkFile`, as GTK uses) from one thread of its own:
//!
//! * Every change of this app is queued and applied in the order it was
//!   made, so recording a folder never undoes a "Clear" after it. What is
//!   recorded within [`GATHER`], GTK's own delay, is saved together; what
//!   the user takes off the list is saved at once.
//! * Each save starts from the file as it is then and replaces it only if
//!   nobody else did meanwhile, so what other programs add stays.
//! * A change leaves the queue once it is in the file. After a failed save
//!   (a full or read-only disk) it is tried again with the next change and
//!   when the app ends, and [`RecentlyUsed::folders`] counts it until then.

use std::collections::VecDeque;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use glib::{BookmarkFile, DateTime};

use crate::integration::FOLDER_CONTENT_TYPE;
use crate::private_storage::{parent_directory, replace_file_with, StorageError, WithPath};

/// The list's name in the user's data folder.
const FILE_NAME: &str = "recently-used.xbel";
/// The application a recorded item names.
const APPLICATION_NAME: &str = "OpenXplorer";
/// The most items the list keeps, as GTK's `MAX_LIST_SIZE`.
const MOST_ITEMS: usize = 1000;
/// How long recorded items are gathered before they are saved together, as
/// GTK gathers them.
const GATHER: Duration = Duration::from_millis(250);
/// How long a list that cannot be parsed is left alone before it is read
/// again, as another program may be in the middle of writing it.
const DAMAGED_WAIT: Duration = Duration::from_millis(250);
/// How often a save starts again because the file changed meanwhile. The
/// last attempt saves all the same, as GTK does each time.
const ATTEMPTS: usize = 5;
/// The most changes kept for a list that cannot be saved; the oldest
/// recorded items go first.
const MOST_PENDING: usize = MOST_ITEMS;
/// How recent a save must be for GTK's shutdown to have undone it.
const JUST_SAVED: Duration = Duration::from_secs(2);

/// What GTK's settings let the list keep (`gtk-recent-files-enabled` and
/// `gtk-recent-files-max-age`), which every save applies as GTK does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Whether anything is kept at all.
    pub enabled: bool,
    /// For how many days an item is kept; negative for ever, 0 for nothing.
    pub max_age_days: i32,
}

/// A change of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The item at `uri` was opened with the command line `exec`.
    Record {
        /// The item's address.
        uri: String,
        /// Its MIME type.
        mime_type: String,
        /// How this app opens it.
        exec: String,
    },
    /// Takes the item at this address off the list.
    Remove(String),
    /// Takes every item off the list.
    Clear,
    /// Takes the folders off the list; the files stay.
    ClearFolders,
    /// The item at `from` is now at `to`, and so is what was inside it.
    Rename {
        /// The old address.
        from: String,
        /// The new address.
        to: String,
    },
    /// Takes off what the [`Limits`] no longer allow.
    ApplyLimits,
}

impl Change {
    /// Whether the user took something off the list, which is saved at once.
    fn is_urgent(&self) -> bool {
        matches!(
            self,
            Self::Remove(_) | Self::Clear | Self::ClearFolders | Self::ApplyLimits
        )
    }
}

/// A folder of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFolder {
    /// The folder's address.
    pub uri: String,
    /// When it joined the list, in seconds since the Unix epoch.
    pub visited: i64,
    /// When it was last recorded, in seconds since the Unix epoch.
    pub modified: i64,
}

/// A change waiting to be saved.
#[derive(Debug, Clone)]
struct Queued {
    /// Counts up with every change.
    number: u64,
    change: Change,
    /// When it was made, which is what the list says, not when it is saved.
    at: DateTime,
    limits: Limits,
}

/// The changes not saved yet, and the thread that saves them.
#[derive(Debug, Default)]
struct Queue {
    pending: VecDeque<Queued>,
    last_number: u64,
    /// A thread is gathering or saving.
    is_saving: bool,
    /// Save now instead of gathering more.
    is_urgent: bool,
    /// The last save that changed the file: what it saved, when, and the
    /// file it left.
    saved: Option<(Vec<Queued>, Instant, Version)>,
    /// How often the file was replaced, for tests.
    #[cfg(test)]
    saves: usize,
}

impl Queue {
    /// Keeps at most [`MOST_PENDING`] changes: what was recorded first goes,
    /// never what the user took off the list.
    fn drop_oldest(&mut self) {
        let mut surplus = self.pending.len().saturating_sub(MOST_PENDING);
        self.pending.retain(|queued| {
            let goes = surplus > 0 && matches!(queued.change, Change::Record { .. });
            surplus -= usize::from(goes);
            !goes
        });
    }
}

/// The recently used list, shared by the threads that use it.
#[derive(Debug, Clone)]
pub struct RecentlyUsed {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    path: PathBuf,
    queue: Mutex<Queue>,
    /// Told when the queue became urgent and when saving ended.
    changed: Condvar,
}

impl RecentlyUsed {
    /// The user's list.
    pub fn for_user() -> Self {
        Self::at(Self::user_path())
    }

    /// Where the user's list is.
    pub fn user_path() -> PathBuf {
        glib::user_data_dir().join(FILE_NAME)
    }

    /// The list at `path`.
    pub fn at(path: PathBuf) -> Self {
        Self {
            shared: Arc::new(Shared {
                path,
                queue: Mutex::default(),
                changed: Condvar::new(),
            }),
        }
    }

    /// Queues `change`, made now, and returns at once.
    pub fn change(&self, change: Change, limits: Limits) {
        let Ok(at) = DateTime::now_utc() else {
            return;
        };
        let mut queue = self.shared.lock();
        queue.last_number += 1;
        queue.is_urgent |= change.is_urgent();
        let number = queue.last_number;
        queue.pending.push_back(Queued {
            number,
            change,
            at,
            limits,
        });
        if queue.is_saving {
            if queue.is_urgent {
                self.shared.changed.notify_all();
            }
            return;
        }
        let shared = Arc::clone(&self.shared);
        // Without a thread the change waits for the next one or for `flush`.
        queue.is_saving = thread::Builder::new()
            .name("ox-recent-list".into())
            .spawn(move || shared.save_pending())
            .is_ok();
    }

    /// Saves what is queued and returns once that was tried.
    pub fn flush(&self) {
        let mut queue = self.shared.lock();
        if queue.pending.is_empty() && !queue.is_saving {
            return;
        }
        queue.is_urgent = true;
        if queue.is_saving {
            self.shared.changed.notify_all();
            while queue.is_saving {
                queue = self.shared.wait(queue);
            }
        } else {
            queue.is_saving = true;
            drop(queue);
            self.shared.save_pending();
        }
    }

    /// [`flush`](Self::flush) once GTK has shut down. A `GtkRecentManager`
    /// that one of GTK's own file dialogs made then writes the list as it
    /// last read it, which may be from before the latest save; that save is
    /// made again when it did.
    pub fn flush_after_gtk(&self) {
        self.flush();
        let mut queue = self.shared.lock();
        let Some((changes, saved_at, version)) = queue.saved.take() else {
            return;
        };
        if saved_at.elapsed() > JUST_SAVED || Version::at(&self.shared.path) == Some(version) {
            return;
        }
        for queued in changes.into_iter().rev() {
            queue.pending.push_front(queued);
        }
        drop(queue);
        self.flush();
    }

    /// The folders of the list, the last to join it first, with every
    /// change made so far, saved or not. Reads the file, so it belongs on a
    /// worker thread. A list that cannot be read counts as empty.
    pub fn folders(&self) -> Vec<RecentFolder> {
        let list = self.shared.current();
        let mut folders: Vec<RecentFolder> = list
            .uris()
            .iter()
            .filter(|uri| is_folder(&list, uri))
            .filter_map(|uri| {
                Some(RecentFolder {
                    uri: uri.to_string(),
                    visited: list.visited_date_time(uri).ok()?.to_unix(),
                    modified: list.modified_date_time(uri).ok()?.to_unix(),
                })
            })
            .collect();
        folders.reverse();
        folders
    }

    /// Whether the list has the item at `uri`, with every change made so
    /// far. Reads the file, as [`folders`](Self::folders) does.
    pub fn contains(&self, uri: &str) -> bool {
        self.shared.current().has_item(uri)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner)
    }

    /// The list with every change made so far.
    fn current(&self) -> BookmarkFile {
        // The queue first: a change saved in between is applied twice, which
        // changes nothing, and never missed.
        let pending: Vec<Queued> = self.lock().pending.iter().cloned().collect();
        let mut list = match read(&self.path) {
            Ok((list, _)) => list,
            Err(_) => BookmarkFile::new(),
        };
        for queued in &pending {
            apply(&mut list, queued);
        }
        list
    }

    /// Saves the queued changes until none came since, then ends.
    fn save_pending(&self) {
        /// Ends the saving also after a panic, so nobody waits for ever.
        struct Ending<'a>(&'a Shared);
        impl Drop for Ending<'_> {
            fn drop(&mut self) {
                if thread::panicking() {
                    let mut queue = self.0.lock();
                    queue.pending.clear();
                    queue.is_saving = false;
                    self.0.changed.notify_all();
                }
            }
        }
        let _ending = Ending(self);
        loop {
            let changes = self.gather();
            let last = changes.last().map_or(0, |queued| queued.number);
            let saved = self.save(&changes);
            let mut queue = self.lock();
            match saved {
                Ok(version) => {
                    queue.pending.retain(|queued| queued.number > last);
                    if let Some(version) = version {
                        queue.saved = Some((changes, Instant::now(), version));
                        #[cfg(test)]
                        {
                            queue.saves += 1;
                        }
                    }
                }
                Err(error) => {
                    glib::g_warning!(
                        crate::LOG_DOMAIN,
                        "Could not save the recently used list: {error}"
                    );
                    queue.drop_oldest();
                }
            }
            if queue.last_number == last {
                queue.is_saving = false;
                queue.is_urgent = false;
                self.changed.notify_all();
                return;
            }
        }
    }

    /// The queued changes, once [`GATHER`] has passed or one is urgent.
    fn gather(&self) -> Vec<Queued> {
        let until = Instant::now() + GATHER;
        let mut queue = self.lock();
        while !queue.is_urgent {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            queue = self
                .changed
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        queue.is_urgent = false;
        queue.pending.iter().cloned().collect()
    }

    /// Applies `changes` to the file; returns the new file's version, or
    /// `None` when they changed nothing.
    fn save(&self, changes: &[Queued]) -> Result<Option<Version>, String> {
        let Some(limits) = changes.last().map(|queued| queued.limits) else {
            return Ok(None);
        };
        let applies_limits = changes.iter().any(|queued| queued.change == Change::ApplyLimits);
        for attempt in 1..=ATTEMPTS {
            let (mut list, version) = match read(&self.path) {
                Ok(read) => read,
                Err(ReadError::Damaged(_)) if attempt == 1 => {
                    thread::sleep(DAMAGED_WAIT);
                    continue;
                }
                // As GTK: a list nobody can read starts anew.
                Err(ReadError::Damaged(version)) => (BookmarkFile::new(), version),
                Err(ReadError::Unreadable(error)) => return Err(crate::system_error::describe_io(&error)),
            };
            let mut is_changed = false;
            for queued in changes {
                is_changed |= apply(&mut list, queued);
            }
            if is_changed || applies_limits {
                is_changed |= trim(&mut list, limits);
            }
            if !is_changed {
                return Ok(None);
            }
            let contents = list.to_data().map_err(|error| error.to_string())?;
            let may_replace = || attempt == ATTEMPTS || Version::at(&self.path) == version;
            let replaced = self.replace(&contents, may_replace);
            if let Some(version) = replaced.map_err(|error| error.to_string())? {
                return Ok(Some(version));
            }
        }
        Err("it keeps changing".to_owned())
    }

    /// Replaces the file with `contents`, mode 0600, unless `may_replace`
    /// says otherwise once they are on the disk; returns the new version if
    /// it did.
    fn replace(
        &self,
        contents: &[u8],
        may_replace: impl FnOnce() -> bool,
    ) -> Result<Option<Version>, StorageError> {
        create_folder_of(&self.path).with_path(&self.path)?;
        replace_file_with(&self.path, &format!("{FILE_NAME}."), contents, |written| {
            if !may_replace() {
                fs::remove_file(written).with_path(written)?;
                return Ok(None);
            }
            // The rename keeps the inode and the time of the contents.
            let version = Version::of(&fs::metadata(written).with_path(written)?);
            fs::rename(written, &self.path).with_path(&self.path)?;
            Ok(Some(version))
        })
    }
}

/// Creates the folder of the list at `path`, as GTK does before it watches
/// or writes the list.
///
/// # Errors
///
/// The error of creating it.
pub fn create_folder_of(path: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(parent_directory(path))
}

/// Tells one state of the file from another.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
}

impl Version {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        }
    }

    /// The version of the file at `path`, `None` when there is none.
    fn at(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|metadata| Self::of(&metadata))
    }
}

/// Why the list could not be read.
#[derive(Debug)]
enum ReadError {
    /// This version of it is not a list, or not one this user may read.
    Damaged(Option<Version>),
    /// The disk did not give it; what it holds must not be replaced.
    Unreadable(io::Error),
}

/// The list at `path`, empty when there is no file, with its version.
fn read(path: &Path) -> Result<(BookmarkFile, Option<Version>), ReadError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return match error.kind() {
                io::ErrorKind::NotFound => Ok((BookmarkFile::new(), None)),
                io::ErrorKind::PermissionDenied => Err(ReadError::Damaged(Version::at(path))),
                _ => Err(ReadError::Unreadable(error)),
            }
        }
    };
    let version = Version::of(&file.metadata().map_err(ReadError::Unreadable)?);
    let mut contents = Vec::new();
    file.read_to_end(&mut contents).map_err(ReadError::Unreadable)?;
    let mut list = BookmarkFile::new();
    match list.load_from_data(&contents) {
        Ok(()) => Ok((list, Some(version))),
        Err(_) => Err(ReadError::Damaged(Some(version))),
    }
}

/// Whether `list` has a folder at `uri`.
fn is_folder(list: &BookmarkFile, uri: &str) -> bool {
    list.mime_type(uri)
        .is_ok_and(|mime_type| mime_type == FOLDER_CONTENT_TYPE)
}

/// Makes the change `queued` to `list` as `GtkRecentManager` would have
/// when it was made; returns whether it changed anything.
fn apply(list: &mut BookmarkFile, queued: &Queued) -> bool {
    let at = &queued.at;
    match &queued.change {
        Change::Record { uri, mime_type, exec } => {
            let is_new = !list.has_item(uri);
            // Another program may have recorded it since.
            let modified = list.modified_date_time(uri).ok().filter(|modified| modified > at);
            list.set_mime_type(uri, mime_type);
            // -1 counts one more use.
            let counted = list.set_application_info(uri, APPLICATION_NAME, exec, -1, Some(at));
            list.set_is_private(uri, false);
            if is_new {
                list.set_added_date_time(uri, at);
                list.set_visited_date_time(uri, at);
            }
            list.set_modified_date_time(uri, modified.as_ref().unwrap_or(at));
            counted.is_ok()
        }
        Change::Remove(uri) => list.remove_item(uri).is_ok(),
        Change::Clear => {
            let had_items = list.size() > 0;
            *list = BookmarkFile::new();
            had_items
        }
        Change::ClearFolders => {
            let folders: Vec<_> = list
                .uris()
                .into_iter()
                .filter(|uri| is_folder(list, uri))
                .collect();
            for uri in &folders {
                // It was just listed, so it is there to remove.
                let _ = list.remove_item(uri);
            }
            !folders.is_empty()
        }
        Change::Rename { from, to } => {
            let mut is_changed = false;
            for uri in list.uris() {
                let Some(new) = renamed(&uri, from, to) else {
                    continue;
                };
                if list.move_item(&uri, Some(&new)).is_ok() {
                    list.set_modified_date_time(&new, at);
                    is_changed = true;
                }
            }
            is_changed
        }
        Change::ApplyLimits => false,
    }
}

/// The address of the item at `uri` after what was at `from` went to `to`,
/// when it was that item or inside it.
fn renamed(uri: &str, from: &str, to: &str) -> Option<String> {
    let rest = uri.strip_prefix(from.trim_end_matches('/'))?;
    if uri == from {
        return Some(to.to_owned());
    }
    rest.starts_with('/')
        .then(|| format!("{}{rest}", to.trim_end_matches('/')))
}

/// Takes off `list` what `limits` and [`MOST_ITEMS`] do not allow, as
/// `GtkRecentManager` does before each save: items recorded too long ago,
/// then the first of the file. Returns whether it took any.
fn trim(list: &mut BookmarkFile, limits: Limits) -> bool {
    if !limits.enabled || limits.max_age_days == 0 {
        let had_items = list.size() > 0;
        *list = BookmarkFile::new();
        return had_items;
    }
    let before = list.size();
    if let (true, Ok(now)) = (limits.max_age_days > 0, DateTime::now_utc()) {
        for uri in &list.uris() {
            let is_old = list
                .modified_date_time(uri)
                .is_ok_and(|modified| now.difference(&modified).as_days() > i64::from(limits.max_age_days));
            if is_old {
                let _ = list.remove_item(uri);
            }
        }
    }
    let uris = list.uris();
    for uri in uris.iter().take(uris.len().saturating_sub(MOST_ITEMS)) {
        let _ = list.remove_item(uri);
    }
    list.size() != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::permission_bits;

    const KEEP_ALL: Limits = Limits {
        enabled: true,
        max_age_days: -1,
    };

    /// A list in a new folder, with an item another program recorded.
    fn shared_list() -> (tempfile::TempDir, PathBuf, RecentlyUsed) {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join(FILE_NAME);
        add_as_another_program(&path, "file:///home/ana/Letter.odt");
        let list = RecentlyUsed::at(path.clone());
        (folder, path, list)
    }

    /// Records `uri` as another program does, which knows nothing of ours.
    fn add_as_another_program(path: &Path, uri: &str) {
        let mut list = BookmarkFile::new();
        let _ = list.load_from_file(path);
        list.set_mime_type(uri, "application/vnd.oasis.opendocument.text");
        list.add_group(uri, "Office");
        list.set_title(Some(uri), "A letter");
        list.add_application(uri, Some("Writer"), Some("writer %u"));
        list.to_file(path).expect("the folder is writable");
    }

    fn record(uri: &str) -> Change {
        Change::Record {
            uri: uri.to_owned(),
            mime_type: FOLDER_CONTENT_TYPE.to_owned(),
            exec: "openxplorer %u".to_owned(),
        }
    }

    /// The addresses in the file at `path`, in its order.
    fn saved_uris(path: &Path) -> Vec<String> {
        let mut list = BookmarkFile::new();
        list.load_from_file(path).expect("the file is a list");
        list.uris().iter().map(ToString::to_string).collect()
    }

    /// parity: OPEN-025
    #[test]
    fn folders_opened_together_are_saved_once_beside_what_others_recorded() {
        let (_folder, path, list) = shared_list();
        let asked_at = Instant::now();
        for number in 0..20 {
            list.change(record(&format!("file:///home/ana/Trip%20{number}")), KEEP_ALL);
        }
        assert!(asked_at.elapsed() < GATHER, "nothing waits for the disk");
        add_as_another_program(&path, "file:///home/ana/Late.odt");
        assert_eq!(list.folders().len(), 20, "counted before they are saved");
        assert_eq!(list.folders()[0].uri, "file:///home/ana/Trip%2019");

        list.flush();

        assert_eq!(list.shared.lock().saves, 1);
        let uris = saved_uris(&path);
        assert_eq!(uris.len(), 22);
        assert_eq!(
            uris[..2],
            ["file:///home/ana/Letter.odt", "file:///home/ana/Late.odt"]
        );
        assert_eq!(uris[2], "file:///home/ana/Trip%200");
        assert_eq!(permission_bits(&path), 0o600);
        let mut saved = BookmarkFile::new();
        saved.load_from_file(&path).unwrap();
        assert_eq!(saved.title(Some(&uris[0])).unwrap(), "A letter");
        assert_eq!(saved.groups(&uris[0]).unwrap(), ["Office"]);
        assert!(saved.has_application(&uris[0], "Writer").is_ok());
        assert_eq!(
            fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "no copy is left"
        );
    }

    /// Changes are saved in the order they were made, so what was recorded
    /// before a Clear stays gone and what came after it stays.
    ///
    /// parity: SAFE-022, SIDE-026
    #[test]
    fn a_folder_recorded_before_a_clear_never_comes_back() {
        let (_folder, path, list) = shared_list();
        list.change(record("file:///home/ana/Before"), KEEP_ALL);
        list.change(Change::ClearFolders, KEEP_ALL);
        list.flush();
        assert_eq!(saved_uris(&path), ["file:///home/ana/Letter.odt"], "files stay");

        list.change(record("file:///home/ana/Before"), KEEP_ALL);
        list.change(Change::Clear, KEEP_ALL);
        list.change(record("file:///home/ana/After"), KEEP_ALL);
        list.change(record("file:///home/ana/Gone"), KEEP_ALL);
        list.change(Change::Remove("file:///home/ana/Gone".to_owned()), KEEP_ALL);
        list.flush();
        assert_eq!(saved_uris(&path), ["file:///home/ana/After"]);
    }

    /// parity: HOME-036
    #[test]
    fn a_renamed_folder_takes_what_is_inside_along() {
        let (_folder, path, list) = shared_list();
        for uri in [
            "file:///srv/Plans",
            "file:///srv/Plans/May",
            "file:///srv/Plans%202",
        ] {
            list.change(record(uri), KEEP_ALL);
        }
        list.change(
            Change::Rename {
                from: "file:///srv/Plans".to_owned(),
                to: "file:///srv/Ideas".to_owned(),
            },
            KEEP_ALL,
        );
        list.flush();
        assert_eq!(
            saved_uris(&path)[1..],
            [
                "file:///srv/Ideas",
                "file:///srv/Ideas/May",
                "file:///srv/Plans%202"
            ]
        );
    }

    /// A list that cannot be saved now, as on a full disk, is saved with
    /// the next change; until then the changes count.
    #[test]
    fn a_failed_save_loses_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path().join("data");
        fs::write(&data, "in the way").unwrap();
        let path = data.join(FILE_NAME);
        let list = RecentlyUsed::at(path.clone());
        list.change(record("file:///home/ana/First"), KEEP_ALL);
        list.flush();
        assert_eq!(list.folders().len(), 1, "it is still listed");

        fs::remove_file(&data).unwrap();
        list.change(record("file:///home/ana/Second"), KEEP_ALL);
        list.flush();
        assert_eq!(
            saved_uris(&path),
            ["file:///home/ana/First", "file:///home/ana/Second"]
        );
        assert!(list.shared.lock().pending.is_empty());
    }

    /// A file that is no list starts anew, as with GTK; one the disk does
    /// not give is left alone.
    #[test]
    fn a_damaged_list_starts_anew_and_an_unreadable_one_is_left() {
        let (_folder, path, list) = shared_list();
        fs::write(&path, "<xbel><bookm").unwrap();
        list.change(record("file:///home/ana/Plans"), KEEP_ALL);
        list.flush();
        assert_eq!(saved_uris(&path), ["file:///home/ana/Plans"]);

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        list.change(record("file:///home/ana/More"), KEEP_ALL);
        list.flush();
        assert!(path.is_dir());
        assert_eq!(list.folders().len(), 1, "it waits for the file");
    }

    /// parity: SAFE-022
    #[test]
    fn a_save_keeps_a_thousand_items_and_what_the_desktop_allows() {
        let (_folder, path, list) = shared_list();
        for number in 0..MOST_ITEMS {
            list.change(record(&format!("file:///srv/{number}")), KEEP_ALL);
        }
        list.flush();
        let uris = saved_uris(&path);
        assert_eq!(uris.len(), MOST_ITEMS);
        assert_eq!(uris[0], "file:///srv/0", "the first of the file went");

        let mut old = BookmarkFile::new();
        old.load_from_file(&path).unwrap();
        old.set_modified_date_time(
            "file:///srv/7",
            &DateTime::now_utc().unwrap().add_days(-31).unwrap(),
        );
        old.to_file(&path).unwrap();
        let a_month = Limits {
            enabled: true,
            max_age_days: 30,
        };
        list.change(Change::ApplyLimits, a_month);
        list.flush();
        assert_eq!(saved_uris(&path).len(), MOST_ITEMS - 1);
        assert!(!list.contains("file:///srv/7"));

        let off = Limits {
            enabled: false,
            max_age_days: 30,
        };
        list.change(Change::ApplyLimits, off);
        list.flush();
        assert!(saved_uris(&path).is_empty());
    }

    /// What GTK's own manager writes over the latest save while it shuts
    /// down is put right.
    #[test]
    fn a_save_gtk_undid_while_shutting_down_is_made_again() {
        let (_folder, path, list) = shared_list();
        let before = fs::read(&path).unwrap();
        list.change(record("file:///home/ana/Plans"), KEEP_ALL);
        list.flush();
        fs::write(&path, before).unwrap();

        list.flush_after_gtk();

        assert!(saved_uris(&path).contains(&"file:///home/ana/Plans".to_owned()));
        assert_eq!(list.shared.lock().saves, 2);
        list.flush_after_gtk();
        assert_eq!(list.shared.lock().saves, 2, "nothing left to put right");
    }
}
