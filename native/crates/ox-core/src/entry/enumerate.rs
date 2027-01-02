// SPDX-License-Identifier: AGPL-3.0-only
//! Folder listing on a reader thread.
//!
//! Ports `enumerate_folder` in `v2.0.0:desktop/gio_backend.py`. GIO owns backend
//! enumeration (no per-row stat). A reader thread of its own reads the
//! folder with GIO's blocking enumerator and turns each `GFileInfo` into an
//! [`Entry`] there, so the GTK main loop only receives finished rows: with
//! 100,000 files, building the rows on the main loop took about half a
//! second of the interface thread's time. Rows arrive in batches: the first
//! one at once, so the top of a large folder shows quickly, and later ones
//! merged for a quarter of a second, so the view is not re-sorted for every
//! read.
//!
//! Unlike the Python backend, hidden items are listed too, with
//! [`Entry::is_hidden`] set: the view filters them, so toggling Show hidden
//! files does not read the folder again.

use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::future::poll_fn;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use futures_util::future::{select, Either};
use gio::prelude::*;

use super::away::{leading_away, Asked};
use super::local_rows::{LocalRows, ROWS_CHECKED};
use super::{entry_from_info, Entry, EntryError, ATTRIBUTES};

/// Rows in the first batch, shown before the rest of the folder is read.
const FIRST_BATCH_SIZE: usize = 64;
/// Rows the reader sends at a time after the first.
const LATER_BATCH_SIZE: usize = 512;
/// How long after its first rows a folder's further rows are still shown
/// together with them: less than a frame.
const READ_TOGETHER: Duration = Duration::from_millis(10);
/// How long later batches are merged before they are delivered.
const MERGE_WINDOW: Duration = Duration::from_millis(250);
/// How far below [`glib::Priority::HIGH_IDLE`] GTK draws
/// (`GDK_PRIORITY_REDRAW`).
const REDRAW_BELOW_HIGH_IDLE: i32 = 20;
/// A frame of a 60 Hz screen, and how many in a row without a quiet moment
/// between them tell that the main loop is not about to have one.
const FRAME: Duration = Duration::from_millis(16);
const BUSY_FRAMES: u32 = 6;

/// Lists the folder at `uri`, passing its rows to `on_batch` as they are
/// read.
///
/// Dropping the future cancels the listing: the reader's pending read is
/// cancelled and `on_batch` is not called again. If reading fails part-way,
/// the rows already delivered stay delivered and rows still being merged
/// are dropped.
///
/// The URI is passed to GIO as given, so virtual folders such as
/// `trash:///` can be listed. Validate addresses typed or pasted by the
/// user with the `location` module first, as the Python app does before
/// every listing.
///
/// # Errors
///
/// The GIO failure, sorted by [`EntryError`]. When it is
/// [`EntryError::NotMounted`], mount the location and list it again.
pub async fn enumerate_folder(uri: &str, on_batch: impl FnMut(Vec<Entry>)) -> Result<(), EntryError> {
    deliver(Reader::start(uri, None)?, VecDeque::new(), on_batch).await
}

/// Lists the folder at `uri` as [`enumerate_folder`] does, for a view that
/// builds a row for each item: rows read within [`READ_TOGETHER`] of the
/// first come together with them, so an everyday folder arrives whole.
///
/// # Errors
///
/// As [`enumerate_folder`].
pub async fn enumerate_folder_for_view(
    uri: &str,
    on_batch: impl FnMut(Vec<Entry>),
) -> Result<(), EntryError> {
    let reader = Reader::start(uri, None)?;
    let early = read_together(&reader).await;
    deliver(reader, early, on_batch).await
}

/// A live folder reader paused after at most one screenful. Dropping
/// the handle cancels pending I/O and wakes a paused worker.
#[derive(Debug)]
pub struct FolderPreload {
    reader: Reader,
    resume: mpsc::Sender<()>,
}

impl FolderPreload {
    /// Begin a speculative listing without mounting or prompting.
    ///
    /// # Errors
    ///
    /// The reader thread could not be started.
    pub fn start(uri: &str) -> Result<Self, EntryError> {
        let (resume, gate) = mpsc::channel();
        Ok(Self {
            reader: Reader::start(uri, Some(gate))?,
            resume,
        })
    }

    /// Waits for the first rows, or the end of a shorter folder: the
    /// location is then known to be a folder that may be read. The rows
    /// stay for [`Self::finish`].
    ///
    /// # Errors
    ///
    /// As [`enumerate_folder`], for a reader that failed before any row.
    pub async fn opened(&self) -> Result<(), EntryError> {
        self.reader.first().await
    }

    /// Take over the same enumeration when the folder opens.
    ///
    /// # Errors
    ///
    /// As [`enumerate_folder`].
    pub async fn finish(self, on_batch: impl FnMut(Vec<Entry>)) -> Result<(), EntryError> {
        // A short listing can already have ended.
        let _ = self.resume.send(());
        let early = read_together(&self.reader).await;
        deliver(self.reader, early, on_batch).await
    }
}

/// What `reader` reads until the folder ends or [`READ_TOGETHER`] after its
/// first rows, those rows in one: an everyday folder is read by then, and
/// its rows are sorted, built and drawn once, not the first of them and
/// then all of them.
async fn read_together(reader: &Reader) -> VecDeque<Read> {
    let mut rows = match reader.next().await {
        Read::Rows(rows) => rows,
        last => return VecDeque::from([last]),
    };
    let mut time_is_up = std::pin::pin!(glib::timeout_future(READ_TOGETHER));
    loop {
        let next = std::pin::pin!(reader.next());
        match select(next, time_is_up.as_mut()).await {
            Either::Left((Read::Rows(more), _)) => rows.extend(more),
            Either::Left((last, _)) => return VecDeque::from([Read::Rows(rows), last]),
            Either::Right(_) => return VecDeque::from([Read::Rows(rows)]),
        }
    }
}

/// Passes on what was read `early`, then what `reader` reads.
async fn deliver(
    reader: Reader,
    mut early: VecDeque<Read>,
    on_batch: impl FnMut(Vec<Entry>),
) -> Result<(), EntryError> {
    let mut batches = BatchCoalescer::new(on_batch);
    loop {
        let read = match early.pop_front() {
            Some(read) => read,
            None => reader.next().await,
        };
        match read {
            Read::Rows(rows) => {
                if batches.push(rows, Instant::now()) {
                    // Let the main loop draw the rows and handle input, or
                    // drop this listing, before the next batch.
                    yield_once().await;
                }
            }
            Read::End => {
                batches.finish();
                views_took_rows().await;
                return Ok(());
            }
            Read::Failed(error) => return Err(error),
        }
    }
}

/// Ends after the views have taken in the last rows: what runs at the end
/// of a listing (restoring the scroll position and the selection) needs the
/// rows laid out.
///
/// That is the main loop's next quiet moment, at low priority as closing
/// GIO's enumerator here used to be. A window that animates and takes longer
/// to draw a frame than the screen shows it never leaves one: GTK's next
/// frame is then always due, and comes first. A tab that is being listed
/// animates until its listing ends, so the listing did not end. After
/// [`BUSY_FRAMES`] frames without a quiet moment, during which the rows were
/// laid out as well, it ends all the same. Those are counted at the priority
/// GTK draws at: what is due at one priority runs in the same turn of the
/// main loop, so drawing cannot keep them waiting too.
async fn views_took_rows() {
    let redraw = glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + REDRAW_BELOW_HIGH_IDLE);
    let quiet = glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO);
    let busy = async {
        for _ in 0..BUSY_FRAMES {
            glib::timeout_future_with_priority(redraw, FRAME).await;
        }
    };
    select(quiet, std::pin::pin!(busy)).await;
}

/// How to keep the addresses of a listing, search and index under the
/// folder the user opened. Choose once per folder on the reader thread.
pub(crate) enum FolderSpelling<'a> {
    Smb {
        requested: &'a str,
        resolved: glib::GString,
    },
    Export(gio::File),
    Unchanged,
}

impl<'a> FolderSpelling<'a> {
    pub(crate) fn new(uri: &'a str, folder: &gio::File) -> Self {
        if crate::location::is_smb_location(uri) {
            let requested = uri.trim_end_matches('/');
            let resolved = folder.uri();
            if requested == resolved.trim_end_matches('/') {
                Self::Unchanged
            } else {
                Self::Smb { requested, resolved }
            }
        } else if uri.starts_with("file:") && folder.has_uri_scheme("smb") {
            // GVfs resolved a literal FUSE path to an SMB address. Keep
            // using its enumerator, but name the children by their paths.
            Self::Export(gio::Vfs::local().file_for_uri(uri))
        } else {
            Self::Unchanged
        }
    }

    pub(crate) fn apply(&self, row: &mut Entry, info: &gio::FileInfo) {
        match self {
            Self::Smb { requested, resolved } => {
                // GVfs can change the share's case, omit the default port
                // or escape the folder differently. Rebase only a direct
                // child of the enumerator's actual container. A shortcut
                // target elsewhere keeps its own address.
                let parent = resolved.trim_end_matches('/');
                let rebase = |uri: &mut String| {
                    if uri
                        .rsplit_once('/')
                        .is_some_and(|(folder, name)| folder == parent && !name.is_empty())
                    {
                        uri.replace_range(..parent.len(), requested);
                    }
                };
                rebase(&mut row.uri);
                if let Some(target) = row.target_uri.as_mut() {
                    rebase(target);
                }
            }
            Self::Export(folder) if info.has_attribute("standard::name") => {
                let name = info.name();
                if name.file_name() == Some(name.as_os_str()) {
                    let uri = folder.child(name).uri().to_string();
                    if row.target_uri.as_ref() == Some(&row.uri) {
                        row.target_uri = Some(uri.clone());
                    }
                    row.uri = uri;
                }
            }
            _ => {}
        }
    }
}

/// What the reader thread sends.
#[derive(Debug)]
enum Read {
    /// The next rows of the folder.
    Rows(Vec<Entry>),
    /// The whole folder is read.
    End,
    /// Reading failed; nothing follows.
    Failed(EntryError),
}

/// What the reader thread and the listing share.
#[derive(Debug, Default)]
struct Mailbox {
    /// Reads not yet taken, oldest first.
    reads: VecDeque<Read>,
    /// Woken when a read arrives.
    waker: Option<Waker>,
    /// The listing was dropped; the reader stops.
    abandoned: bool,
}

/// A reader thread listing one folder; dropping it stops the reader.
#[derive(Debug)]
struct Reader {
    mailbox: Arc<Mutex<Mailbox>>,
    cancellable: gio::Cancellable,
}

impl Reader {
    /// Starts reading the folder at `uri` on a thread of its own.
    fn start(uri: &str, gate: Option<mpsc::Receiver<()>>) -> Result<Self, EntryError> {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let cancellable = gio::Cancellable::new();
        let (shared, cancel, uri) = (Arc::clone(&mailbox), cancellable.clone(), uri.to_owned());
        std::thread::Builder::new()
            .name("ox-list-folder".into())
            .spawn(move || read_folder(&uri, &cancel, &shared, gate))
            .map_err(|error| EntryError::Failed(error.to_string()))?;
        Ok(Self { mailbox, cancellable })
    }

    /// The next read, once the reader has sent it.
    async fn next(&self) -> Read {
        poll_fn(|context| {
            let mut mailbox = lock(&self.mailbox);
            if let Some(read) = mailbox.reads.pop_front() {
                return Poll::Ready(read);
            }
            mailbox.waker = Some(context.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// Waits for a read without taking it; its failure, if it is one.
    async fn first(&self) -> Result<(), EntryError> {
        poll_fn(|context| {
            let mut mailbox = lock(&self.mailbox);
            match mailbox.reads.front() {
                Some(Read::Failed(error)) => Poll::Ready(Err(error.clone())),
                Some(Read::Rows(_) | Read::End) => Poll::Ready(Ok(())),
                None => {
                    mailbox.waker = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        lock(&self.mailbox).abandoned = true;
        self.cancellable.cancel();
    }
}

/// Returns to the main loop once, so what is waiting there runs first.
async fn yield_once() {
    let mut yielded = false;
    poll_fn(|context| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

/// The mailbox, also after a reader panicked while holding it.
fn lock(mailbox: &Mutex<Mailbox>) -> std::sync::MutexGuard<'_, Mailbox> {
    mailbox.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `read` to the listing; false once the listing was dropped.
fn send(mailbox: &Mutex<Mailbox>, read: Read) -> bool {
    let mut mailbox = lock(mailbox);
    if mailbox.abandoned {
        return false;
    }
    mailbox.reads.push_back(read);
    if let Some(waker) = mailbox.waker.take() {
        waker.wake();
    }
    true
}

/// Gives a shortcut's row ([`Entry::is_shortcut`]) its own size and time
/// of change, as Windows shows a `.lnk`'s, where the listing followed the
/// link to its target's. Read with `lstat` on the listing's worker
/// thread; a link that cannot be read keeps what the listing found. A
/// shortcut to a folder still opens as one.
pub(super) fn list_shortcuts_own_facts(row: &mut Entry, child: &gio::File) {
    if !row.is_shortcut() {
        return;
    }
    let Some(metadata) = child.path().and_then(|path| std::fs::symlink_metadata(path).ok()) else {
        return;
    };
    row.size = Some(metadata.len());
    // Signed, so a link dated 1970 or earlier keeps its date.
    row.modified = Some(std::os::unix::fs::MetadataExt::mtime(&metadata));
}

/// 仅在枚举 `recent:` 时附带请求 `recent::modified`，避免对普通目录增加属性查询开销。
fn listing_attributes(uri: &str) -> Cow<'static, str> {
    if crate::location::scheme(uri).as_deref() == Some("recent") {
        Cow::Owned(format!("{ATTRIBUTES},recent::modified"))
    } else {
        Cow::Borrowed(ATTRIBUTES)
    }
}

/// Reads the folder at `uri` into `mailbox`, the first
/// [`FIRST_BATCH_SIZE`] rows on their own, then [`LATER_BATCH_SIZE`] at a
/// time, until the end, a failure or the listing is dropped. The rest of a
/// folder on this computer is read by several threads ([`LocalRows`]). An
/// item there that cannot be read does not end the listing: GIO gives its
/// error in place of its row, so the items left are then read by name.
fn read_folder(
    uri: &str,
    cancellable: &gio::Cancellable,
    mailbox: &Mutex<Mailbox>,
    mut gate: Option<mpsc::Receiver<()>>,
) {
    let folder = gio::File::for_uri(uri);
    let attributes = listing_attributes(uri);
    let enumerator =
        match folder.enumerate_children(&attributes, gio::FileQueryInfoFlags::NONE, Some(cancellable)) {
            Ok(enumerator) => enumerator,
            Err(error) => {
                send(mailbox, Read::Failed(error.into()));
                return;
            }
        };
    let container = enumerator.container();
    let away = if container.is_native() {
        leading_away(&container)
    } else {
        Vec::new()
    };
    let apart: HashSet<OsString> = away.iter().map(|item| item.name.clone()).collect();
    let others = (!apart.is_empty()).then(|| LocalRows::one_by_one(&container, &apart));
    if let Some(others) = others.flatten() {
        // Nothing was read from it, so nothing can go wrong in closing it.
        let _ = enumerator.close(gio::Cancellable::NONE);
        let asked = Asked::about(uri, away);
        if let Some(last) = read_beside_shares(&container, others, &apart, asked, cancellable, mailbox, gate)
        {
            send(mailbox, last);
        }
        return;
    }
    let spelling = FolderSpelling::new(uri, &container);
    let mut batch_size = FIRST_BATCH_SIZE;
    // The names listed, where GIO's errors are about single items.
    let mut listed = container.is_native().then(HashSet::new);
    let mut rows = Vec::with_capacity(batch_size);
    let outcome = loop {
        match enumerator.next_file(Some(cancellable)) {
            Ok(Some(info)) => {
                let child = enumerator.child(&info);
                if let Some(listed) = &mut listed {
                    listed.insert(info.name().into_os_string());
                }
                let mut row = entry_from_info(&child, &info);
                super::info::read_colour_tags(&mut row, &child);
                list_shortcuts_own_facts(&mut row, &child);
                spelling.apply(&mut row, &info);
                rows.push(row);
                if rows.len() == batch_size {
                    let is_first = batch_size == FIRST_BATCH_SIZE;
                    let first_rows = (is_first && folder.is_native()).then(|| rows.clone());
                    if !send(mailbox, Read::Rows(std::mem::take(&mut rows))) {
                        break None;
                    }
                    if gate.take().is_some_and(|gate| gate.recv().is_err()) {
                        break None;
                    }
                    let local =
                        first_rows.and_then(|listed| LocalRows::open(&container, &listed, &HashSet::new()));
                    if let Some(local) = local {
                        break match local.read_all(cancellable, true, |rows| send(mailbox, Read::Rows(rows)))
                        {
                            Ok(()) => Some(Read::End),
                            Err(error) => Some(Read::Failed(error.into())),
                        };
                    }
                    batch_size = LATER_BATCH_SIZE;
                    rows = Vec::with_capacity(batch_size);
                }
            }
            Ok(None) => break Some(Read::End),
            Err(error) => {
                let is_cancelled = error.matches(gio::IOErrorEnum::Cancelled);
                let rest = listed.take().filter(|_| !is_cancelled).and_then(|listed| {
                    Some((LocalRows::one_by_one(&container, &listed)?, !listed.is_empty()))
                });
                let Some((rest, any_listed)) = rest else {
                    break Some(Read::Failed(error.into()));
                };
                if !rows.is_empty() {
                    if !send(mailbox, Read::Rows(std::mem::take(&mut rows))) {
                        break None;
                    }
                    if gate.take().is_some_and(|gate| gate.recv().is_err()) {
                        break None;
                    }
                }
                break match rest.read_all(cancellable, any_listed, |rows| send(mailbox, Read::Rows(rows))) {
                    Ok(()) => Some(Read::End),
                    Err(error) => Some(Read::Failed(error.into())),
                };
            }
        }
    };
    // Closing only releases the enumerator; it cannot change what was read.
    let _ = enumerator.close(gio::Cancellable::NONE);
    if let Some(last) = outcome {
        if matches!(last, Read::End) && !rows.is_empty() && !send(mailbox, Read::Rows(rows)) {
            return;
        }
        send(mailbox, last);
    }
}

/// Reads `folder`, which holds items that lead to shares, the ones `asked`
/// about and named in `apart`: the `others` as [`read_folder`] does, though
/// by name, as GIO's enumerator cannot leave an item out, and last those, as
/// their shares answer. What ends the listing; `None` once it was dropped.
fn read_beside_shares(
    folder: &gio::File,
    mut others: LocalRows,
    apart: &HashSet<OsString>,
    asked: Asked,
    cancellable: &gio::Cancellable,
    mailbox: &Mutex<Mailbox>,
    gate: Option<mpsc::Receiver<()>>,
) -> Option<Read> {
    let listed = match others.read_first(ROWS_CHECKED, cancellable) {
        Ok(listed) => listed,
        Err(error) => return Some(Read::Failed(error.into())),
    };
    if !listed.is_empty() {
        if !send(mailbox, Read::Rows(listed.clone())) {
            return None;
        }
        gate.is_none_or(|gate| gate.recv().is_ok()).then_some(())?;
    }
    if !others.is_empty() {
        let rest = LocalRows::open(folder, &listed, apart).unwrap_or(others);
        if let Err(error) = rest.read_all(cancellable, true, |rows| send(mailbox, Read::Rows(rows))) {
            return Some(Read::Failed(error.into()));
        }
    }
    asked.rows(|mut rows| {
        for row in &mut rows {
            list_shortcuts_own_facts(row, &gio::File::for_uri(&row.uri));
        }
        send(mailbox, Read::Rows(rows))
    });
    Some(Read::End)
}

/// How many times as long as delivering a batch took the listing waits
/// before the next one: the main loop then spends at most about a quarter
/// of its time taking in rows.
const DELIVERY_SPACING: u32 = 3;

/// Delivers the first rows at once and merges later ones for
/// [`MERGE_WINDOW`], or for [`DELIVERY_SPACING`] times as long as the last
/// delivery took when that is longer, so a large folder shows quickly but
/// is not re-sorted for every read. Taking in a batch costs the views a
/// pass over every item listed so far, so with 100,000 items the spacing
/// keeps the window answering between batches.
struct BatchCoalescer<F> {
    deliver: F,
    pending: Vec<Entry>,
    last_delivery: Option<Instant>,
    window: Duration,
}

impl<F: FnMut(Vec<Entry>)> BatchCoalescer<F> {
    fn new(deliver: F) -> Self {
        Self {
            deliver,
            pending: Vec::new(),
            last_delivery: None,
            window: MERGE_WINDOW,
        }
    }

    /// Adds rows read at `now`, delivering everything pending when this is
    /// the first batch or the merge window has passed. Returns whether it
    /// delivered.
    fn push(&mut self, rows: Vec<Entry>, now: Instant) -> bool {
        self.pending.extend(rows);
        let window_has_passed = self
            .last_delivery
            .is_none_or(|last| now.duration_since(last) >= self.window);
        if window_has_passed {
            let started = Instant::now();
            (self.deliver)(std::mem::take(&mut self.pending));
            self.window = MERGE_WINDOW.max(started.elapsed() * DELIVERY_SPACING);
            self.last_delivery = Some(now);
        }
        window_has_passed
    }

    /// Delivers what is still pending at the end of the folder.
    fn finish(mut self) {
        if !self.pending.is_empty() {
            (self.deliver)(self.pending);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::rc::Rc;

    use super::*;
    use crate::entry::test_support::entry_for_uri;

    /// A row `GVfs` names under the share's mounted spelling takes the
    /// spelling the folder was opened with; other rows are left alone.
    ///
    /// parity: NET-041
    #[test]
    fn rows_of_a_share_keep_the_folders_spelling() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Directory);
        info.set_display_name("Plans");
        let mut row = entry_for_uri("smb://harbornas.local/projects/Plans", &info);
        let mount = gio::File::for_uri("smb://harbornas.local/projects");
        let spelling = FolderSpelling::new("smb://harbornas.local/Projects/", &mount);
        spelling.apply(&mut row, &info);
        assert_eq!(row.uri, "smb://harbornas.local/Projects/Plans");

        let mut elsewhere = entry_for_uri("smb://harbornas.local/projectsold/Plans", &info);
        spelling.apply(&mut elsewhere, &info);
        assert_eq!(elsewhere.uri, "smb://harbornas.local/projectsold/Plans");

        let mut local = entry_for_uri("file:///tmp/a/B", &info);
        FolderSpelling::new("file:///tmp/A", &gio::File::for_uri("file:///tmp/A")).apply(&mut local, &info);
        assert_eq!(local.uri, "file:///tmp/a/B");
    }

    /// A shortcut's Size and Date modified are its own, as Windows shows a
    /// `.lnk`'s (checked in a Windows 11 VM): a link to a large, old file
    /// or to a folder lists the link's few bytes and its own time. A link
    /// named for a type keeps its target's facts, as a file does.
    ///
    /// parity: VIEW-074
    #[test]
    fn a_shortcut_lists_its_own_size_and_date() {
        let folder = tempfile::tempdir().expect("temporary folder");
        let video = folder.path().join("Harbor Clip.mp4");
        fs::write(&video, vec![0_u8; 300_000]).expect("fixture file");
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(&video)
            .and_then(|file| file.set_modified(old))
            .expect("an old time");
        fs::create_dir(folder.path().join("Projects")).expect("fixture folder");
        std::os::unix::fs::symlink(&video, folder.path().join("Harbor Clip - Shortcut")).expect("link");
        std::os::unix::fs::symlink(
            folder.path().join("Projects"),
            folder.path().join("Projects - Shortcut"),
        )
        .expect("link");
        std::os::unix::fs::symlink(&video, folder.path().join("clip.mp4")).expect("link");

        let rows = std::cell::RefCell::new(Vec::new());
        glib::MainContext::new()
            .block_on(enumerate_folder(&folder_uri(&folder), |batch| {
                rows.borrow_mut().extend(batch);
            }))
            .expect("listed");
        let rows = rows.into_inner();
        let row = |name: &str| rows.iter().find(|row| row.name == name).expect("listed").clone();

        let link_size = |name: &str| {
            fs::symlink_metadata(folder.path().join(name))
                .expect("a link")
                .len()
        };
        let video_link = row("Harbor Clip - Shortcut");
        assert_eq!(video_link.size, Some(link_size("Harbor Clip - Shortcut")));
        assert!(video_link.modified > Some(1_000_000_000), "the link's own time");
        let folder_link = row("Projects - Shortcut");
        assert!(folder_link.is_dir, "it still opens as a folder");
        assert_eq!(folder_link.size, Some(link_size("Projects - Shortcut")));
        assert_eq!(
            row("clip.mp4").size,
            Some(300_000),
            "a link named for a type is a file"
        );
    }

    /// [`FIRST_BATCH_SIZE`] as a row count.
    fn first_batch_len() -> usize {
        FIRST_BATCH_SIZE
    }

    /// A temporary folder holding `count` small files.
    fn folder_with_files(count: usize) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("temporary folder");
        for index in 0..count {
            fs::write(folder.path().join(format!("file {index}.txt")), b"x").expect("fixture file");
        }
        folder
    }

    fn folder_uri(folder: &tempfile::TempDir) -> String {
        gio::File::for_path(folder.path()).uri().into()
    }

    /// Lists `folder` on `context`, and has `ended` set once it is listed.
    fn list_on(context: &glib::MainContext, folder: &tempfile::TempDir) -> Rc<Cell<bool>> {
        let (uri, ended) = (folder_uri(folder), Rc::new(Cell::new(false)));
        let done = Rc::clone(&ended);
        context.spawn_local(async move {
            enumerate_folder(&uri, |_| {}).await.expect("the folder lists");
            done.set(true);
        });
        ended
    }

    /// GTK's drawing priority, without GTK.
    fn redraw_priority() -> glib::Priority {
        glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + REDRAW_BELOW_HIGH_IDLE)
    }

    /// While something animates and each frame takes longer than the screen
    /// shows it, the next frame is always due and the main loop has no quiet
    /// moment. The listing ends all the same: the tab animates until it does.
    ///
    /// parity: PERF-002
    #[test]
    fn a_listing_ends_while_the_next_frame_is_always_due() {
        /// Many times the frames the listing waits for.
        const MOST_FRAMES: u32 = 200;
        let folder = folder_with_files(3);
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let frames = Rc::new(Cell::new(0));
                let drawn = Rc::clone(&frames);
                let draw = context.spawn_local_with_priority(redraw_priority(), async move {
                    loop {
                        std::thread::sleep(FRAME + Duration::from_millis(4));
                        drawn.set(drawn.get() + 1);
                        yield_once().await;
                    }
                });
                let ended = list_on(&context, &folder);
                while !ended.get() && frames.get() < MOST_FRAMES {
                    context.iteration(true);
                }
                draw.abort();
                assert!(ended.get(), "still listing after {MOST_FRAMES} frames");
            })
            .expect("the test owns its main context");
    }

    /// One long frame, such as the first of a huge folder, is not an
    /// animation: what waits for the main loop still runs before the
    /// listing ends.
    ///
    /// parity: PERF-002
    #[test]
    fn a_listing_ends_after_the_work_that_waited_for_a_long_frame() {
        let folder = folder_with_files(3);
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let waited = Rc::new(Cell::new(false));
                let waited_at_the_end = Rc::new(Cell::new(None));
                let (uri, at_the_end) = (folder_uri(&folder), Rc::clone(&waited_at_the_end));
                let views = context.clone();
                context.spawn_local(async move {
                    let on_batch = |_| {
                        views.spawn_local_with_priority(redraw_priority(), async {
                            std::thread::sleep(FRAME * (BUSY_FRAMES + 4));
                        });
                        let waited = Rc::clone(&waited);
                        views.spawn_local_with_priority(glib::Priority::DEFAULT_IDLE, async move {
                            waited.set(true);
                        });
                    };
                    enumerate_folder(&uri, on_batch).await.expect("the folder lists");
                    at_the_end.set(Some(waited.get()));
                });
                while waited_at_the_end.get().is_none() {
                    context.iteration(true);
                }
                assert_eq!(waited_at_the_end.get(), Some(true), "the waiting work ran first");
            })
            .expect("the test owns its main context");
    }

    /// `count` rows without metadata; the coalescer only counts them.
    fn placeholder_rows(count: usize) -> Vec<Entry> {
        let info = gio::FileInfo::new();
        (0..count)
            .map(|index| entry_for_uri(&format!("file:///tmp/{index}"), &info))
            .collect()
    }

    /// parity: PERF-002
    #[test]
    fn the_top_of_a_large_folder_arrives_first() {
        let folder = folder_with_files(first_batch_len() + 10);
        let uri = folder_uri(&folder);
        let mut batch_sizes = Vec::new();
        let listing = enumerate_folder(&uri, |batch| batch_sizes.push(batch.len()));
        glib::MainContext::new()
            .block_on(listing)
            .expect("the folder lists");
        assert_eq!(batch_sizes.first(), Some(&first_batch_len()));
        assert_eq!(batch_sizes.iter().sum::<usize>(), first_batch_len() + 10);
    }

    /// A preload tells a folder, before its rows are taken, from a file and
    /// from nothing.
    #[test]
    fn a_preload_knows_whether_it_opened_a_folder() {
        let folder = folder_with_files(1);
        let uri = folder_uri(&folder);
        let context = glib::MainContext::new();
        let opened = |uri: &str| {
            let preload = FolderPreload::start(uri).expect("reader");
            (context.block_on(preload.opened()), preload)
        };
        let (answer, preload) = opened(&uri);
        assert_eq!(answer, Ok(()));
        let mut rows = 0;
        context
            .block_on(preload.finish(|batch| rows += batch.len()))
            .expect("listed");
        assert_eq!(rows, 1, "the rows were kept");
        let (file, _) = opened(&format!("{uri}/file%200.txt"));
        assert!(matches!(file, Err(EntryError::NotDirectory(_))), "{file:?}");
        let (missing, _) = opened(&format!("{uri}/missing"));
        assert!(matches!(missing, Err(EntryError::NotFound(_))), "{missing:?}");
    }

    /// parity: PERF-002
    #[test]
    fn a_preload_resumes_with_the_rest_of_the_same_listing() {
        let folder = folder_with_files(first_batch_len() + 10);
        let uri = folder_uri(&folder);
        let preload = FolderPreload::start(&uri).expect("reader");
        let mut names = Vec::new();
        let context = glib::MainContext::new();
        context.block_on(async {
            let first = preload.reader.next().await;
            let Read::Rows(rows) = &first else {
                panic!("expected first rows")
            };
            assert_eq!(rows.len(), first_batch_len());
            let mut mailbox = lock(&preload.reader.mailbox);
            assert!(mailbox.reads.is_empty());
            mailbox.reads.push_front(first);
        });
        context
            .block_on(preload.finish(|batch| names.extend(batch.into_iter().map(|row| row.name))))
            .expect("the folder lists");
        assert_eq!(names.len(), first_batch_len() + 10);
        names.sort();
        names.dedup();
        assert_eq!(names.len(), first_batch_len() + 10);
    }

    /// Lists `uri` on `context` until the first rows arrive, then drops the
    /// listing and keeps the loop running long enough for a listing that
    /// kept going to read and deliver the remaining rows.
    fn drop_listing_after_first_batch(context: &glib::MainContext, uri: String, delivered: &Rc<Cell<usize>>) {
        let counter = Rc::clone(delivered);
        let count_rows = move |batch: Vec<Entry>| counter.set(counter.get() + batch.len());
        let listing = context.spawn_local(async move { enumerate_folder(&uri, count_rows).await });
        while delivered.get() == 0 {
            context.iteration(true);
        }
        listing.abort();
        context.block_on(glib::timeout_future(Duration::from_millis(200)));
    }

    /// The rows are built on the reader thread, so a large folder costs
    /// the main loop only the rows it receives.
    ///
    /// parity: PERF-003
    #[test]
    fn rows_are_built_off_the_listing_thread() {
        let folder = folder_with_files(1500);
        let uri = folder_uri(&folder);
        let built_here = || super::super::info::ROWS_BUILT_HERE.with(std::cell::Cell::get);
        let before = built_here();
        let mut listed = 0;
        let listing = enumerate_folder(&uri, |batch| listed += batch.len());
        glib::MainContext::new()
            .block_on(listing)
            .expect("the folder lists");
        assert_eq!(listed, 1500);
        assert_eq!(built_here(), before, "no row was built on this thread");
    }

    /// parity: NAV-016
    #[test]
    fn dropping_the_listing_stops_delivery() {
        let folder = folder_with_files(first_batch_len() + 10);
        let uri = folder_uri(&folder);
        let delivered = Rc::new(Cell::new(0));
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| drop_listing_after_first_batch(&context, uri, &delivered))
            .expect("the test owns its main context");
        assert_eq!(delivered.get(), first_batch_len());
    }

    /// parity: PERF-002
    #[test]
    fn later_batches_are_merged_until_the_window_has_passed() {
        let start = Instant::now();
        let mut delivered = Vec::new();
        let mut batches = BatchCoalescer::new(|batch: Vec<Entry>| delivered.push(batch.len()));
        batches.push(placeholder_rows(3), start);
        batches.push(placeholder_rows(2), start + MERGE_WINDOW / 2);
        batches.push(placeholder_rows(4), start + MERGE_WINDOW);
        batches.push(placeholder_rows(1), start + MERGE_WINDOW);
        batches.finish();
        assert_eq!(delivered, [3, 6, 1]);
    }

    /// A batch the views took long to take in spaces the next one out,
    /// so the main loop is mostly free while a large folder is listed.
    ///
    /// parity: PERF-002
    #[test]
    fn a_slow_delivery_spaces_out_the_next_one() {
        let start = Instant::now();
        let mut delivered = Vec::new();
        let mut batches = BatchCoalescer::new(|batch: Vec<Entry>| {
            if delivered.is_empty() {
                std::thread::sleep(Duration::from_millis(150));
            }
            delivered.push(batch.len());
        });
        batches.push(placeholder_rows(3), start);
        batches.push(
            placeholder_rows(2),
            start + MERGE_WINDOW + Duration::from_millis(10),
        );
        batches.push(placeholder_rows(4), start + Duration::from_millis(460));
        batches.finish();
        assert_eq!(
            delivered,
            [3, 6],
            "the second batch waited 450 ms, three times the first's 150 ms"
        );
    }

    #[test]
    fn nothing_is_delivered_for_an_empty_folder() {
        let mut deliveries = 0;
        BatchCoalescer::new(|_: Vec<Entry>| deliveries += 1).finish();
        assert_eq!(deliveries, 0);
    }
}
