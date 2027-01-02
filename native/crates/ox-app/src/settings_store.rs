// SPDX-License-Identifier: AGPL-3.0-only
//! The shared settings file, read and written off the GTK main thread.
//!
//! Holds what the Python application kept in `settings_store` (the
//! `Settings` of `v2.0.0:desktop/core.py`, shared through `v2.0.0:desktop/winspace.py`).
//! Every window reads the same [`Settings`] handle. Changes and re-reads
//! are queued and run one after another on a GIO worker thread: the file
//! lock can wait for the Python app, and nothing may block the interface
//! while it does. A change that fails leaves the data as last read, as
//! `Settings`' own change methods do.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::{gio, glib};
use ox_core::settings::{Preferences, Settings, SettingsData, SettingsError};

/// A change applied to a copy of the settings on a worker thread.
pub(crate) type Change = Box<dyn FnOnce(&mut Settings) -> Result<(), SettingsError> + Send>;

/// Called on the main thread with the outcome of a [`Change`].
pub(crate) type Reply = Box<dyn FnOnce(Result<(), SettingsError>)>;

/// What a [`Change`] of a display style does to the preferences, so the
/// folders show the style before it is saved.
pub(crate) type ViewChange = Rc<dyn Fn(&mut Preferences)>;

/// A change waiting for the worker, and who hears its outcome.
struct QueuedChange {
    change: Change,
    /// The same change of a display style, when it is one.
    view: Option<ViewChange>,
    reply: Reply,
}

/// The settings every window shares, with a queue of pending changes.
pub(crate) struct SettingsStore {
    /// The data as last read or successfully changed.
    settings: RefCell<Settings>,
    /// Changes waiting for the one on the worker to finish.
    pending: RefCell<VecDeque<QueuedChange>>,
    /// A change is running on the worker thread.
    worker_busy: Cell<bool>,
    /// The display style that change saves, when it saves one.
    saving_view: RefCell<Option<ViewChange>>,
    /// Called when the last queued change has ended.
    when_idle: RefCell<Option<Box<dyn Fn()>>>,
}

impl std::fmt::Debug for SettingsStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsStore")
            .field("settings", &self.settings)
            .field("pending", &self.pending.borrow().len())
            .field("worker_busy", &self.worker_busy.get())
            .field("saving_view", &self.saving_view.borrow().is_some())
            .field("when_idle", &self.when_idle.borrow().is_some())
            .finish()
    }
}

impl SettingsStore {
    /// Shares `settings`, as read at startup.
    pub(crate) fn new(settings: Settings) -> Rc<Self> {
        Rc::new(Self {
            settings: RefCell::new(settings),
            pending: RefCell::new(VecDeque::new()),
            worker_busy: Cell::new(false),
            saving_view: RefCell::new(None),
            when_idle: RefCell::new(None),
        })
    }

    /// Calls `callback` each time the last queued change has ended and its
    /// reply has heard the outcome.
    pub(crate) fn connect_idle(&self, callback: impl Fn() + 'static) {
        self.when_idle.replace(Some(Box::new(callback)));
    }

    /// A copy of the data as last read or changed.
    pub(crate) fn data(&self) -> SettingsData {
        self.settings.borrow().data().clone()
    }

    /// The preferences with every display style chosen so far, also those
    /// still being saved. A folder opened again right after its style
    /// changed, or a tab copied then, shows that style and not the one in
    /// the file, however long the disk or the file lock takes. A style that
    /// could not be saved is no longer included.
    pub(crate) fn view_preferences(&self) -> Preferences {
        let mut preferences = self.settings.borrow().data().preferences.clone();
        if let Some(change) = self.saving_view.borrow().as_ref() {
            change(&mut preferences);
        }
        for change in self
            .pending
            .borrow()
            .iter()
            .filter_map(|queued| queued.view.as_ref())
        {
            change(&mut preferences);
        }
        preferences
    }

    /// Whether a change or a re-read has not ended yet.
    pub(crate) fn is_busy(&self) -> bool {
        self.worker_busy.get() || !self.pending.borrow().is_empty()
    }

    /// The settings folder (`~/.config/winspace`), which also keeps the
    /// desktop integration's records.
    pub(crate) fn directory(&self) -> PathBuf {
        self.settings.borrow().directory().to_owned()
    }

    /// Why the file could not be read, while it still cannot: the settings
    /// are the defaults then.
    pub(crate) fn unreadable(&self) -> Option<String> {
        let settings = self.settings.borrow();
        settings
            .is_unreadable()
            .then(|| settings.warning().map(str::to_owned))
            .flatten()
    }

    /// Why the last read fell back to defaults, if it did.
    pub(crate) fn warning(&self) -> Option<String> {
        self.settings.borrow().warning().map(str::to_owned)
    }

    /// Queues `change`; `reply` hears its outcome once every earlier change
    /// has finished.
    pub(crate) fn change(self: &Rc<Self>, change: Change, reply: Reply) {
        self.queue(QueuedChange {
            change,
            view: None,
            reply,
        });
    }

    /// Queues `change`, which saves a display style, as [`Self::change`]
    /// does. Until it is saved, [`Self::view_preferences`] shows it as
    /// `view` makes it.
    pub(crate) fn change_view(self: &Rc<Self>, change: Change, view: ViewChange, reply: Reply) {
        self.queue(QueuedChange {
            change,
            view: Some(view),
            reply,
        });
    }

    /// Queues `queued` and starts it when nothing runs.
    fn queue(self: &Rc<Self>, queued: QueuedChange) {
        self.pending.borrow_mut().push_back(queued);
        self.run_next();
    }

    /// Queues a re-read of the file, for changes the Python app or another
    /// process made. `reply` hears whether the data changed.
    pub(crate) fn reload(self: &Rc<Self>, reply: impl FnOnce(bool) + 'static) {
        let before = self.data();
        let store = Rc::downgrade(self);
        let reload: Change = Box::new(|settings| {
            settings.reload();
            Ok(())
        });
        let after_reload: Reply = Box::new(move |_| {
            let changed = store.upgrade().is_some_and(|store| store.data() != before);
            reply(changed);
        });
        self.change(reload, after_reload);
    }

    /// Starts the oldest queued change unless one is running already.
    fn run_next(self: &Rc<Self>) {
        if self.worker_busy.get() {
            return;
        }
        let Some(queued) = self.pending.borrow_mut().pop_front() else {
            return;
        };
        self.worker_busy.set(true);
        self.saving_view.replace(queued.view);
        // Data safety: the change works on a copy, which replaces the data
        // only when the change succeeds, so a failed change leaves the
        // data as last read.
        let copy = self.settings.borrow().clone();
        let store = Rc::clone(self);
        glib::spawn_future_local(async move {
            let (changed, result) = apply_on_worker(copy, queued.change).await;
            if result.is_ok() {
                store.settings.replace(changed);
            }
            // Saved, or refused: the data as last read or changed says which.
            store.saving_view.replace(None);
            store.worker_busy.set(false);
            (queued.reply)(result);
            store.run_next();
            if !store.is_busy() {
                if let Some(idle) = store.when_idle.borrow().as_ref() {
                    idle();
                }
            }
        });
    }
}

/// Applies `change` to `settings` on a GIO worker thread, where waiting
/// for the settings lock cannot block the interface, and hands both back.
async fn apply_on_worker(mut settings: Settings, change: Change) -> (Settings, Result<(), SettingsError>) {
    let worker = gio::spawn_blocking(move || {
        let result = change(&mut settings);
        (settings, result)
    });
    match worker.await {
        Ok(outcome) => outcome,
        // A panicking change is a bug; it surfaces on the main thread.
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ox_core::settings::{PreferencesUpdate, ViewProperties, ViewScope};

    use super::*;
    use crate::test_support::harness::wait_until;

    /// A store over a fresh settings directory, which the caller keeps.
    fn store_in(directory: &tempfile::TempDir) -> Rc<SettingsStore> {
        SettingsStore::new(Settings::open(directory.path()))
    }

    /// Writes a text size to the settings file, as another window or the
    /// Python app would.
    fn save_text_size_elsewhere(directory: &tempfile::TempDir, percent: u32) {
        let update = PreferencesUpdate {
            text_size: Some(percent),
            ..PreferencesUpdate::default()
        };
        Settings::open(directory.path())
            .update_preferences(&update)
            .expect("the test directory accepts settings");
    }

    #[gtk::test]
    fn a_failed_change_leaves_the_data_as_last_read() {
        let directory = tempfile::tempdir().expect("a settings directory");
        let store = store_in(&directory);
        save_text_size_elsewhere(&directory, 125);
        let outcome = Rc::new(RefCell::new(None));
        let heard = Rc::clone(&outcome);
        let reload_then_fail: Change = Box::new(|settings| {
            settings.reload();
            Err(SettingsError::Invalid("refused".to_owned()))
        });
        store.change(
            reload_then_fail,
            Box::new(move |result| {
                heard.replace(Some(result.is_ok()));
            }),
        );
        wait_until("the change to finish", || outcome.borrow().is_some());
        assert_eq!(*outcome.borrow(), Some(false), "the reply hears the failure");
        assert_eq!(store.data().preferences.text_size, 100);
    }

    /// parity: SIDE-022
    #[gtk::test]
    fn a_reload_reports_whether_another_process_changed_the_file() {
        let directory = tempfile::tempdir().expect("a settings directory");
        let store = store_in(&directory);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let heard = Rc::clone(&changes);
        store.reload(move |changed| heard.borrow_mut().push(changed));
        wait_until("the first reload", || changes.borrow().len() == 1);
        save_text_size_elsewhere(&directory, 150);
        let heard = Rc::clone(&changes);
        store.reload(move |changed| heard.borrow_mut().push(changed));
        wait_until("the second reload", || changes.borrow().len() == 2);
        assert_eq!(*changes.borrow(), [false, true]);
        assert_eq!(store.data().preferences.text_size, 150);
    }

    /// A display style shows at once, while an earlier change still holds
    /// the worker and while it is saved itself; one that cannot be saved
    /// stops showing.
    ///
    /// parity: VIEW-020
    #[gtk::test]
    fn a_display_style_shows_before_it_is_saved() {
        let directory = tempfile::tempdir().expect("a settings directory");
        let store = store_in(&directory);
        let uri = "file:///home/demo/Documents";
        let style = |mode: &str| ViewProperties {
            mode: mode.to_owned(),
            ..ViewProperties::default()
        };
        let (release, held) = std::sync::mpsc::channel::<()>();
        let slow: Change = Box::new(move |_| {
            held.recv().expect("the test lets the change finish");
            Ok(())
        });
        store.change(slow, Box::new(|_| {}));
        let replies = Rc::new(RefCell::new(Vec::new()));
        for (mode, fails) in [("tiles", false), ("content", true)] {
            let (saved, shown) = (style(mode), style(mode));
            let change: Change = Box::new(move |settings| {
                if fails {
                    return Err(SettingsError::Invalid("refused".to_owned()));
                }
                settings.remember_view(uri, saved, ViewScope::Folder).map(|_| ())
            });
            let view: ViewChange =
                Rc::new(move |preferences| preferences.remember_view(uri, shown.clone(), ViewScope::Folder));
            let heard = Rc::clone(&replies);
            store.change_view(
                change,
                view,
                Box::new(move |result| heard.borrow_mut().push(result.is_ok())),
            );
            assert_eq!(store.view_preferences().view_for(uri).mode, mode);
        }
        assert_eq!(
            store.data().preferences.view_for(uri).mode,
            "details",
            "not saved yet"
        );
        release.send(()).expect("the slow change waits");
        wait_until("both styles to be tried", || replies.borrow().len() == 2);
        assert_eq!(*replies.borrow(), [true, false]);
        assert_eq!(store.data().preferences.view_for(uri).mode, "tiles");
        assert_eq!(store.view_preferences().view_for(uri).mode, "tiles");
    }

    /// parity: VIEW-045
    #[gtk::test]
    fn changes_run_one_after_another_in_the_order_queued() {
        let directory = tempfile::tempdir().expect("a settings directory");
        let store = store_in(&directory);
        let started = Arc::new(Mutex::new(Vec::new()));
        let replies = Rc::new(RefCell::new(Vec::new()));
        for number in 1..=3 {
            let started = Arc::clone(&started);
            let change: Change = Box::new(move |_| {
                // The first change is the slowest: were changes run side by
                // side, a later one would start before it finished.
                std::thread::sleep(Duration::from_millis(30 / number));
                started.lock().expect("no test thread panics").push(number);
                Ok(())
            });
            let heard = Rc::clone(&replies);
            store.change(change, Box::new(move |_| heard.borrow_mut().push(number)));
        }
        wait_until("every change to finish", || replies.borrow().len() == 3);
        assert_eq!(*started.lock().expect("no test thread panics"), [1, 2, 3]);
        assert_eq!(*replies.borrow(), [1, 2, 3]);
    }
}
