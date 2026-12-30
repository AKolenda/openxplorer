// SPDX-License-Identifier: AGPL-3.0-only
//! What the file operations of every window share: the undo journal
//! (OPS-029, OPS-031). Their previous-versions protection (XFER-020) is
//! [`super::previous_versions`]'s.
//!
//! The Python app had no Undo. Like Dolphin's undo manager, the journal
//! here belongs to the application: Undo in any window reverses the newest
//! operation of any window, and every window hears `journal-changed` to
//! relabel its Undo and Redo commands.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::{FinalChange, JournalDirection, JournalEntry, Operation, UndoRecord};

use super::{AppContext, JOURNAL_CHANGED};

impl AppContext {
    /// The label of the Undo or Redo command, such as `Undo Rename`;
    /// `None` while it has nothing to do.
    pub(crate) fn journal_label(&self, direction: JournalDirection) -> Option<String> {
        self.imp().undo_journal.borrow().label(direction)
    }

    /// Remembers a finished operation for Undo.
    pub(crate) fn record_operation(&self, record: UndoRecord) {
        crate::thumbnails::follow_moves(record.moved_items());
        self.imp().undo_journal.borrow_mut().record(record);
        self.notify_journal_changed();
    }

    /// Takes the step Undo or Redo carries out now, so no other window
    /// takes it too.
    pub(crate) fn take_journal_step(&self, direction: JournalDirection) -> Option<JournalEntry> {
        let step = self.imp().undo_journal.borrow_mut().take(direction);
        self.notify_journal_changed();
        step
    }

    /// Remembers that files were changed in a way nothing can take back, so
    /// Undo stops there and says so.
    pub(crate) fn record_final(&self, change: FinalChange) {
        self.record_operation(UndoRecord::Final { change });
    }

    /// The step `direction` takes next when nothing can take it back, what
    /// it changed, and the label of the step before it, if any.
    pub(crate) fn final_change_ahead(
        &self,
        direction: JournalDirection,
    ) -> Option<(JournalEntry, FinalChange, Option<String>)> {
        let journal = self.imp().undo_journal.borrow();
        let step = journal.next(direction)?;
        let UndoRecord::Final { change } = &step.record else {
            return None;
        };
        Some((step.clone(), change.clone(), journal.label_after_next(direction)))
    }

    /// Forgets the change the user was told Undo cannot take back.
    pub(crate) fn forget_journal_step(&self, step: &JournalEntry) {
        self.imp().undo_journal.borrow_mut().forget(step);
        self.notify_journal_changed();
    }

    /// Returns a step whose reversal was refused before anything changed,
    /// or the rest of one the user cancelled.
    pub(crate) fn put_back_journal_step(&self, direction: JournalDirection, step: JournalEntry) {
        self.imp().undo_journal.borrow_mut().put_back(direction, step);
        self.notify_journal_changed();
    }

    /// Records what a reversal in `direction` did, so the other command
    /// can take it back.
    pub(crate) fn record_reversal(
        &self,
        direction: JournalDirection,
        operation: Operation,
        inverse: Option<UndoRecord>,
    ) {
        // What the reversal did is what its inverse would undo.
        if let Some(inverse) = &inverse {
            crate::thumbnails::follow_moves(inverse.moved_items());
        }
        let mut journal = self.imp().undo_journal.borrow_mut();
        journal.record_reversal(direction, operation, inverse);
        drop(journal);
        self.notify_journal_changed();
    }

    fn notify_journal_changed(&self) {
        self.emit_by_name::<()>(JOURNAL_CHANGED, &[]);
    }

    /// Calls `callback` whenever Undo or Redo would now do something else.
    pub(crate) fn connect_journal_changed(&self, callback: impl Fn() + 'static) -> glib::SignalHandlerId {
        self.connect_local(JOURNAL_CHANGED, false, move |_| {
            callback();
            None
        })
    }
}
