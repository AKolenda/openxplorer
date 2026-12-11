// SPDX-License-Identifier: AGPL-3.0-only
//! The named tab sessions every window's tab menu lists (TAB-061).
//!
//! As the saved searches are ([`super::saved_searches`]): the file is read
//! and written on a GIO worker thread and the sessions as last read are
//! kept here, so a tab menu lists them at once. One change at a time reads
//! and writes the file, so two quick changes both last, and a slower,
//! older answer never replaces a newer one.

use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::session::{NamedSession, NamedSessions, TabSessionsError};

use super::AppContext;

/// Held while a change reads and writes the file; counts the readings, so
/// the newest is known.
static FILE_TURN: Mutex<u64> = Mutex::new(0);

impl AppContext {
    /// The named tab sessions, in the order saved, as last read.
    pub(crate) fn tab_sessions(&self) -> Rc<Vec<NamedSession>> {
        self.imp().tab_sessions.borrow().clone()
    }

    /// Reads the named tab sessions off the main thread.
    pub(super) fn read_tab_sessions(&self) {
        self.update_tab_sessions(|file| Ok(file.read()), |_| {});
    }

    /// Runs `change` on the sessions file on a worker thread, keeps the
    /// sessions it returns, and gives `reply` the outcome on the main
    /// thread.
    pub(crate) fn update_tab_sessions(
        &self,
        change: impl FnOnce(&NamedSessions) -> Result<Vec<NamedSession>, TabSessionsError> + Send + 'static,
        reply: impl FnOnce(Result<(), TabSessionsError>) + 'static,
    ) {
        let file = NamedSessions::new(&self.settings_directory());
        let context = self.downgrade();
        let in_turn = move || {
            let mut reading = FILE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
            *reading += 1;
            (*reading, change(&file))
        };
        glib::spawn_future_local(async move {
            // A change that panicked changed nothing.
            let Ok((reading, outcome)) = gio::spawn_blocking(in_turn).await else {
                return;
            };
            let Some(context) = context.upgrade() else {
                return;
            };
            match outcome {
                Ok(sessions) => {
                    if reading > context.imp().tab_sessions_reading.get() {
                        context.imp().tab_sessions_reading.set(reading);
                        context.imp().tab_sessions.replace(Rc::new(sessions));
                    }
                    reply(Ok(()));
                }
                Err(error) => reply(Err(error)),
            }
        });
    }
}
