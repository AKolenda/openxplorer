// SPDX-License-Identifier: AGPL-3.0-only
//! Watching a folder for changes without blocking the interface.
//!
//! Ports `watch` and the directory monitor with its 350 ms debounce in
//! `v2.0.0:desktop/winspace.py`. Creating a monitor can block: for a phone, a
//! camera or a network share, `GVfs` answers the request over D-Bus, and a
//! busy backend (an MTP copy in another tab) can take seconds. The Python
//! app therefore creates monitors off the GTK thread, and so does this
//! module.
//!
//! Each [`Watch`] has a monitor thread with a main context of its own. The
//! monitor is created, runs and is dropped on that thread, so it never
//! crosses threads. Its events reach the main context as plain watch ids;
//! the main thread keeps each watch's callback in `SUBSCRIBERS`. Dropping
//! the `Watch` cancels a creation still in progress and ends the thread.
//!
//! A folder on a mounted share (NFS, CIFS, sshfs) gets no monitor of GIO's:
//! a share that stops answering would hold the lock every other monitor of
//! the app needs. [`share_watch`] watches it on its own.
//!
//! A location that cannot be watched (a backend without monitors, such
//! as an SMB share through `GVfs`) is reported (VIEW-056): the watch then
//! lists the folder again every so often instead ([`Watch::when_unwatched`]),
//! and says so, so the window can tell the user changes are not live.
//!
//! The same goes for a folder the system has no inotify watch left for
//! ([`watch_room`]). GIO does not say so, but it keeps asking for one every
//! few seconds, and reports the folder as just created once it has it: from
//! its first event on, the folder is watched after all.
//!
//! A folder whose drive or share is unmounted under it (a USB stick pulled
//! out, a share disconnected by another program) cannot be listed again
//! from the monitor's events: the monitor ends with that event. The watch
//! reports it apart ([`Watch::when_gone`]), so the window can say the
//! folder is no longer there instead of keeping the old rows.
//!
//! A folder that keeps changing (a build, a sync, a large paste) never
//! settles. While its owner shows it ([`Watch::while_changing`]) it is
//! reported all the same, a second after the first change that waits. What
//! each report costs is measured ([`Watch::work`]), and the folder then
//! rests several times as long, so a huge folder or a slow drive is listed
//! less often, never without a pause.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::share_watch::{self, ShareEvent};
use ox_core::{watch_room, LOG_DOMAIN};

/// Quiet time before a burst of change notifications triggers a refresh.
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(350);

/// Quiet time before the first change after a while triggers one: a single
/// new, renamed or deleted file shows without waiting out a burst.
const FIRST_CHANGE_DEBOUNCE: Duration = Duration::from_millis(100);

/// How long after a refresh the changes count as one burst with those
/// before it.
const BURST_GAP: Duration = Duration::from_secs(2);

/// The longest a change waits for others to settle, in a folder its owner
/// follows while it changes.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// How many times as long as the work of its reports takes the folder rests
/// after each, while it keeps changing: a fifth of the time goes into work.
const REST_PER_WORK: u32 = 4;

/// Hands out watch ids; an id is never reused in one process.
static NEXT_WATCH_ID: AtomicU64 = AtomicU64::new(0);

/// Identifies a live [`Watch`] across threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct WatchId(u64);

impl WatchId {
    /// An id no other watch of this process has had.
    fn next() -> Self {
        Self(NEXT_WATCH_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// The change callback of one watch and its pending debounce timer.
struct Subscriber {
    /// The folder watched.
    uri: String,
    on_change: Rc<dyn Fn()>,
    /// Runs `on_change` once the changes have been quiet for
    /// [`Subscriber::quiet_time`], or have waited long enough; restarted
    /// by every change.
    debounce_timer: Option<glib::SourceId>,
    /// When `on_change` last ran, and whether the folder is on this
    /// computer, which is listed again quickly.
    refreshed: Option<Instant>,
    is_local: bool,
    /// The first and the last change not reported yet.
    waiting: Option<(Instant, Instant)>,
    /// Whether the folder is reported while it keeps changing.
    follows_changes: Option<Rc<dyn Fn() -> bool>>,
    /// Whether nothing may be reported now ([`Watch::wait_while`]).
    must_wait: Option<Rc<dyn Fn() -> bool>>,
    /// What the work of the reports takes.
    pace: Pace,
    /// Set once the folder turned out not to be watchable.
    unwatched: Rc<Cell<bool>>,
    /// What to do then: how often to list the folder again, and whom to
    /// tell, also when it is watched after all.
    fallback: Option<(Duration, Rc<dyn Fn()>)>,
    /// Lists the folder again while it cannot be watched.
    fallback_timer: Option<glib::SourceId>,
    /// Told once the folder's drive or share was unmounted.
    on_gone: Option<Rc<dyn Fn()>>,
}

impl Subscriber {
    /// How long the folder must stay as it is before it is listed again:
    /// a moment for the first change of a folder on this computer, longer
    /// while changes keep coming.
    fn quiet_time(&self) -> Duration {
        let in_burst = self
            .refreshed
            .is_some_and(|refreshed| refreshed.elapsed() < BURST_GAP);
        if self.is_local && !in_burst {
            FIRST_CHANGE_DEBOUNCE
        } else {
            CHANGE_DEBOUNCE
        }
    }
}

/// What a piece of [`Work`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    /// Lists the watched folder.
    Listing,
    /// Reads more about it, such as its Git status.
    Details,
}

/// How much work the reports of a folder cause, and how long it rests.
#[derive(Debug, Default)]
struct Pace {
    /// How many pieces of work run, how many of them are listings, and
    /// since when any work does.
    running: u32,
    listings: u32,
    since: Option<Instant>,
    /// How long all of the last work took.
    took: Duration,
    /// How long the last listing took, and when it ended.
    listing: Duration,
    listed: Option<Instant>,
    /// The work that runs shows a report, not a folder just opened or F5.
    follows_report: bool,
    /// When the folder has rested from the work of the last report.
    rested: Option<Instant>,
}

impl Pace {
    fn begin(&mut self, task: Task, now: Instant) {
        self.running += 1;
        self.listings += u32::from(task == Task::Listing);
        self.since.get_or_insert(now);
    }

    /// Ends one piece of work, which ran since `began`; the folder rests
    /// once all of it ended. The shorter of the last two times decides for
    /// how long, so that a moment in which the disk was busy counts once,
    /// not several times over.
    fn end(&mut self, task: Task, began: Instant, now: Instant) {
        self.running = self.running.saturating_sub(1);
        if task == Task::Listing {
            self.listings = self.listings.saturating_sub(1);
            self.listing = now.saturating_duration_since(began);
            self.listed = Some(now);
        }
        if self.running > 0 {
            return;
        }
        let since = self.since.take().unwrap_or(now);
        let took = now.saturating_duration_since(since);
        let before = std::mem::replace(&mut self.took, took);
        if std::mem::take(&mut self.follows_report) {
            self.rested = Some(now + took.max(took.min(before) * REST_PER_WORK));
        }
    }

    /// Whether the folder was reported so lately that it still rests.
    fn is_resting(&self, now: Instant) -> bool {
        self.follows_report || self.rested.is_some_and(|rested| now < rested)
    }

    /// When changes that waited until `due`, and still go on, may be
    /// reported; `None` while work runs.
    fn rested_after(&self, due: Instant) -> Option<Instant> {
        (self.running == 0).then(|| self.rested.map_or(due, |rested| rested.max(due)))
    }

    /// When changes of which the last came at `last` count as settled,
    /// `quiet` later. A folder that rests must stay quiet for as long as
    /// its listing took, up to [`BURST_GAP`], and is left alone that long
    /// after it: a large one is never listed without a pause. `None` while
    /// it is listed.
    fn settled_after(&self, last: Instant, quiet: Duration, now: Instant) -> Option<Instant> {
        if !self.is_resting(now) {
            return Some(last + quiet);
        }
        if self.listings > 0 {
            return None;
        }
        let settled = last + quiet.max(self.listing.min(BURST_GAP));
        Some(
            self.listed
                .map_or(settled, |listed| settled.max(listed + self.listing)),
        )
    }
}

thread_local! {
    /// The callbacks of the live watches, on the main thread. A monitor
    /// thread cannot hold them (they are not `Send`), so it sends only the
    /// watch id and the callback is looked up here.
    static SUBSCRIBERS: RefCell<HashMap<WatchId, Subscriber>> = RefCell::new(HashMap::new());
}

/// True for the monitor events that can change what the folder lists.
fn changes_listing(event: gio::FileMonitorEvent) -> bool {
    matches!(
        event,
        gio::FileMonitorEvent::Created
            | gio::FileMonitorEvent::Deleted
            | gio::FileMonitorEvent::MovedIn
            | gio::FileMonitorEvent::MovedOut
            | gio::FileMonitorEvent::Renamed
            | gio::FileMonitorEvent::ChangesDoneHint
            | gio::FileMonitorEvent::AttributeChanged
    )
}

/// True for the monitor event that says the watched folder's drive or
/// share was unmounted. GIO sends it for the watched folder itself, and
/// no other event follows it.
fn unmounts_folder(event: gio::FileMonitorEvent) -> bool {
    event == gio::FileMonitorEvent::Unmounted
}

/// On the main thread: the drive or share of watch `id`'s folder was
/// unmounted. Pending changes no longer matter; the owner is told at once.
fn folder_gone(id: WatchId) {
    let on_gone = SUBSCRIBERS.with_borrow_mut(|subscribers| {
        let subscriber = subscribers.get_mut(&id)?;
        if let Some(timer) = subscriber.debounce_timer.take() {
            timer.remove();
        }
        subscriber.waiting = None;
        subscriber.on_gone.clone()
    });
    if let Some(on_gone) = on_gone {
        on_gone();
    }
}

/// Reports the folder of watch `id` unmounted, as the monitor thread
/// does, for tests that cannot unmount a drive.
#[cfg(test)]
pub(crate) fn report_gone(id: WatchId) {
    folder_gone(id);
}

/// On the main thread: a watched folder changed. Restarts the debounce
/// timer, so a burst of changes refreshes once. A watch dropped after its
/// monitor thread sent the change is no longer registered and is skipped.
fn folder_changed(id: WatchId) {
    let now = Instant::now();
    SUBSCRIBERS.with_borrow_mut(|subscribers| {
        if let Some(subscriber) = subscribers.get_mut(&id) {
            let first = subscriber.waiting.map_or(now, |(first, _)| first);
            subscriber.waiting = Some((first, now));
        }
    });
    schedule_report(id, now);
}

/// When the changes of watch `id` that wait are to be reported; `None`
/// when none wait, or when that is decided once the work running ends.
fn report_due(id: WatchId, now: Instant) -> Option<Instant> {
    let (follows_changes, must_wait) = SUBSCRIBERS.with_borrow(|subscribers| {
        let subscriber = subscribers.get(&id)?;
        subscriber.waiting?;
        Some((subscriber.follows_changes.clone(), subscriber.must_wait.clone()))
    })?;
    // The owner looks at its own state, so nothing is borrowed here.
    if must_wait.is_some_and(|must_wait| must_wait()) {
        // Asked again then.
        return Some(now + CHANGE_DEBOUNCE);
    }
    let follows_changes = follows_changes.is_some_and(|follows| follows());
    SUBSCRIBERS.with_borrow(|subscribers| {
        let subscriber = subscribers.get(&id)?;
        let (first, last) = subscriber.waiting?;
        let settled = subscriber.pace.settled_after(last, subscriber.quiet_time(), now);
        let at_latest = follows_changes
            .then(|| subscriber.pace.rested_after(first + LONGEST_WAIT))
            .flatten();
        settled.into_iter().chain(at_latest).min()
    })
}

/// Has the changes of watch `id` that wait reported when they are due.
fn schedule_report(id: WatchId, now: Instant) {
    let timer = report_due(id, now).map(|due| {
        // Timers count whole milliseconds; a little late, not early.
        let wait = due.saturating_duration_since(now) + Duration::from_micros(999);
        glib::timeout_add_local_once(wait, move || debounce_elapsed(id))
    });
    let previous_timer = SUBSCRIBERS.with_borrow_mut(|subscribers| {
        let subscriber = subscribers.get_mut(&id)?;
        std::mem::replace(&mut subscriber.debounce_timer, timer)
    });
    if let Some(previous_timer) = previous_timer {
        previous_timer.remove();
    }
}

/// On the main thread: the changes are due, unless the work that started
/// or ended since says otherwise. The callback runs outside the registry
/// borrow, because it may start or stop watches.
fn debounce_elapsed(id: WatchId) {
    let now = Instant::now();
    SUBSCRIBERS.with_borrow_mut(|subscribers| {
        if let Some(subscriber) = subscribers.get_mut(&id) {
            // The timer has fired; removing it again would be a GLib error.
            subscriber.debounce_timer = None;
        }
    });
    if report_due(id, now).is_none_or(|due| due > now) {
        schedule_report(id, now);
        return;
    }
    let on_change = SUBSCRIBERS.with_borrow_mut(|subscribers| {
        let subscriber = subscribers.get_mut(&id)?;
        subscriber.waiting = None;
        subscriber.refreshed = Some(now);
        subscriber.pace.follows_report = true;
        Some(Rc::clone(&subscriber.on_change))
    });
    // Counts until all the work the report starts has begun: some of it
    // may end at once, and a tab may leave the change for later.
    let _work = Work::begin(id, Task::Details);
    if let Some(on_change) = on_change {
        on_change();
    }
}

/// Work that showing a watched folder's changes takes, such as listing it
/// or asking Git about it: running until dropped, however it ends.
#[derive(Debug)]
pub(crate) struct Work {
    id: WatchId,
    task: Task,
    began: Instant,
    /// It counts on the main thread, as the [`Watch`] it is of.
    _main_thread_only: PhantomData<Rc<()>>,
}

impl Work {
    fn begin(id: WatchId, task: Task) -> Self {
        let began = Instant::now();
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            if let Some(subscriber) = subscribers.get_mut(&id) {
                subscriber.pace.begin(task, began);
            }
        });
        Self {
            id,
            task,
            began,
            _main_thread_only: PhantomData,
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let now = Instant::now();
        let waits = SUBSCRIBERS.with_borrow_mut(|subscribers| {
            let subscriber = subscribers.get_mut(&self.id)?;
            subscriber.pace.end(self.task, self.began, now);
            subscriber.waiting
        });
        if waits.is_some() {
            // A tab lets go of a listing in the middle of changing, when
            // its watch cannot ask it anything.
            let id = self.id;
            glib::timeout_add_local_once(Duration::ZERO, move || schedule_report(id, Instant::now()));
        }
    }
}

/// On the main thread: the folder of watch `id` cannot be watched. From
/// now on it is listed again every fallback interval, and the watch's
/// owner hears of it.
fn monitor_failed(id: WatchId) {
    let notify = SUBSCRIBERS.with_borrow_mut(|subscribers| {
        let subscriber = subscribers.get_mut(&id)?;
        subscriber.unwatched.set(true);
        let (interval, on_unwatched) = subscriber.fallback.clone()?;
        let on_change = Rc::clone(&subscriber.on_change);
        let timer = glib::timeout_add_local(interval, move || {
            on_change();
            glib::ControlFlow::Continue
        });
        if let Some(previous) = subscriber.fallback_timer.replace(timer) {
            previous.remove();
        }
        Some(on_unwatched)
    });
    if let Some(on_unwatched) = notify {
        on_unwatched();
    }
}

/// On the main thread: the folder of watch `id` is watched. If it could not
/// be before, it is no longer listed every fallback interval, and the
/// watch's owner hears of it.
fn monitor_works(id: WatchId) {
    let notify = SUBSCRIBERS.with_borrow_mut(|subscribers| {
        let subscriber = subscribers.get_mut(&id)?;
        if !subscriber.unwatched.replace(false) {
            return None;
        }
        if let Some(timer) = subscriber.fallback_timer.take() {
            timer.remove();
        }
        let (_, on_unwatched) = subscriber.fallback.as_ref()?;
        Some(Rc::clone(on_unwatched))
    });
    if let Some(on_change_of_watch) = notify {
        on_change_of_watch();
    }
}

/// Watches one folder for changes. Dropping it stops watching.
///
/// A watch lives on the main thread: dropping it removes its callback
/// from that thread's `SUBSCRIBERS` and its debounce timer from that
/// thread's main context. It is therefore neither `Send` nor `Sync`.
#[derive(Debug)]
pub(crate) struct Watch {
    uri: String,
    id: WatchId,
    /// Cancelled when the watch is dropped, which ends the monitor thread.
    stop: gio::Cancellable,
    /// The monitor thread's own main context.
    monitor_context: glib::MainContext,
    /// Ends the watch of a folder on a share.
    share_stop: Arc<share_watch::Stop>,
    /// Set once the folder turned out not to be watchable.
    unwatched: Rc<Cell<bool>>,
    /// Main-thread-only rule: this `Rc` marker keeps the compiler from
    /// letting a watch move to, or be dropped on, another thread, where
    /// its callback would stay registered and keep running.
    _main_thread_only: PhantomData<Rc<()>>,
}

impl Watch {
    /// The folder being watched.
    pub(crate) fn uri(&self) -> &str {
        &self.uri
    }

    /// Whether changes to the folder are seen as they happen: false once
    /// it turned out it cannot be watched.
    pub(crate) fn is_live(&self) -> bool {
        !self.unwatched.get()
    }

    /// Should the folder turn out not to be watchable, lists it again every
    /// `interval` and calls `on_unwatched`; at once if that is known
    /// already. Calls it again should the folder be watched after all
    /// ([`Self::is_live`]).
    pub(crate) fn when_unwatched(&self, interval: Duration, on_unwatched: impl Fn() + 'static) {
        let known = SUBSCRIBERS.with_borrow_mut(|subscribers| {
            let subscriber = subscribers.get_mut(&self.id)?;
            subscriber.fallback = Some((interval, Rc::new(on_unwatched)));
            Some(subscriber.unwatched.get())
        });
        if known == Some(true) {
            monitor_failed(self.id);
        }
    }

    /// Calls `on_gone` when the drive or share holding the folder is
    /// unmounted while it is watched.
    pub(crate) fn when_gone(&self, on_gone: impl Fn() + 'static) {
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            if let Some(subscriber) = subscribers.get_mut(&self.id) {
                subscriber.on_gone = Some(Rc::new(on_gone));
            }
        });
    }

    /// Has the folder reported while it keeps changing too, as long as
    /// `is_shown` says somebody sees it; else, as without this, only once
    /// its changes settle.
    pub(crate) fn while_changing(&self, is_shown: impl Fn() -> bool + 'static) {
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            if let Some(subscriber) = subscribers.get_mut(&self.id) {
                subscriber.follows_changes = Some(Rc::new(is_shown));
            }
        });
    }

    /// Reports no change as long as `must_wait` says so; what changed until
    /// then is reported a moment after.
    pub(crate) fn wait_while(&self, must_wait: impl Fn() -> bool + 'static) {
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            if let Some(subscriber) = subscribers.get_mut(&self.id) {
                subscriber.must_wait = Some(Rc::new(must_wait));
            }
        });
    }

    /// Counts work that showing the folder's changes takes, until the
    /// returned value is dropped: the longer it takes, the longer a folder
    /// that keeps changing rests after it.
    pub(crate) fn work(&self, task: Task) -> Work {
        Work::begin(self.id, task)
    }

    /// Tells watches apart, for tests that a watch was kept.
    #[cfg(test)]
    pub(crate) fn id(&self) -> WatchId {
        self.id
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Cancelling interrupts a monitor still being created; the wakeup
        // ends the monitor thread's wait for events.
        self.stop.cancel();
        self.monitor_context.wakeup();
        self.share_stop.stop();
        let subscriber = SUBSCRIBERS.with_borrow_mut(|subscribers| subscribers.remove(&self.id));
        let timers = subscriber.map(|subscriber| [subscriber.debounce_timer, subscriber.fallback_timer]);
        for timer in timers.into_iter().flatten().flatten() {
            timer.remove();
        }
    }
}

/// What a monitor thread needs; everything here may cross threads.
struct MonitorThread {
    uri: String,
    id: WatchId,
    stop: gio::Cancellable,
    share_stop: Arc<share_watch::Stop>,
    /// The thread's own context, which the monitor reports on.
    monitor_context: glib::MainContext,
    /// The GTK thread's context, which runs [`folder_changed`].
    main_context: glib::MainContext,
}

impl MonitorThread {
    /// Monitors until the watch is dropped. A location that cannot be
    /// monitored ends the thread at once; F5 still refreshes it.
    fn run(self) {
        let monitor_context = self.monitor_context.clone();
        // A monitor reports on the thread-default context of the thread that
        // creates it, so this thread's own context must be the default.
        // Only this thread iterates it, so acquiring it should not fail; if
        // it does, the folder is not watched and F5 still refreshes it.
        let watched = monitor_context.with_thread_default(|| self.monitor_until_stopped());
        if let Err(error) = watched {
            glib::g_warning!(LOG_DOMAIN, "Could not watch {} for changes: {error}", self.uri);
        }
    }

    /// Creates the monitor and forwards its changes to the GTK thread
    /// until the watch is dropped.
    fn monitor_until_stopped(&self) {
        let mut folder = gio::File::for_uri(&self.uri);
        // Only a path of the kernel's: GVfs watches its own over D-Bus.
        if let Some(path) = folder.is_native().then(|| folder.path()).flatten() {
            match local_folder(&path) {
                Some(real) => folder = gio::File::for_path(real),
                None => return self.follow_share(&path),
            }
            if self.stop.is_cancelled() {
                return;
            }
        }
        let flags = gio::FileMonitorFlags::WATCH_MOVES;
        let id = self.id;
        // Asked before GIO asks, and ended after: a folder just opened is
        // not to wait for it.
        let path = folder.is_native().then(|| folder.path()).flatten();
        let answer = path.as_deref().map(watch_room::ask_for_one);
        let Ok(monitor) = folder.monitor_directory(flags, Some(&self.stop)) else {
            if !self.stop.is_cancelled() {
                self.main_context.invoke(move || monitor_failed(id));
            }
            return;
        };
        let is_refused = answer.is_some_and(|answer| answer.is_refused);
        #[cfg(test)]
        let is_refused = is_refused || path.is_some() && *tests::PRETENDED_REFUSAL.lock().unwrap() == path;
        let is_refused = Cell::new(is_refused);
        if is_refused.get() {
            self.main_context.invoke(move || monitor_failed(id));
        }
        let main_context = self.main_context.clone();
        monitor.connect_changed(move |_, _, _, event| {
            if is_refused.replace(false) {
                main_context.invoke(move || monitor_works(id));
            }
            if unmounts_folder(event) {
                main_context.invoke(move || folder_gone(id));
            } else if changes_listing(event) {
                main_context.invoke(move || folder_changed(id));
            }
        });
        while !self.stop.is_cancelled() {
            self.monitor_context.iteration(true);
        }
        monitor.cancel();
    }

    /// Forwards the changes of the folder at `path`, which is on a share.
    fn follow_share(&self, path: &Path) {
        let id = self.id;
        share_watch::follow(path, &self.share_stop, |event| {
            self.main_context.invoke(move || match event {
                ShareEvent::Changed => {
                    monitor_works(id);
                    folder_changed(id);
                }
                ShareEvent::Unmounted => folder_gone(id),
                ShareEvent::Unwatched => monitor_failed(id),
            });
        });
    }
}

/// Has a watched folder listed again once a share answers that was silent
/// while the folder holding an item of it was listed.
fn hear_answers() {
    static HEARS: std::sync::Once = std::sync::Once::new();
    HEARS.call_once(|| {
        ox_core::entry::when_answered(|folder| {
            glib::MainContext::default().invoke(move || folder_answered(&folder));
        });
    });
}

/// On the main thread: the row of an item of the folder at `uri`, listed
/// without its share's answer, is known now.
fn folder_answered(uri: &str) {
    let watches: Vec<WatchId> = SUBSCRIBERS.with_borrow(|subscribers| {
        let of_folder = subscribers.iter().filter(|(_, subscriber)| subscriber.uri == uri);
        of_folder.map(|(id, _)| *id).collect()
    });
    watches.into_iter().for_each(folder_changed);
}

/// The folder at `path` without links if it is on this computer.
fn local_folder(path: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if tests::PRETENDED_SHARE.lock().unwrap().as_deref() == Some(path) {
        return None;
    }
    share_watch::local_folder(path)
}

/// Calls `on_change` on the main thread after changes in `uri` settle.
///
/// The monitor is created on a thread of its own. Until it exists, and for
/// locations that cannot be monitored at all, changes are not seen.
pub(crate) fn watch_folder(uri: &str, on_change: impl Fn() + 'static) -> Watch {
    let id = WatchId::next();
    let unwatched = Rc::new(Cell::new(false));
    let subscriber = Subscriber {
        uri: uri.to_owned(),
        on_change: Rc::new(on_change),
        debounce_timer: None,
        refreshed: None,
        is_local: uri.starts_with("file:"),
        waiting: None,
        follows_changes: None,
        must_wait: None,
        pace: Pace::default(),
        unwatched: Rc::clone(&unwatched),
        fallback: None,
        fallback_timer: None,
        on_gone: None,
    };
    SUBSCRIBERS.with_borrow_mut(|subscribers| subscribers.insert(id, subscriber));
    hear_answers();
    let watch = Watch {
        uri: uri.to_owned(),
        id,
        stop: gio::Cancellable::new(),
        monitor_context: glib::MainContext::new(),
        share_stop: Arc::default(),
        unwatched,
        _main_thread_only: PhantomData,
    };
    let thread = MonitorThread {
        uri: watch.uri.clone(),
        id,
        stop: watch.stop.clone(),
        share_stop: Arc::clone(&watch.share_stop),
        monitor_context: watch.monitor_context.clone(),
        main_context: glib::MainContext::default(),
    };
    let spawned = std::thread::Builder::new()
        .name("folder-watch".to_owned())
        .spawn(move || thread.run());
    if let Err(error) = spawned {
        glib::g_warning!(LOG_DOMAIN, "Could not watch {uri} for changes: {error}");
        glib::MainContext::default().invoke_local(move || monitor_failed(id));
    }
    watch
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::sync::Mutex;

    use ox_core::location::file_uri;

    use super::*;
    use crate::test_support::harness::{wait_for, wait_until};

    /// A folder taken for one on a share: a test cannot mount one.
    pub(super) static PRETENDED_SHARE: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// A folder taken for one the system refuses a watch for, which GIO
    /// then gets later: a test cannot use up the system's watches.
    pub(super) static PRETENDED_REFUSAL: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// The inotify queues of this process that watch `folder`.
    fn queues_watching(folder: &Path) -> HashSet<OsString> {
        let inode = fs::metadata(folder).expect("the folder is there").ino();
        let watched = format!(" ino:{inode:x} ");
        fs::read_dir("/proc/self/fdinfo")
            .expect("Linux lists a process's descriptors")
            .filter_map(Result::ok)
            .filter(|descriptor| {
                let facts = fs::read_to_string(descriptor.path()).unwrap_or_default();
                facts
                    .lines()
                    .any(|line| line.starts_with("inotify ") && line.contains(&watched))
            })
            .map(|descriptor| descriptor.file_name())
            .collect()
    }

    /// GIO adds a folder to its one queue under a lock that every monitor
    /// of the process needs, and waits there for a share that stopped
    /// answering. So a folder on a share is watched on its own, and is
    /// watched all the same.
    ///
    /// parity: VIEW-055
    #[gtk::test]
    fn a_folder_on_a_share_shares_no_queue_with_a_local_one() {
        let local = tempfile::tempdir().expect("a folder");
        let share = tempfile::tempdir().expect("a folder");
        *PRETENDED_SHARE.lock().unwrap() = Some(share.path().to_owned());
        let changes = [Rc::new(Cell::new(0)), Rc::new(Cell::new(0))];
        let watch = |folder: &Path, changes: &Rc<Cell<i32>>| {
            let counter = Rc::clone(changes);
            watch_folder(&file_uri(folder), move || counter.set(counter.get() + 1))
        };
        let local_watch = watch(local.path(), &changes[0]);
        let share_watch = watch(share.path(), &changes[1]);
        wait_until("both watches", || {
            !queues_watching(local.path()).is_empty() && !queues_watching(share.path()).is_empty()
        });

        let (local_queues, share_queues) = (queues_watching(local.path()), queues_watching(share.path()));

        assert!(
            local_queues.is_disjoint(&share_queues),
            "{local_queues:?} {share_queues:?}"
        );
        assert!(local_watch.is_live() && share_watch.is_live());
        fs::write(share.path().join("Plan.txt"), "1").expect("a file on the share");
        wait_until("the share's change", || changes[1].get() == 1);
        assert_eq!(changes[0].get(), 0);
        drop(share_watch);
        wait_until("the share's queue to go", || {
            queues_watching(share.path()).is_empty()
        });
        *PRETENDED_SHARE.lock().unwrap() = None;
    }

    /// The answer of a share that was silent when a folder was listed has
    /// every view of that folder list it again, and no other.
    ///
    /// parity: VIEW-055
    #[gtk::test]
    fn an_answer_refreshes_the_folder_it_is_for() {
        let folders = [(); 2].map(|()| tempfile::tempdir().expect("a folder"));
        let changes = [(); 3].map(|()| Rc::new(Cell::new(0)));
        let watch = |folder: &tempfile::TempDir, changes: &Rc<Cell<i32>>| {
            let counter = Rc::clone(changes);
            watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1))
        };
        let _watches = [
            watch(&folders[0], &changes[0]),
            watch(&folders[0], &changes[1]),
            watch(&folders[1], &changes[2]),
        ];

        folder_answered(&file_uri(folders[0].path()));

        wait_until("both views of the folder", || {
            changes[0].get() == 1 && changes[1].get() == 1
        });
        assert_eq!(changes[2].get(), 0);
    }

    /// The ids of this process's monitor threads that are running now.
    fn monitor_threads() -> HashSet<OsString> {
        let tasks = fs::read_dir("/proc/self/task").expect("Linux lists a process's threads");
        tasks
            .filter_map(Result::ok)
            .filter(|task| {
                fs::read_to_string(task.path().join("comm")).is_ok_and(|name| name.trim() == "folder-watch")
            })
            .map(|task| task.file_name())
            .collect()
    }

    #[test]
    fn only_changes_to_the_listing_trigger_a_refresh() {
        assert!(changes_listing(gio::FileMonitorEvent::Created));
        assert!(changes_listing(gio::FileMonitorEvent::MovedOut));
        assert!(!changes_listing(gio::FileMonitorEvent::PreUnmount));
        assert!(!changes_listing(gio::FileMonitorEvent::Unmounted));
    }

    #[test]
    fn only_an_unmount_says_the_folder_is_gone() {
        assert!(unmounts_folder(gio::FileMonitorEvent::Unmounted));
        assert!(!unmounts_folder(gio::FileMonitorEvent::PreUnmount));
        assert!(!unmounts_folder(gio::FileMonitorEvent::Deleted));
    }

    /// An unmount is reported at once, and drops a change still waiting
    /// for its debounce.
    #[gtk::test]
    fn an_unmount_is_reported_at_once_instead_of_pending_changes() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let changes = Rc::new(Cell::new(0));
        let counter = Rc::clone(&changes);
        let watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        let gone = Rc::new(Cell::new(false));
        let report = Rc::clone(&gone);
        watch.when_gone(move || report.set(true));

        folder_changed(watch.id());
        report_gone(watch.id());

        assert!(gone.get(), "the unmount is reported without waiting");
        wait_for(CHANGE_DEBOUNCE * 2);
        assert_eq!(changes.get(), 0, "the pending change was dropped");
    }

    /// parity: PERF-003
    #[gtk::test]
    fn a_watch_monitors_on_a_thread_of_its_own_until_dropped() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        // A thread of an earlier test may still be ending.
        let before = monitor_threads();
        let own = || monitor_threads().difference(&before).next().cloned();
        let watch = watch_folder(&file_uri(folder.path()), || {});
        wait_until("the monitor thread", || own().is_some());
        drop(watch);
        wait_until("the monitor thread to end", || own().is_none());
    }

    /// A folder that cannot be watched says so and is listed again every
    /// fallback interval.
    ///
    /// parity: VIEW-056
    #[gtk::test]
    fn an_unwatchable_folder_is_reported_and_checked_again() {
        let changes = Rc::new(Cell::new(0));
        let counter = Rc::clone(&changes);
        let watch = watch_folder("smb://example.invalid/share", move || {
            counter.set(counter.get() + 1);
        });
        let reported = Rc::new(Cell::new(false));
        let report = Rc::clone(&reported);
        watch.when_unwatched(Duration::from_millis(50), move || report.set(true));

        wait_until("the report", || reported.get());
        assert!(!watch.is_live());
        wait_until("a fallback listing", || changes.get() > 0);
    }

    /// GIO says nothing when the system refuses it a watch, and the folder
    /// would never be updated. It is reported and listed on a timer, until
    /// GIO gets its watch after all and sends its first event.
    ///
    /// parity: VIEW-056
    #[gtk::test]
    fn a_refused_folder_is_checked_on_a_timer_until_it_is_watched_after_all() {
        let folder = tempfile::tempdir().expect("a folder");
        *PRETENDED_REFUSAL.lock().unwrap() = Some(folder.path().canonicalize().expect("a path"));
        let changes = Rc::new(Cell::new(0));
        let counter = Rc::clone(&changes);
        let watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        let told = Rc::new(Cell::new(0));
        let report = Rc::clone(&told);
        watch.when_unwatched(Duration::from_millis(50), move || report.set(report.get() + 1));

        wait_until("the report", || told.get() == 1);
        assert!(!watch.is_live());
        wait_until("the timed listings", || changes.get() >= 2);

        wait_until("GIO's own watch", || !queues_watching(folder.path()).is_empty());
        fs::write(folder.path().join("Plan.txt"), "1").expect("a file");
        wait_until("the watch to be live", || told.get() == 2);
        assert!(watch.is_live());
        wait_for(CHANGE_DEBOUNCE * 2);
        let listed = changes.get();
        wait_for(Duration::from_millis(300));
        assert_eq!(changes.get(), listed, "no longer listed on a timer");
        *PRETENDED_REFUSAL.lock().unwrap() = None;
    }

    /// A folder whose changes never settle is reported all the same, while
    /// it is shown: the test writes until that happens.
    ///
    /// parity: VIEW-055
    #[gtk::test]
    fn a_folder_that_keeps_changing_is_reported_while_it_changes() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let reports = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reports);
        let watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        watch.while_changing(|| true);
        let written = Rc::new(Cell::new(0));
        let writes = Rc::clone(&written);
        let path = folder.path().to_owned();
        let writer = glib::timeout_add_local(Duration::from_millis(20), move || {
            writes.set(writes.get() + 1);
            fs::write(path.join(format!("{}.o", writes.get())), b"").expect("fixture file");
            glib::ControlFlow::Continue
        });
        wait_until("a report while the folder changes", || reports.get() > 0);
        writer.remove();
    }

    /// Makes `watch` hold changes seen `first` and `last` after `start`,
    /// and says how long after `start` they are reported.
    fn due(watch: &Watch, start: Instant, first: u64, last: u64) -> Option<Duration> {
        let at = |millis| start + Duration::from_millis(millis);
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            let subscriber = subscribers.get_mut(&watch.id()).expect("the watch");
            subscriber.waiting = Some((at(first), at(last)));
        });
        report_due(watch.id(), at(last)).map(|due| due - start)
    }

    /// parity: VIEW-055
    #[gtk::test]
    fn only_a_folder_that_is_shown_is_reported_before_its_changes_settle() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let watch = watch_folder(&file_uri(folder.path()), || {});
        let is_shown = Rc::new(Cell::new(true));
        let shown = Rc::clone(&is_shown);
        let start = Instant::now();
        let settled = Some(Duration::from_millis(980) + FIRST_CHANGE_DEBOUNCE);
        assert_eq!(due(&watch, start, 0, 980), settled, "nobody follows the changes");

        watch.while_changing(move || shown.get());
        assert_eq!(due(&watch, start, 0, 980), Some(LONGEST_WAIT));
        assert_eq!(
            due(&watch, start, 0, 0),
            Some(FIRST_CHANGE_DEBOUNCE),
            "a single change waits no longer than without that"
        );
        is_shown.set(false);
        assert_eq!(due(&watch, start, 0, 980), settled, "a tab in the background");
    }

    /// Changes seen while the owner has the reports wait are reported once
    /// it does not any more, also when no other change comes.
    ///
    /// parity: VIEW-055
    #[gtk::test]
    fn changes_wait_while_the_owner_says_so() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let reports = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reports);
        let watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        watch.while_changing(|| true);
        let waits = Rc::new(Cell::new(true));
        let must_wait = Rc::clone(&waits);
        watch.wait_while(move || must_wait.get());

        folder_changed(watch.id());
        wait_for(CHANGE_DEBOUNCE * 3);
        assert_eq!(reports.get(), 0);
        waits.set(false);
        wait_until("the report", || reports.get() == 1);
    }

    /// Work lets the reports wait while it runs, even when it is dropped
    /// while the watch's owner cannot be asked, and changes that waited
    /// for it are reported after it.
    ///
    /// parity: PERF-006
    #[gtk::test]
    fn changes_wait_for_the_work_of_the_last_report() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let reports = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reports);
        let watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        let state = Rc::new(RefCell::new(()));
        let asked = Rc::clone(&state);
        watch.while_changing(move || {
            drop(asked.borrow());
            true
        });
        let start = Instant::now();
        let listing = watch.work(Task::Listing);
        let reading = watch.work(Task::Details);
        let settled = Some(Duration::from_millis(980) + FIRST_CHANGE_DEBOUNCE);
        assert_eq!(due(&watch, start, 0, 980), settled, "a folder being opened");
        SUBSCRIBERS.with_borrow_mut(|subscribers| {
            let subscriber = subscribers.get_mut(&watch.id()).expect("the watch");
            subscriber.pace.follows_report = true;
        });
        assert_eq!(due(&watch, start, 0, 980), None, "the last report is listed");
        drop(listing);
        assert_eq!(
            due(&watch, start, 0, 980),
            settled,
            "more is read, which a change that settles does not wait for"
        );
        let changing = state.borrow_mut();
        drop(reading);
        drop(changing);
        wait_until("the report", || reports.get() == 1);
    }

    /// The folder rests after the work of a report also when some of that
    /// work ends before the rest begins, as where no folder is expanded.
    ///
    /// parity: PERF-006
    #[gtk::test]
    fn all_work_a_report_starts_counts() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let watch = Rc::new(RefCell::new(None::<Watch>));
        let listing = Rc::new(RefCell::new(None));
        let (own, started) = (Rc::clone(&watch), Rc::clone(&listing));
        watch.replace(Some(watch_folder(&file_uri(folder.path()), move || {
            let own = own.borrow();
            let own = own.as_ref().expect("the watch");
            drop(own.work(Task::Details));
            started.replace(Some(own.work(Task::Listing)));
        })));
        let id = watch.borrow().as_ref().expect("the watch").id();
        let rests = || {
            let now = Instant::now();
            SUBSCRIBERS.with_borrow(|subscribers| subscribers[&id].pace.is_resting(now))
        };

        folder_changed(id);
        wait_until("the report", || listing.borrow().is_some());
        assert!(rests(), "while it is listed");
        wait_for(Duration::from_millis(100));
        listing.take();
        assert!(rests(), "and after that");
        watch.take();
    }

    /// parity: PERF-006
    #[test]
    fn a_large_folder_that_keeps_changing_rests_between_listings() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let quiet = CHANGE_DEBOUNCE;
        let mut pace = Pace::default();
        pace.begin(Task::Listing, at(0));
        pace.end(Task::Listing, at(0), at(1_000));
        assert_eq!(
            (
                pace.rested_after(at(1_100)),
                pace.settled_after(at(1_100), quiet, at(1_100))
            ),
            (Some(at(1_100)), Some(at(1_450))),
            "a folder just opened owes no rest"
        );

        pace.follows_report = true;
        pace.begin(Task::Listing, at(2_000));
        pace.begin(Task::Details, at(2_500));
        assert_eq!(pace.settled_after(at(2_100), quiet, at(2_600)), None);
        pace.end(Task::Listing, at(2_000), at(3_000));
        assert_eq!(pace.rested_after(at(3_100)), None, "work runs still");
        pace.end(Task::Details, at(2_500), at(4_000));
        assert_eq!(pace.rested_after(at(4_100)), Some(at(4_000 + 4 * 1_000)));
        assert_eq!(
            pace.settled_after(at(2_100), quiet, at(4_100)),
            Some(at(4_000)),
            "not at once after the listing"
        );
        assert_eq!(
            pace.settled_after(at(4_100), quiet, at(4_100)),
            Some(at(5_100)),
            "quiet for as long as the listing took"
        );
        assert_eq!(
            pace.settled_after(at(12_000), quiet, at(12_000)),
            Some(at(12_350))
        );

        // A share that hung for a while does not hold back what is new
        // for as long again once it answers.
        pace.follows_report = true;
        pace.begin(Task::Listing, at(20_000));
        pace.end(Task::Listing, at(20_000), at(30_000));
        assert_eq!(
            pace.settled_after(at(39_000), quiet, at(39_000)),
            Some(at(41_000))
        );
        assert_eq!(pace.rested_after(at(30_000)), Some(at(40_000)));
        pace.follows_report = true;
        pace.begin(Task::Listing, at(40_000));
        pace.end(Task::Listing, at(40_000), at(50_000));
        assert_eq!(
            pace.rested_after(at(50_000)),
            Some(at(90_000)),
            "a share that stays slow"
        );
    }

    /// parity: PERF-006
    #[test]
    fn a_small_folder_is_listed_whenever_its_changes_settle() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut pace = Pace::default();
        for turn in [0, 400, 800, 1_200] {
            let settled = pace.settled_after(at(turn), CHANGE_DEBOUNCE, at(turn));
            assert_eq!(settled, Some(at(turn + 350)));
            pace.follows_report = true;
            pace.begin(Task::Listing, at(turn + 350));
            pace.end(Task::Listing, at(turn + 350), at(turn + 390));
        }
    }

    /// parity: VIEW-055, PERF-006
    #[gtk::test]
    fn a_burst_of_changes_is_reported_once_it_settles() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let reports = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reports);
        let _watch = watch_folder(&file_uri(folder.path()), move || counter.set(counter.get() + 1));
        // Give the monitor thread time to start watching before the burst.
        wait_for(Duration::from_millis(200));
        for name in ["one.txt", "two.txt", "three.txt"] {
            fs::write(folder.path().join(name), b"burst").expect("fixture file");
        }
        wait_until("the change report", || reports.get() > 0);
        wait_for(CHANGE_DEBOUNCE * 2);
        assert_eq!(reports.get(), 1, "one report for the whole burst");
    }
}
