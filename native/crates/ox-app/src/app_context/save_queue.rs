// SPDX-License-Identifier: AGPL-3.0-only
//! Small files saved off the main thread, one after another in the order
//! they were asked for.
//!
//! A save waits for the disk twice (the file, then its folder), which takes
//! long while the disk is busy. As the open tabs are
//! (`window/session_restore.rs`), these files are saved on a GIO worker
//! thread, one save at a time, and the main thread waits for them only
//! when it must: before it reads such a file again, and before the app or
//! the session ends ([`SaveQueue::finish`]).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gtk::gio;

/// One save; what it does about a failure is its own business.
type Save = Box<dyn FnOnce() + Send>;

/// The saves not made yet.
#[derive(Default)]
pub(crate) struct SaveQueue {
    /// The saves nobody has begun, the oldest first. Locked only to add or
    /// take one, never while one runs.
    waiting: Mutex<VecDeque<Save>>,
    /// Held while saves are taken and run, so they never overlap or
    /// overtake each other.
    turn: Mutex<()>,
}

impl std::fmt::Debug for SaveQueue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SaveQueue")
            .field("waiting", &lock(&self.waiting).len())
            .finish_non_exhaustive()
    }
}

impl SaveQueue {
    /// Runs `save` on a worker thread after every save added before it.
    pub(crate) fn add(self: &Arc<Self>, save: impl FnOnce() + Send + 'static) {
        lock(&self.waiting).push_back(Box::new(save));
        let queue = Arc::clone(self);
        gio::spawn_blocking(move || queue.finish());
    }

    /// Returns once every save added so far was made, running those that
    /// have not begun on this thread.
    pub(crate) fn finish(&self) {
        let _turn = lock(&self.turn);
        while let Some(save) = self.next() {
            save();
        }
    }

    /// Whether every save added so far was made. Stays so until the caller
    /// adds one, as only the main thread does.
    pub(crate) fn is_idle(&self) -> bool {
        // A save leaves `waiting` only while `turn` is held.
        lock(&self.waiting).is_empty()
            && !matches!(self.turn.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    /// Takes the oldest save that has not begun.
    fn next(&self) -> Option<Save> {
        lock(&self.waiting).pop_front()
    }
}

/// Locks `mutex`, also after a save panicked.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// While one save waits for the disk, later ones are added at once and
    /// wait their turn; `finish` returns after the last, in order.
    #[test]
    fn saves_run_in_order_and_finish_waits_for_the_one_on_the_disk() {
        let queue = Arc::new(SaveQueue::default());
        let made = Arc::new(Mutex::new(Vec::new()));
        let (begun, has_begun) = mpsc::channel();
        let (disk_answers, disk) = mpsc::channel::<()>();
        let first = Arc::clone(&made);
        queue.add(move || {
            begun.send(()).expect("the test listens");
            disk.recv().expect("the disk answers");
            lock(&first).push(0);
        });
        has_begun.recv().expect("the first save begins on a worker");

        for number in 1..20 {
            let made = Arc::clone(&made);
            queue.add(move || lock(&made).push(number));
        }
        assert!(lock(&made).is_empty(), "none overtakes the one on the disk");
        assert!(!queue.is_idle());
        disk_answers.send(()).expect("the save waits for it");
        queue.finish();

        assert_eq!(*lock(&made), (0..20).collect::<Vec<_>>());
        assert!(lock(&queue.waiting).is_empty());
    }
}
