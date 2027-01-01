// SPDX-License-Identifier: AGPL-3.0-only
//! The desktop's thumbnailer service, `org.freedesktop.thumbnails.Thumbnailer1`
//! (tumbler, or another implementation of the specification), when the
//! session bus has one. It makes thumbnails of every type it supports
//! (videos, documents, fonts, pictures) into the shared cache, so the
//! app needs no thumbnailer of its own for them. A request the view no
//! longer needs is taken back out of the service's queue (`Dequeue`).
//!
//! A file may end the service, or keep it busy for ever, so its answer is
//! never counted on ([`Service::ask`]): a request holds its slot for a
//! moment only, one the service took with it as it ended is made once
//! more, and one not answered in time is left to the app's own ways of
//! making a thumbnail, while a late answer is still taken.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::ThumbnailFlavor;

use super::{making, PreviewRequest, Slots};

const BUS_NAME: &str = "org.freedesktop.thumbnails.Thumbnailer1";
const OBJECT_PATH: &str = "/org/freedesktop/thumbnails/Thumbnailer1";
const INTERFACE: &str = BUS_NAME;

/// The most outcomes kept that no caller waited for.
const MAX_UNCLAIMED: usize = 64;

/// How long the service may take to answer a call, in milliseconds.
const CALL_TIMEOUT_MS: i32 = 10_000;

/// How long a request keeps its slot while the service says nothing, of
/// any file: a few files it never finishes hold up the folder's other
/// thumbnails no longer than this. Past it the request goes on waiting
/// without one. Doubled each time the service does answer after all, at most
/// [`MOST_DOUBLINGS`] times: a slow one is not handed the whole folder at once.
#[cfg(not(test))]
const SLOT_TIME: Duration = Duration::from_secs(1);
#[cfg(test)]
const SLOT_TIME: Duration = Duration::from_millis(50);

/// How often [`SLOT_TIME`] is doubled for a slow service: to 8 seconds.
const MOST_DOUBLINGS: u32 = 3;

/// How long the service may say nothing, of any file, before the app makes
/// the thumbnail itself: as long as it gives the desktop's own
/// thumbnailers. A busy service, which goes on answering, is waited for.
const PATIENCE: Duration = Duration::from_secs(30);

/// How many times a file is asked of the service when it ends without
/// answering: once more, as another file may have ended it.
const TIMES_ASKED: u8 = 2;

/// How many times the service may end over its requests in one run: one
/// that ends over every file is not started again and again, and the app
/// makes the rest itself.
const MOST_LOSSES: u32 = 20;

/// Whether the session has the service, once asked.
#[derive(Debug, Clone)]
enum Availability {
    Unknown,
    Absent,
    Present(Rc<Service>),
}

thread_local! {
    static SERVICE: RefCell<Availability> = const { RefCell::new(Availability::Unknown) };
    /// How many times the service ended without answering for a file
    /// version: only the files it was making then, so a few at most.
    static UNANSWERED: RefCell<HashMap<(String, Option<u64>), u8>> = RefCell::new(HashMap::new());
    /// The files asked once more go one at a time, so one that ends the
    /// service again takes no other with it.
    static ASKING_AGAIN: Rc<Slots> = Rc::new(Slots::new(1));
}

/// What the service said of a file.
pub(super) enum Answer {
    /// It is done: whether it made the thumbnail.
    Done(bool),
    /// It ended without an answer each time it was asked, or ends too
    /// often to be asked at all.
    Lost,
    /// Nothing yet, and nothing of any other file either: its answer,
    /// should it still come. Dropped, the request is taken back.
    Late(Made),
}

/// Whether the service made a thumbnail, once it says so; `None` when it
/// ends first.
type Made = Pin<Box<dyn Future<Output = Option<bool>>>>;

/// The outcome of one queued request, by its handle.
#[derive(Debug, Default)]
struct Outcomes {
    /// Requests that made their thumbnail (`Ready`).
    ready: HashSet<u32>,
    /// Requests whose senders wait for `Finished`.
    waiting: HashMap<u32, async_channel::Sender<bool>>,
    /// Requests that finished before their caller waited for them.
    finished: HashMap<u32, bool>,
    /// How many times the service ended in this run; the next one starts
    /// its handles over.
    ended: u32,
    /// How many of those times a request was lost with it, and how many
    /// calls it never answered though it did not end, as when it cannot be
    /// started.
    losses: u32,
    /// The `Queue` calls it has not answered yet.
    queueing: u32,
    /// When it last said anything, of any file, for this app or another.
    heard: Option<Instant>,
    /// How many requests it answered after they gave their slots back.
    slow: u32,
}

impl Outcomes {
    /// How long a request keeps its slot in silence.
    fn slot_time(&self) -> Duration {
        SLOT_TIME * (1 << self.slow.min(MOST_DOUBLINGS))
    }
}

/// The service, with the types it supports.
#[derive(Debug)]
pub(super) struct Service {
    connection: gio::DBusConnection,
    /// URI scheme and MIME type pairs from `GetSupported`.
    supported: HashSet<(String, String)>,
    /// The sizes it makes, from `GetFlavors`: often only `normal` and
    /// `large`, so the app makes the larger ones itself.
    flavors: HashSet<String>,
    outcomes: Rc<RefCell<Outcomes>>,
    _signals: Vec<gio::SignalSubscription>,
}

/// The session's thumbnailer service, or `None` without one. Asked once
/// per run; the service is started on demand if it is activatable.
pub(super) async fn service() -> Option<Rc<Service>> {
    match SERVICE.with_borrow(Clone::clone) {
        Availability::Present(service) => return Some(service),
        Availability::Absent => return None,
        Availability::Unknown => {}
    }
    let found = Service::connect().await.map(Rc::new);
    SERVICE.with_borrow_mut(|availability| {
        // Another request may have asked at the same time.
        if let Availability::Present(service) = availability {
            return Some(Rc::clone(service));
        }
        *availability = found.clone().map_or(Availability::Absent, Availability::Present);
        found
    })
}

impl Service {
    /// Connects to the service and reads what it supports.
    async fn connect() -> Option<Self> {
        let connection = gio::bus_get_future(gio::BusType::Session).await.ok()?;
        let reply = connection
            .call_future(
                Some(BUS_NAME),
                OBJECT_PATH,
                INTERFACE,
                "GetSupported",
                None,
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await
            .ok()?;
        let (schemes, types) = reply.get::<(Vec<String>, Vec<String>)>()?;
        let supported = schemes.into_iter().zip(types).collect();
        let flavors = connection
            .call_future(
                Some(BUS_NAME),
                OBJECT_PATH,
                INTERFACE,
                "GetFlavors",
                None,
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await
            .ok()
            .and_then(|reply| reply.get::<(Vec<String>,)>())
            .map_or_else(
                // The standard's first two sizes, which every service makes.
                || {
                    [ThumbnailFlavor::Normal, ThumbnailFlavor::Large]
                        .map(|flavor| flavor.as_str().to_owned())
                        .into()
                },
                |(flavors,)| flavors.into_iter().collect(),
            );
        let outcomes = Rc::new(RefCell::new(Outcomes::default()));
        let mut signals: Vec<_> = ["Started", "Ready", "Error", "Finished"]
            .map(|signal| subscribe(&connection, signal, &outcomes))
            .into();
        signals.push(subscribe_to_end(&connection, &outcomes));
        Some(Self {
            connection,
            supported,
            flavors,
            outcomes,
            _signals: signals,
        })
    }

    /// Whether the service makes thumbnails of `content_type` at `uri`.
    pub(super) fn supports(&self, uri: &str, content_type: &str) -> bool {
        let scheme = glib::Uri::peek_scheme(uri).map(|scheme| scheme.to_string());
        scheme.is_some_and(|scheme| self.supported.contains(&(scheme, content_type.to_owned())))
    }

    /// Whether the service makes thumbnails in `flavor`.
    pub(super) fn makes(&self, flavor: ThumbnailFlavor) -> bool {
        self.flavors.contains(flavor.as_str())
    }

    /// Asks for `request`'s thumbnail in `flavor`, in a slot given back
    /// when the service falls silent ([`SLOT_TIME`]), and once more when it
    /// ended before it answered.
    pub(super) async fn ask(self: &Rc<Self>, request: &PreviewRequest, flavor: ThumbnailFlavor) -> Answer {
        let file = (request.uri.clone(), request.modified);
        loop {
            let unanswered = UNANSWERED.with_borrow(|files| files.get(&file).copied().unwrap_or(0));
            if unanswered >= TIMES_ASKED || self.outcomes.borrow().losses >= MOST_LOSSES {
                return Answer::Lost;
            }
            let slots = if unanswered == 0 {
                making(request)
            } else {
                ASKING_AGAIN.with(Rc::clone)
            };
            let slot = slots.take_in_turn(&request.on_screen).await;
            let service = Rc::clone(self);
            let (uri, content_type) = (request.uri.clone(), request.content_type.clone());
            let mut made: Made = Box::pin(async move { service.make(&uri, &content_type, flavor).await });
            let asked = Instant::now();
            let mut answer = self.unless_silent(&mut made, asked, Outcomes::slot_time).await;
            drop(slot);
            if answer.is_none() {
                answer = self.unless_silent(&mut made, asked, |_| patience()).await;
                if matches!(answer, Some(Some(_))) {
                    self.outcomes.borrow_mut().slow += 1;
                }
            }
            match answer {
                Some(Some(made)) => return Answer::Done(made),
                Some(None) => {
                    UNANSWERED.with_borrow_mut(|files| *files.entry(file.clone()).or_default() += 1);
                }
                None => return Answer::Late(made),
            }
        }
    }

    /// The answer `made` of a file `asked` for at that time, or `None` once
    /// the service said nothing, of any file, for as long as `limit`.
    async fn unless_silent(
        &self,
        made: &mut Made,
        asked: Instant,
        limit: impl Fn(&Outcomes) -> Duration,
    ) -> Option<Option<bool>> {
        loop {
            let left = {
                let outcomes = self.outcomes.borrow();
                let since = outcomes.heard.map_or(asked, |heard| heard.max(asked));
                limit(&outcomes).saturating_sub(since.elapsed())
            };
            if left.is_zero() {
                return None;
            }
            if let Ok(answer) = glib::future_with_timeout(left, &mut *made).await {
                return Some(answer);
            }
        }
    }

    /// Asks for the thumbnail of `uri` in `flavor` and waits until the
    /// service is done: whether it made one, or `None` when it ended, or
    /// could not be reached, before it said so. Dropping the future takes
    /// the request back out of the queue.
    async fn make(&self, uri: &str, content_type: &str, flavor: ThumbnailFlavor) -> Option<bool> {
        super::trace::event("service", uri);
        let arguments = (
            vec![uri.to_owned()],
            vec![content_type.to_owned()],
            flavor.as_str(),
            "foreground",
            0_u32,
        )
            .to_variant();
        let ended = self.outcomes.borrow().ended;
        let queueing = Queueing::new(&self.outcomes);
        let reply = self
            .connection
            .call_future(
                Some(BUS_NAME),
                OBJECT_PATH,
                INTERFACE,
                "Queue",
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await;
        drop(queueing);
        let handle = reply.ok().and_then(|reply| reply.get::<(u32,)>());
        let Some((handle,)) = handle else {
            let mut outcomes = self.outcomes.borrow_mut();
            // Its end was counted already ([`subscribe_to_end`]).
            outcomes.losses += u32::from(outcomes.ended == ended);
            return None;
        };
        // It may have ended between its reply and now.
        if self.outcomes.borrow().ended != ended {
            return None;
        }
        let queued = Queued {
            connection: self.connection.clone(),
            outcomes: Rc::clone(&self.outcomes),
            handle,
            ended,
            done: false,
        };
        let (sender, receiver) = async_channel::bounded(1);
        {
            let mut outcomes = self.outcomes.borrow_mut();
            if let Some(made) = outcomes.finished.remove(&handle) {
                queued.finish();
                return Some(made);
            }
            outcomes.waiting.insert(handle, sender);
        }
        // The sender is dropped when the service ends.
        let made = receiver.recv().await.ok();
        queued.finish();
        made
    }
}

/// How long the service has for a file ([`PATIENCE`]).
fn patience() -> Duration {
    #[cfg(test)]
    if let Some(shorter) = tests::SHORTER_PATIENCE.get() {
        return shorter;
    }
    PATIENCE
}

/// A `Queue` call under way, counted in [`Outcomes::queueing`].
struct Queueing(Rc<RefCell<Outcomes>>);

impl Queueing {
    fn new(outcomes: &Rc<RefCell<Outcomes>>) -> Self {
        outcomes.borrow_mut().queueing += 1;
        Self(Rc::clone(outcomes))
    }
}

impl Drop for Queueing {
    fn drop(&mut self) {
        self.0.borrow_mut().queueing -= 1;
    }
}

/// A request in the service's queue; dropped before it finished, it is
/// taken out again.
struct Queued {
    connection: gio::DBusConnection,
    outcomes: Rc<RefCell<Outcomes>>,
    handle: u32,
    /// [`Outcomes::ended`] when it was queued: in a later process the same
    /// handle is another request's.
    ended: u32,
    done: bool,
}

impl Queued {
    fn finish(mut self) {
        self.done = true;
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        if self.done || self.outcomes.borrow().ended != self.ended {
            return;
        }
        self.outcomes.borrow_mut().waiting.remove(&self.handle);
        self.connection.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            INTERFACE,
            "Dequeue",
            Some(&(self.handle,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
            |_| {},
        );
    }
}

/// Follows the service's `signal`, recording each request's outcome.
fn subscribe(
    connection: &gio::DBusConnection,
    signal: &'static str,
    outcomes: &Rc<RefCell<Outcomes>>,
) -> gio::SignalSubscription {
    let outcomes = Rc::downgrade(outcomes);
    connection.subscribe_to_signal(
        Some(BUS_NAME),
        Some(INTERFACE),
        Some(signal),
        Some(OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |message| {
            let handle = message
                .parameters
                .try_child_value(0)
                .and_then(|handle| handle.get::<u32>());
            let (Some(outcomes), Some(handle)) = (outcomes.upgrade(), handle) else {
                return;
            };
            let mut outcomes = outcomes.borrow_mut();
            outcomes.heard = Some(Instant::now());
            match signal {
                "Ready" => {
                    outcomes.ready.insert(handle);
                }
                "Finished" => {
                    let made = outcomes.ready.remove(&handle);
                    if let Some(sender) = outcomes.waiting.remove(&handle) {
                        let _ = sender.try_send(made);
                    } else {
                        // Kept for a caller about to wait; those of
                        // requests taken back are never asked for.
                        if outcomes.finished.len() >= MAX_UNCLAIMED {
                            outcomes.finished.clear();
                        }
                        outcomes.finished.insert(handle, made);
                    }
                }
                _ => {}
            }
        },
    )
}

/// Follows the end of the service's process: what was asked of it is lost
/// with it, and the callers waiting are told so.
fn subscribe_to_end(
    connection: &gio::DBusConnection,
    outcomes: &Rc<RefCell<Outcomes>>,
) -> gio::SignalSubscription {
    let outcomes = Rc::downgrade(outcomes);
    connection.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(BUS_NAME),
        gio::DBusSignalFlags::NONE,
        move |message| {
            let owners = message.parameters.get::<(String, String, String)>();
            let had_owner = owners.is_some_and(|(_, old, _)| !old.is_empty());
            if let Some(outcomes) = outcomes.upgrade().filter(|_| had_owner) {
                let mut outcomes = outcomes.borrow_mut();
                *outcomes = Outcomes {
                    ended: outcomes.ended.wrapping_add(1),
                    losses: outcomes.losses
                        + u32::from(outcomes.queueing > 0 || !outcomes.waiting.is_empty()),
                    queueing: outcomes.queueing,
                    slow: outcomes.slow,
                    ..Outcomes::default()
                };
            }
        },
    )
}

#[cfg(test)]
mod tests;
