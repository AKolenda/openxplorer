// SPDX-License-Identifier: AGPL-3.0-only
//! The phones Send to can send to (CMD-038): those paired with KDE Connect
//! or GSConnect ([`ox_core::integration::PhoneService`]), followed for
//! every window once the first one opens.
//!
//! Each service is watched on the session bus without being started.
//! While one runs, any signal it sends (a phone connecting, going away or
//! being renamed, a plugin turned on or off) reads its phones again a
//! quarter of a second later, so a burst of signals reads them once. The
//! menus read only the list kept here, never the bus, so opening one
//! never waits.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::subclass::prelude::*;
use ox_core::integration::{reachable_phones, Phone, PhoneService};

use super::AppContext;

/// How long after a service's signal its phones are read again.
const SETTLE: Duration = Duration::from_millis(250);

/// The followed services and the phones they offer.
#[derive(Debug)]
pub(crate) struct PhoneLinks {
    state: Rc<State>,
    /// The watches of the services' bus names.
    watchers: RefCell<Vec<gio::WatcherId>>,
}

#[derive(Debug, Default)]
struct State {
    /// Each running service, its connection and the subscription to its
    /// signals.
    running: RefCell<Vec<(PhoneService, gio::DBusConnection, gio::SignalSubscription)>>,
    /// The phones, as last read.
    phones: RefCell<Vec<Phone>>,
    /// The number of the latest reading started; an older one that
    /// finishes later is dropped.
    reading: Cell<u64>,
    /// A reading is due and waits for [`SETTLE`].
    due: Cell<bool>,
}

impl PhoneLinks {
    /// Starts watching every service.
    fn start() -> Self {
        let state = Rc::new(State::default());
        let watchers = PhoneService::ALL
            .into_iter()
            .map(|service| {
                let (appeared, vanished) = (Rc::downgrade(&state), Rc::downgrade(&state));
                gio::bus_watch_name(
                    gio::BusType::Session,
                    service.bus_name(),
                    gio::BusNameWatcherFlags::NONE,
                    move |connection, _, _| {
                        if let Some(state) = appeared.upgrade() {
                            state.follow(service, connection);
                        }
                    },
                    move |_, _| {
                        if let Some(state) = vanished.upgrade() {
                            state.forget(service);
                        }
                    },
                )
            })
            .collect();
        Self {
            state,
            watchers: RefCell::new(watchers),
        }
    }
}

impl Drop for PhoneLinks {
    fn drop(&mut self) {
        for watcher in self.watchers.take() {
            gio::bus_unwatch_name(watcher);
        }
    }
}

impl State {
    /// Follows `service`, which runs on `connection`: reads its phones now
    /// and after each of its signals.
    fn follow(self: &Rc<Self>, service: PhoneService, connection: gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let subscription = connection.subscribe_to_signal(
            Some(service.bus_name()),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                if let Some(state) = weak.upgrade() {
                    state.read_soon();
                }
            },
        );
        {
            let mut running = self.running.borrow_mut();
            running.retain(|(followed, ..)| *followed != service);
            running.push((service, connection, subscription));
        }
        self.read_soon();
    }

    /// Stops following `service`, which no longer runs, and drops its
    /// phones.
    fn forget(self: &Rc<Self>, service: PhoneService) {
        self.running
            .borrow_mut()
            .retain(|(followed, ..)| *followed != service);
        // At once, and a reading already running cannot bring them back.
        self.phones.borrow_mut().retain(|phone| phone.service != service);
        self.reading.set(self.reading.get().wrapping_add(1));
        self.read_soon();
    }

    /// Reads the phones once [`SETTLE`] has passed, unless a reading is
    /// already due.
    fn read_soon(self: &Rc<Self>) {
        if self.due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SETTLE, move || {
            if let Some(state) = weak.upgrade() {
                state.due.set(false);
                state.read();
            }
        });
    }

    /// Reads the phones of every running service.
    fn read(self: &Rc<Self>) {
        let reading = self.reading.get().wrapping_add(1);
        self.reading.set(reading);
        let services: Vec<(PhoneService, gio::DBusConnection)> = self
            .running
            .borrow()
            .iter()
            .map(|(service, connection, _)| (*service, connection.clone()))
            .collect();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut phones = Vec::new();
            for (service, connection) in services {
                phones.extend(reachable_phones(&connection, service).await);
            }
            if let Some(state) = weak.upgrade() {
                if state.reading.get() == reading {
                    state.phones.replace(phones);
                }
            }
        });
    }
}

/// Where the application keeps its [`PhoneLinks`].
pub(super) type PhoneLinksCell = OnceCell<PhoneLinks>;

impl AppContext {
    /// Starts following the phones, once for every window.
    pub(crate) fn follow_phones(&self) {
        self.imp().phone_links.get_or_init(PhoneLinks::start);
    }

    /// The phones Send to offers now, as last read; none until
    /// [`Self::follow_phones`].
    pub(crate) fn phones(&self) -> Vec<Phone> {
        self.imp()
            .phone_links
            .get()
            .map(|links| links.state.phones.borrow().clone())
            .unwrap_or_default()
    }
}
