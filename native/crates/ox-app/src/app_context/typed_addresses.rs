// SPDX-License-Identifier: AGPL-3.0-only
//! The addresses typed into the address bar of any window, most recent
//! first, as Windows keeps them for the user (NAV-043).
//!
//! Enter opens the folder without waiting for the disk: the address is on
//! the list at once and in the file a moment later ([`SaveQueue`]). The
//! file is changed by one [`TypedAddresses`], which reads it again before
//! each change, so what another process added is kept; the list shows that
//! too once the change is saved.
//!
//! [`SaveQueue`]: super::save_queue::SaveQueue

use std::sync::{Arc, Mutex};

use gtk::subclass::prelude::*;
use ox_core::typed_addresses::TypedAddresses;

use super::save_queue::lock;
use super::AppContext;

/// The typed addresses, shown and saved.
#[derive(Debug)]
pub(crate) struct TypedHistory {
    /// The addresses with every change made so far, saved or not.
    shown: TypedAddresses,
    /// The addresses as last saved, which the queued saves change in turn.
    saved: Arc<Mutex<TypedAddresses>>,
}

impl AppContext {
    /// The typed addresses, most recent first.
    pub(crate) fn typed_addresses(&self) -> Vec<String> {
        self.with_typed_history(|history| history.shown.addresses().to_vec())
    }

    /// Puts `address`, typed and accepted in some window, at the top of
    /// the typed addresses, and saves them off the main thread. Saving is
    /// best effort: the address opens either way.
    pub(crate) fn remember_typed_address(&self, address: &str) {
        let saved = self.with_typed_history(|history| {
            history.shown.put(address);
            Arc::clone(&history.saved)
        });
        let address = address.to_owned();
        self.saves().add(move || {
            let _ = lock(&saved).remember(&address);
        });
    }

    /// Forgets the typed addresses, on disk too (Clear history), before it
    /// returns: an address still being saved is saved first, so it never
    /// comes back.
    pub(crate) fn forget_typed_addresses(&self) {
        self.saves().finish();
        self.with_typed_history(|history| {
            let _ = lock(&history.saved).clear();
            history.shown = lock(&history.saved).clone();
        });
    }

    /// Runs `use_history` on the typed addresses, reading them first, and
    /// with what the last save found in the file.
    fn with_typed_history<T>(&self, use_history: impl FnOnce(&mut TypedHistory) -> T) -> T {
        let mut slot = self.imp().typed_addresses.borrow_mut();
        let history = slot.get_or_insert_with(|| {
            let shown = TypedAddresses::open(&self.settings_directory());
            let saved = Arc::new(Mutex::new(shown.clone()));
            TypedHistory { shown, saved }
        });
        if self.saves().is_idle() {
            history.shown.clone_from(&lock(&history.saved));
        }
        use_history(history)
    }
}
