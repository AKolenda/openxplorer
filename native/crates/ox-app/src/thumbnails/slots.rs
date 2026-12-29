// SPDX-License-Identifier: AGPL-3.0-only
//! A fixed number of slots for work that runs off the main thread, so a
//! quick scroll through thousands of pictures decodes or makes only a few
//! at a time. A request waits in line for a slot; dropping it while it
//! waits, as a row scrolled away does, leaves the line at once.
//!
//! Nothing looks again on a timer: a slot is never free while a request
//! waits, so whose turn it is matters only when one is freed, and is
//! decided then, by where each request's item is at that moment. A slot
//! may be freed on a worker's thread, which cannot ask that. It wakes a
//! request in line instead, and that one hands the slot to whichever
//! request's turn it is ([`Slots::hand_out`]).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Bound;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use gtk::gio;
use gtk::prelude::*;

use super::OnScreen;

/// A pool of slots. Taking one waits until one is free.
#[derive(Debug)]
pub(crate) struct Slots {
    pool: Arc<Mutex<Pool>>,
    /// The requests waiting for a slot, by their number.
    line: RefCell<BTreeMap<u64, Place>>,
    /// The number of the request that asked last.
    last_number: Cell<u64>,
}

/// What the threads that free slots share with the one that hands them out.
#[derive(Debug)]
struct Pool {
    /// How many slots nobody holds.
    free: usize,
    /// Wakes each request in line, in the order their turns are expected.
    wakers: BTreeMap<Turn, Waker>,
}

/// When a request's turn is expected: those whose item was off the screen
/// when last asked (`true`) after those on it, each in the order they
/// asked.
type Turn = (bool, u64);

impl Pool {
    /// Wakes a request to hand out what is free: with one slot free the
    /// first in line, with two the second and so on, as those before it
    /// were woken for the others. The waker is to be called once the pool
    /// is unlocked.
    fn to_wake(&self) -> Option<Waker> {
        let woken = self.free.min(self.wakers.len()).checked_sub(1)?;
        self.wakers.values().nth(woken).cloned()
    }
}

/// The pool, whatever a thread that held it did.
fn locked(pool: &Mutex<Pool>) -> MutexGuard<'_, Pool> {
    pool.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes a request in line if a slot is free.
fn wake_for_free_slot(pool: &Mutex<Pool>) {
    let waker = locked(pool).to_wake();
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// A request's place in the line.
#[derive(Debug)]
struct Place {
    on_screen: OnScreen,
    /// Its turn as [`Pool::wakers`] has it.
    turn: Turn,
    /// Where its slot is put when its turn comes.
    handed: Rc<RefCell<Option<Slot>>>,
}

/// A slot; it is free again when dropped, on any thread.
#[derive(Debug)]
pub(crate) struct Slot(Arc<Mutex<Pool>>);

impl Drop for Slot {
    fn drop(&mut self) {
        locked(&self.0).free += 1;
        wake_for_free_slot(&self.0);
    }
}

/// A request waiting for its slot.
struct Waiting<'a> {
    slots: &'a Slots,
    number: u64,
    handed: Rc<RefCell<Option<Slot>>>,
}

impl Future for Waiting<'_> {
    type Output = Slot;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Slot> {
        if let Some(slot) = self.handed.take() {
            return Poll::Ready(slot);
        }
        // Before the slots are looked at, so one freed right after wakes it.
        self.slots.wake_with(self.number, context.waker());
        self.slots.hand_out(self.number);
        self.handed.take().map_or(Poll::Pending, Poll::Ready)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        // A slot handed to it and not taken frees itself with `handed`. It
        // may also have been woken to hand out a free one, which another
        // request does then. No item is asked where it is from here: a
        // caller may drop a request while it holds what that would read.
        if self.slots.leave(self.number).is_some() {
            wake_for_free_slot(&self.slots.pool);
        }
    }
}

/// Cancels a worker's I/O when its caller stops waiting for it.
struct CancelOnDrop(gio::Cancellable);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Slots {
    /// A pool of `count` free slots.
    pub(crate) fn new(count: usize) -> Self {
        Self {
            pool: Arc::new(Mutex::new(Pool {
                free: count,
                wakers: BTreeMap::new(),
            })),
            line: RefCell::default(),
            last_number: Cell::new(0),
        }
    }

    /// Waits for a free slot, the items on the screen first: a slot goes to
    /// the first request in line whose item is on the screen when the slot
    /// is free, and with none there to the first in line, so the tiles in
    /// view get their thumbnails made before the many GTK binds around
    /// them, wherever the view was scrolled meanwhile.
    pub(crate) async fn take_in_turn(&self, on_screen: &OnScreen) -> Slot {
        let number = self.last_number.get() + 1;
        self.last_number.set(number);
        let handed = Rc::default();
        let place = Place {
            on_screen: on_screen.clone(),
            turn: (!on_screen.get(), number),
            handed: Rc::clone(&handed),
        };
        self.line.borrow_mut().insert(number, place);
        Waiting {
            slots: self,
            number,
            handed,
        }
        .await
    }

    /// Waits for a free slot.
    pub(crate) async fn take(&self) -> Slot {
        self.take_in_turn(&OnScreen::default()).await
    }

    /// Hands every free slot to the request in line whose turn it is, on
    /// behalf of request `asking`, which needs no waking for its own.
    fn hand_out(&self, asking: u64) {
        while !self.line.borrow().is_empty() {
            let slot = {
                let mut pool = locked(&self.pool);
                let Some(free) = pool.free.checked_sub(1) else {
                    return;
                };
                pool.free = free;
                Slot(Arc::clone(&self.pool))
            };
            // A slot nobody takes is free again as it is dropped.
            let Some(number) = self.whose_turn() else {
                return;
            };
            let Some((place, waker)) = self.leave(number) else {
                continue;
            };
            place.handed.replace(Some(slot));
            if let Some(waker) = waker.filter(|_| number != asking) {
                waker.wake();
            }
        }
    }

    /// The first request in line whose item is on the screen, or else the
    /// first in line. Nothing is borrowed while an item is asked where it
    /// is.
    fn whose_turn(&self) -> Option<u64> {
        let mut first = None;
        let mut asked = 0;
        loop {
            let next = self
                .line
                .borrow()
                .range((Bound::Excluded(asked), Bound::Unbounded))
                .next()
                .map(|(number, place)| (*number, place.on_screen.clone()));
            let Some((number, on_screen)) = next else {
                return first;
            };
            let on_screen = on_screen.get();
            self.expect_turn(number, (!on_screen, number));
            if on_screen {
                return Some(number);
            }
            first.get_or_insert(number);
            asked = number;
        }
    }

    /// Notes when request `number`'s turn is expected.
    fn expect_turn(&self, number: u64, turn: Turn) {
        let mut line = self.line.borrow_mut();
        let Some(place) = line.get_mut(&number).filter(|place| place.turn != turn) else {
            return;
        };
        let mut pool = locked(&self.pool);
        if let Some(waker) = pool.wakers.remove(&place.turn) {
            pool.wakers.insert(turn, waker);
        }
        place.turn = turn;
    }

    /// Has `waker` wake request `number` while it is in line.
    fn wake_with(&self, number: u64, waker: &Waker) {
        let turn = self.line.borrow().get(&number).map(|place| place.turn);
        if let Some(turn) = turn {
            let replaced = locked(&self.pool).wakers.insert(turn, waker.clone());
            drop(replaced);
        }
    }

    /// Takes request `number` out of the line, unless it left it already.
    fn leave(&self, number: u64) -> Option<(Place, Option<Waker>)> {
        let place = self.line.borrow_mut().remove(&number)?;
        let waker = locked(&self.pool).wakers.remove(&place.turn);
        Some((place, waker))
    }

    /// Runs blocking work in a slot held by the worker itself. Dropping
    /// the future cancels its I/O, but cannot release its slot until the
    /// worker actually exits: GIO's blocking tasks outlive their futures.
    pub(crate) async fn blocking<T, F>(&self, work: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&gio::Cancellable) -> T + Send + 'static,
    {
        self.blocking_in_turn(&OnScreen::default(), work).await
    }

    /// Runs blocking work as [`Self::blocking`] does, in a slot taken in
    /// turn ([`Self::take_in_turn`]).
    pub(crate) async fn blocking_in_turn<T, F>(&self, on_screen: &OnScreen, work: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&gio::Cancellable) -> T + Send + 'static,
    {
        let slot = self.take_in_turn(on_screen).await;
        let cancellation = gio::Cancellable::new();
        let _cancel_on_drop = CancelOnDrop(cancellation.clone());
        gio::spawn_blocking(move || {
            let _slot = slot;
            (!cancellation.is_cancelled()).then(|| work(&cancellation))
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::task::Wake;
    use std::time::Duration;

    use super::*;

    /// A scrolled-away request cancels its worker, without making room
    /// for another worker before the first actually stops.
    ///
    /// parity: VIEW-057
    #[gtk::test]
    fn cancelling_a_request_keeps_its_slot_until_the_worker_stops() {
        let pool = Slots::new(1);
        let (started, running) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let mut request = Box::pin(pool.blocking(move |cancel| {
            started.send(cancel.clone()).expect("the caller is waiting");
            let _ = wait.recv_timeout(Duration::from_secs(5));
        }));
        assert!(request
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        let cancellation = running
            .recv_timeout(Duration::from_secs(5))
            .expect("the worker started");

        drop(request);

        assert!(cancellation.is_cancelled());
        assert_eq!(locked(&pool.pool).free, 0, "the worker still owns its slot");
        release.send(()).expect("the worker is still waiting");
        let slot = gtk::glib::MainContext::default().block_on(pool.take());
        drop(slot);
        assert_eq!(
            locked(&pool.pool).free,
            1,
            "the finished worker returned one slot"
        );
    }

    /// A task woken, or not, since it was last polled.
    struct Woken(AtomicBool);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// A tile's request: its future, and whether something woke it.
    struct Request {
        slot: Pin<Box<dyn Future<Output = Slot>>>,
        woken: Arc<Woken>,
    }

    /// Requests for the slots of one pool, each polled only once something
    /// woke it, as the main loop does.
    struct Tiles {
        slots: Rc<Slots>,
        waiting: RefCell<BTreeMap<u64, Request>>,
        on_screen: RefCell<BTreeMap<u64, bool>>,
        /// A request dropped when an item is next asked where it is.
        dropped_while_asking: Cell<Option<u64>>,
        /// The slots taken, in order.
        taken: RefCell<Vec<(u64, Slot)>>,
        polls: Cell<usize>,
        last: Cell<u64>,
    }

    impl Tiles {
        fn new(slots: usize) -> Rc<Self> {
            Rc::new(Self {
                slots: Rc::new(Slots::new(slots)),
                waiting: RefCell::default(),
                on_screen: RefCell::default(),
                dropped_while_asking: Cell::default(),
                taken: RefCell::default(),
                polls: Cell::default(),
                last: Cell::default(),
            })
        }

        /// Asks for a slot for a new tile.
        fn ask(self: &Rc<Self>, on_screen: bool) -> u64 {
            let number = self.last.get() + 1;
            self.last.set(number);
            self.on_screen.borrow_mut().insert(number, on_screen);
            let (tiles, slots) = (Rc::downgrade(self), Rc::clone(&self.slots));
            let place = OnScreen::new(move || {
                let tiles = tiles.upgrade().expect("the test keeps the tiles");
                if let Some(dropped) = tiles.dropped_while_asking.take() {
                    tiles.drop_request(dropped);
                }
                let on_screen = tiles.on_screen.borrow()[&number];
                on_screen
            });
            let request = Request {
                slot: Box::pin(async move { slots.take_in_turn(&place).await }),
                woken: Arc::new(Woken(AtomicBool::new(true))),
            };
            self.waiting.borrow_mut().insert(number, request);
            number
        }

        fn drop_request(&self, number: u64) {
            let request = self.waiting.borrow_mut().remove(&number);
            drop(request);
        }

        /// Polls the requests woken, the latest first when `backwards`,
        /// until none is.
        fn run(&self, backwards: bool) {
            self.poll_at_most(usize::MAX, backwards);
        }

        /// Polls as [`Self::run`] does, `count` times at most.
        fn poll_at_most(&self, count: usize, backwards: bool) {
            for _ in 0..count {
                let is_woken = |(number, request): (&u64, &Request)| {
                    request.woken.0.load(Ordering::SeqCst).then_some(*number)
                };
                let next = {
                    let waiting = self.waiting.borrow();
                    if backwards {
                        waiting.iter().rev().find_map(is_woken)
                    } else {
                        waiting.iter().find_map(is_woken)
                    }
                };
                let Some(number) = next else { return };
                let mut request = self
                    .waiting
                    .borrow_mut()
                    .remove(&number)
                    .expect("it was found above");
                request.woken.0.store(false, Ordering::SeqCst);
                self.polls.set(self.polls.get() + 1);
                let waker = Waker::from(Arc::clone(&request.woken));
                match request.slot.as_mut().poll(&mut Context::from_waker(&waker)) {
                    Poll::Ready(slot) => self.taken.borrow_mut().push((number, slot)),
                    Poll::Pending => {
                        self.waiting.borrow_mut().insert(number, request);
                    }
                }
            }
        }

        /// The first `count` requests waiting in the order of their turns.
        fn next_turns(&self, count: usize) -> Vec<u64> {
            let on_screen = self.on_screen.borrow();
            let mut turns: Vec<_> = self
                .waiting
                .borrow()
                .keys()
                .map(|number| (!on_screen[number], *number))
                .collect();
            turns.sort_unstable();
            turns.truncate(count);
            turns.into_iter().map(|(_, number)| number).collect()
        }

        fn numbers_taken(&self) -> Vec<u64> {
            self.taken.borrow().iter().map(|(number, _)| *number).collect()
        }

        /// Frees the slot taken longest ago.
        fn free_one(&self) {
            let freed = self.taken.borrow_mut().remove(0);
            drop(freed);
        }
    }

    /// A slot freed goes to the first request for a tile on the screen,
    /// however early the others asked, and with none there to the first
    /// that asked; where a tile is counts when the slot is freed, not when
    /// its request asked.
    ///
    /// parity: VIEW-057
    #[test]
    fn tiles_on_the_screen_take_slots_first() {
        let tiles = Tiles::new(1);
        let held = tiles.ask(true);
        tiles.run(false);
        let first = tiles.ask(false);
        let second = tiles.ask(false);
        let on_screen = tiles.ask(true);
        let scrolled_to = tiles.ask(false);
        let scrolled_away = tiles.ask(true);
        tiles.run(false);
        assert_eq!(tiles.numbers_taken(), [held]);

        tiles.on_screen.borrow_mut().insert(scrolled_to, true);
        tiles.on_screen.borrow_mut().insert(scrolled_away, false);
        let mut order = Vec::new();
        for _ in 0..5 {
            tiles.free_one();
            tiles.run(false);
            order.extend(tiles.numbers_taken());
        }
        assert_eq!(order, [on_screen, scrolled_to, first, second, scrolled_away]);
    }

    /// The tiles GTK binds around the screen, and those of the tabs behind,
    /// cost nothing while they wait, however long a share takes to answer:
    /// each is polled once as it asks and once with its slot, and at most
    /// one more is woken for each slot freed.
    ///
    /// parity: VIEW-057
    #[test]
    fn waiting_for_a_slot_wakes_nothing_until_one_is_freed() {
        const TILES: usize = 300;
        let tiles = Tiles::new(2);
        for _ in 0..TILES {
            tiles.ask(false);
        }
        tiles.run(false);
        assert_eq!(tiles.numbers_taken(), [1, 2]);
        assert_eq!(tiles.polls.get(), TILES);

        // As long as several of the looks a timer used to take.
        std::thread::sleep(Duration::from_millis(60));
        tiles.run(false);
        assert_eq!(tiles.polls.get(), TILES, "nothing woke while no slot was free");

        for _ in 2..TILES {
            tiles.free_one();
            tiles.run(false);
        }
        assert!(tiles.waiting.borrow().is_empty());
        assert_eq!(
            tiles.polls.get(),
            TILES + TILES - 2,
            "each slot freed woke the request it went to, and no other"
        );
    }

    /// A tile unbound after a slot freed woke its request, or after that
    /// slot was handed to it, leaves the slot to the next in line.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_request_dropped_once_its_turn_came_passes_the_slot_on() {
        let tiles = Tiles::new(1);
        tiles.ask(true);
        tiles.run(false);
        let woken = tiles.ask(false);
        let next = tiles.ask(false);
        let handed = tiles.ask(false);
        let last = tiles.ask(false);
        tiles.run(false);

        tiles.free_one();
        tiles.drop_request(woken);
        tiles.run(false);
        assert_eq!(tiles.numbers_taken(), [next]);

        // The last in line looks first, and hands the slot to the one
        // before it, whose tile goes before it takes it.
        tiles.free_one();
        tiles.waiting.borrow()[&last]
            .woken
            .0
            .store(true, Ordering::SeqCst);
        tiles.poll_at_most(1, true);
        assert_eq!(locked(&tiles.slots.pool).free, 0);
        assert!(tiles.taken.borrow().is_empty());
        tiles.drop_request(handed);
        tiles.run(false);
        assert_eq!(tiles.numbers_taken(), [last]);
    }

    /// The numbers of a fixed sequence that looks random.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, count: usize) -> usize {
            // SplitMix64.
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let count = u64::try_from(count).expect("a small count");
            usize::try_from((mixed ^ (mixed >> 31)) % count).expect("a small number")
        }

        fn one_in(&mut self, count: usize) -> bool {
            self.below(count) == 0
        }
    }

    /// Whatever tiles are bound, scrolled in and out of view, unbound
    /// while they wait, once woken or once handed a slot, or go away while
    /// another is asked where it is, and however workers end, no slot
    /// stays free while a request waits, and each goes to the request
    /// whose turn it is.
    ///
    /// parity: VIEW-057
    #[test]
    fn no_slot_stays_free_while_a_request_waits() {
        for seed in 0..150 {
            let mut dice = Dice(seed);
            let slots = 1 + dice.below(4);
            let tiles = Tiles::new(slots);
            for step in 0..60 {
                for _ in 0..dice.below(6) {
                    tiles.ask(dice.one_in(3));
                }
                tiles.run(false);

                // What happens before the main loop comes round again.
                let mut workers = Vec::new();
                let mut in_turn = true;
                for _ in 0..dice.below(8) {
                    let waiting: Vec<_> = tiles.waiting.borrow().keys().copied().collect();
                    let any = (!waiting.is_empty()).then(|| waiting[dice.below(waiting.len())]);
                    match (dice.below(8), any) {
                        // The view scrolls, or another tab shows.
                        (0, _) => {
                            for number in waiting {
                                tiles.on_screen.borrow_mut().insert(number, dice.one_in(4));
                            }
                        }
                        // A tab is closed, or a tile unbound.
                        (1, _) if dice.one_in(6) => {
                            for number in waiting {
                                tiles.drop_request(number);
                            }
                        }
                        (1 | 2, Some(number)) => tiles.drop_request(number),
                        (3, Some(number)) => {
                            tiles.dropped_while_asking.set(Some(number));
                            in_turn = false;
                        }
                        // Some requests see to a slot and others do not yet.
                        (4, _) => {
                            tiles.ask(dice.one_in(3));
                            tiles.poll_at_most(1 + dice.below(3), dice.one_in(2));
                            in_turn = false;
                        }
                        // A worker ends, or fails, on its own thread.
                        _ if !tiles.taken.borrow().is_empty() => {
                            let index = dice.below(tiles.taken.borrow().len());
                            let (_, slot) = tiles.taken.borrow_mut().remove(index);
                            let fails = dice.one_in(3);
                            workers.push(std::thread::spawn(move || {
                                let _slot = slot;
                                if fails {
                                    std::panic::resume_unwind(Box::new("the worker failed"));
                                }
                            }));
                        }
                        _ => {}
                    }
                }
                let still_held = tiles.taken.borrow().len();
                let mut turns = tiles.next_turns(slots - still_held);
                // Some workers end while the requests are polled.
                if dice.one_in(2) {
                    tiles.run(dice.one_in(2));
                }
                for worker in workers {
                    let _ = worker.join();
                }
                tiles.run(dice.one_in(2));

                let at = format!("seed {seed}, step {step}");
                let free = locked(&tiles.slots.pool).free;
                assert_eq!(free + tiles.taken.borrow().len(), slots, "{at}: a slot was lost");
                let waiting = tiles.waiting.borrow().len();
                assert!(free == 0 || waiting == 0, "{at}: {free} free, {waiting} waiting");
                assert_eq!(tiles.slots.line.borrow().len(), waiting, "{at}");
                assert_eq!(locked(&tiles.slots.pool).wakers.len(), waiting, "{at}");
                if in_turn {
                    let mut taken = tiles.numbers_taken().split_off(still_held);
                    taken.sort_unstable();
                    turns.sort_unstable();
                    assert_eq!(taken, turns, "{at}: out of turn");
                }
                tiles.dropped_while_asking.set(None);
            }
        }
    }
}
