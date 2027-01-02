// SPDX-License-Identifier: AGPL-3.0-only
//! Whether the user stops on the items a preview shows, or passes them.
//!
//! A preview waits a moment before it reads its item, so that holding an
//! arrow key reads the one it stops on and not each one on the way. But an
//! item chosen after a pause is not one of many passed: it is read at once,
//! and the moment is used the other way round, to keep a placeholder from
//! flashing up before what was read.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// How long after the item before one counts as chosen on its own. Longer
/// than a held key waits before it repeats (660 ms in X, 600 in Plasma, 500
/// in GNOME), so the second item of a held key is one of those passed.
const PAUSE: Duration = Duration::from_millis(700);

/// How an item came to be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pace {
    /// As the first one since the preview was shown, which may not be laid
    /// out yet.
    First,
    /// On its own, after a pause.
    Chosen,
    /// Right after another.
    Passing,
}

/// When a preview last changed its item.
#[derive(Debug, Default)]
pub(super) struct SelectionRest(Cell<Option<Instant>>);

impl SelectionRest {
    /// Another item is shown now.
    pub(super) fn next(&self) -> Pace {
        self.next_at(Instant::now())
    }

    fn next_at(&self, now: Instant) -> Pace {
        match self.0.replace(Some(now)) {
            None => Pace::First,
            Some(before) if now.saturating_duration_since(before) >= PAUSE => Pace::Chosen,
            Some(_) => Pace::Passing,
        }
    }

    /// The next item is one of many passed, as another preview that showed
    /// the one before knows.
    pub(super) fn pass(&self) {
        self.0.set(Some(Instant::now()));
    }

    /// The preview was hidden.
    pub(super) fn forget(&self) {
        self.0.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_items_of_a_held_key_are_passed_from_the_second_on() {
        let rest = SelectionRest::default();
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        assert_eq!(rest.next_at(at(0)), Pace::First);
        assert_eq!(rest.next_at(at(2000)), Pace::Chosen, "the key is pressed");
        assert_eq!(rest.next_at(at(2660)), Pace::Passing, "it begins to repeat");
        assert_eq!(rest.next_at(at(2690)), Pace::Passing);
        assert_eq!(rest.next_at(at(3400)), Pace::Chosen);
        rest.forget();
        assert_eq!(rest.next_at(at(9000)), Pace::First);
    }
}
