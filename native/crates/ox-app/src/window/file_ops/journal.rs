// SPDX-License-Identifier: AGPL-3.0-only
//! Undo (Ctrl+Z) and Redo (Ctrl+Shift+Z, Ctrl+Y) (OPS-029, OPS-031).
//!
//! New in the native app; the Python app had neither. The journal belongs
//! to the application ([`crate::app_context::AppContext`]), as Dolphin's
//! undo manager does, so Undo in any window reverses the newest operation
//! of any window. A step is taken from the journal before its reversal
//! runs, so two windows can never take the same one; a reversal refused
//! before it changed anything goes back, and Cancel leaves what was not
//! reversed as the next step, beside what was, which the other command
//! takes back. A change nothing can take back, as a permanent delete
//! or one inside an archive, is a step too: Undo stops at it and says so, and only the next Undo goes on with the step before it.
//! Each reversal runs as the
//! window's one operation, with the transfer panel and Cancel, and reuses
//! the safety rules of the operation that reverses it (see
//! [`ox_core::ops::undo`]). The commands are labelled with the operation
//! they reverse ("Undo Rename"). Before Undo moves copies to the Trash
//! that were changed after the copy, it asks, as Dolphin does (OPS-030).
//! A Replace that overwrote files, as Windows 11 does and as Replace does
//! here with "When replacing a file, move the old one to the Recycle Bin"
//! off, can't bring them back: Undo says so plainly first (OPS-028).
//! Items that cannot go to the Recycle Bin, as on a share, are deleted
//! permanently only after Delete's own question there (OPS-016). An Undo
//! that brings items back from the Recycle Bin onto names that are taken
//! again asks "Replace or Skip Files", as Restore there does (OPS-041).

use std::collections::HashSet;

use ox_core::ops::{
    changed_copies_except, items_still_there, merge_results, note_chosen_items, plan_delete, removed_by_undo,
    reverse_deleting, trashed_items_for_taken_names, FinalChange, JournalDirection, JournalEntry,
    OperationContext, OpsError, Reversal, TransferOutcome, TrashedItems, UndoRecord, STOPPED_TITLE,
};
use ox_core::transfer::{Cancellation, ChosenItems, TransferResult};

use gtk::subclass::prelude::*;

use super::unfinished::mark_folders_of;
use super::FileCommand;
use crate::dialog::{self, Dialog};
use crate::window::BrowserWindow;
use crate::window::ButtonStyle;

/// The title of the question before Undo moves changed copies to the
/// Trash (Dolphin's "Undo File Copy Confirmation").
const UNDO_COPY_TITLE: &str = crate::i18n::message_id("Undo copy?");

/// What the user said when Undo named the files a Replace overwrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverwrittenAnswer {
    /// The step overwrote nothing: nothing was said.
    Nothing,
    /// The step does nothing more, and the user was told with OK.
    Told,
    /// The user chose to undo the rest of the step.
    UndoTheRest,
    /// The user cancelled: the step stays to undo.
    Cancelled,
}

/// A step reversed, and the items to select afterwards.
struct Reversed {
    reversal: Reversal,
    select: Vec<String>,
}

/// One step for what a cancelled Undo of a delete left in both of its
/// parts, `first` and `then`.
fn left_of_both(first: Option<UndoRecord>, then: Option<UndoRecord>) -> Option<UndoRecord> {
    match (first, then) {
        (
            Some(UndoRecord::Trash {
                mut original_paths,
                trashed_since,
                files,
            }),
            Some(UndoRecord::Trash {
                original_paths: more, ..
            }),
        ) => {
            original_paths.extend(more);
            Some(UndoRecord::Trash {
                original_paths,
                trashed_since,
                files,
            })
        }
        (first, then) => first.or(then),
    }
}

/// One record that takes back both `first` and `then`, the reversals of
/// one step of the journal, so its Redo (or Undo) covers every item.
fn joined(first: Option<UndoRecord>, then: Option<UndoRecord>) -> Option<UndoRecord> {
    match (first, then) {
        (None, record) | (record, None) => record,
        (Some(UndoRecord::Restore { mut restored }), Some(UndoRecord::Restore { restored: more })) => {
            restored.extend(more);
            Some(UndoRecord::Restore { restored })
        }
        (
            Some(first),
            Some(UndoRecord::Replace {
                operation,
                mut steps,
                replaced,
                replaced_files,
                replaced_since,
                overwritten,
            }),
        ) => {
            steps.insert(0, first);
            Some(UndoRecord::Replace {
                operation,
                steps,
                replaced,
                replaced_files,
                replaced_since,
                overwritten,
            })
        }
        (Some(first), Some(then)) => Some(UndoRecord::Replace {
            operation: then.operation(),
            steps: vec![first, then],
            replaced: Vec::new(),
            replaced_files: ox_core::transfer::TrashedFiles::default(),
            replaced_since: 0,
            overwritten: Vec::new(),
        }),
    }
}

/// The command that walks the journal in `direction`.
const fn command_for(direction: JournalDirection) -> FileCommand {
    match direction {
        JournalDirection::Undo => FileCommand::Undo,
        JournalDirection::Redo => FileCommand::Redo,
    }
}

impl BrowserWindow {
    /// Undo or Redo: reverses the newest step in `direction`.
    pub(crate) async fn walk_journal(&self, direction: JournalDirection) {
        if !self.allows(command_for(direction)) {
            return;
        }
        if self.stops_at_a_final_change(direction).await {
            return;
        }
        let Some(step) = self.context().take_journal_step(direction) else {
            return;
        };
        let mut delete_permanently = Vec::new();
        let mut chosen = ChosenItems::default();
        if direction == JournalDirection::Undo {
            match self.tell_what_undo_cannot_bring_back(&step).await {
                OverwrittenAnswer::Nothing | OverwrittenAnswer::UndoTheRest => {}
                OverwrittenAnswer::Cancelled => {
                    self.context().put_back_journal_step(direction, step);
                    return;
                }
                // Nothing else to undo: the step is used up, so the next
                // Undo reverses the operation before it.
                OverwrittenAnswer::Told => return,
            }
            // What Undo removes is what the user is asked about.
            chosen = note_chosen_items(removed_by_undo(&step.record)).await;
            let Some(without_recycle_bin) = self.confirm_undo_without_recycle_bin(&step).await else {
                self.context().put_back_journal_step(direction, step);
                return;
            };
            // The permanent delete was just confirmed with the item's
            // details; the Recycle Bin question is for the others.
            if !self
                .confirm_undoing_changed_copies(&step, &without_recycle_bin)
                .await
            {
                self.context().put_back_journal_step(direction, step);
                return;
            }
            delete_permanently = without_recycle_bin;
        }
        let label = format!("{}…", step.label(direction));
        let Some(mut context) = self.begin_operation(&label) else {
            self.context().put_back_journal_step(direction, step);
            return;
        };
        context.chosen = chosen;
        // A player of a file the reversal renames, moves back or deletes
        // stops before it starts.
        let _players = crate::media_player::hold_players_within(&step.record.locations()).await;
        #[cfg(test)]
        crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
        let outcome = self.reverse_step(&step, &delete_permanently, &context).await;
        self.end_operation();
        match outcome {
            Ok(Reversed { reversal, select }) => {
                let operation = step.operation;
                // Cancelled: what was not reversed stays the next step.
                if let Some(record) = reversal.remaining {
                    self.context()
                        .put_back_journal_step(direction, JournalEntry { record, ..step });
                }
                self.context()
                    .record_reversal(direction, operation, reversal.inverse);
                // Each failure was asked about while the reversal ran:
                // nothing more is said, as in Windows Explorer.
                self.show_result(select, &self.running_operation_start());
            }
            Err(error) => {
                self.context().put_back_journal_step(direction, step);
                self.show_result(Vec::new(), &self.running_operation_start());
                if error.is_cancelled() {
                    return;
                }
                dialog::show_message(
                    self,
                    ox_core::i18n::gettext_static(STOPPED_TITLE),
                    &error.to_string(),
                )
                .await;
            }
        }
    }

    /// Reverses `step` as the operation of `context`. Items that come back
    /// from the Recycle Bin onto a name that is taken now are restored as
    /// Restore restores them, which asks about each taken name; the user's
    /// answers are taken back by Redo with the rest.
    async fn reverse_step(
        &self,
        step: &JournalEntry,
        delete_permanently: &[String],
        context: &OperationContext,
    ) -> Result<Reversed, OpsError> {
        let _mark = mark_folders_of(&step.record.locations());
        let taken = trashed_items_for_taken_names(&step.record, &context.cancel).await?;
        let Some(TrashedItems { items, gone }) = taken else {
            let progress = self.progress_reporter(&context.cancel);
            let reversal = reverse_deleting(&step.record, delete_permanently, context, progress).await?;
            let select = reversal.result.done.clone();
            return Ok(Reversed { reversal, select });
        };
        let mut earlier = Reversal::default();
        if let Some(gone) = gone {
            // Each is looked up again, as the Recycle Bin may list an item
            // late: one there now comes back and Redo takes it too; each
            // other one is asked about, as no longer in the Recycle Bin.
            let progress = self.progress_reporter(&context.cancel);
            earlier = reverse_deleting(&gone, &[], context, progress).await?;
        }
        // What stays to undo when the user cancels: the items not back.
        let waiting = |restored: &TransferResult| {
            let UndoRecord::Trash {
                original_paths: deleted,
                trashed_since,
                files,
            } = &step.record
            else {
                return None;
            };
            let left: HashSet<_> = items
                .iter()
                .filter(|item| !restored.done.contains(&item.uri))
                .map(|item| &item.original_path)
                .collect();
            let left: Vec<_> = deleted
                .iter()
                .filter(|path| left.contains(path))
                .cloned()
                .collect();
            (!left.is_empty()).then_some(UndoRecord::Trash {
                original_paths: left,
                trashed_since: *trashed_since,
                files: files.clone(),
            })
        };
        if earlier.result.cancelled || items.is_empty() {
            let select = earlier.result.done.clone();
            if earlier.result.cancelled {
                earlier.remaining =
                    left_of_both(earlier.remaining.take(), waiting(&TransferResult::default()));
            }
            return Ok(Reversed {
                reversal: earlier,
                select,
            });
        }
        // Each is restored only while its address still holds the item
        // found, as Undo of a delete onto a free name checks too.
        let uris: Vec<String> = items.iter().map(|item| item.uri.clone()).collect();
        let items = items.iter().cloned().map(Into::into).collect();
        let restored = match self.restore_asking(&uris, None, items, context).await {
            // Cancelled before the first one came back; the items above did.
            Err(error) if error.is_cancelled() => TransferOutcome {
                result: TransferResult {
                    cancelled: true,
                    ..TransferResult::default()
                },
                ..TransferOutcome::default()
            },
            outcome => outcome?,
        };
        let remaining = if restored.result.cancelled || context.cancel.is_cancelled() {
            left_of_both(earlier.remaining, waiting(&restored.result))
        } else {
            None
        };
        let mut select = earlier.result.done.clone();
        select.extend(restored.created);
        let mut result = earlier.result;
        merge_results(&mut result, restored.result);
        Ok(Reversed {
            reversal: Reversal {
                result,
                inverse: joined(earlier.inverse, restored.undo),
                remaining,
            },
            select,
        })
    }

    /// Whether nothing can take back the next step: says so, with OK alone,
    /// and does nothing else, as for a Replace that only overwrote files.
    /// The step is used up then, so the next Undo goes on with the one
    /// before it, which the message names.
    async fn stops_at_a_final_change(&self, direction: JournalDirection) -> bool {
        let Some((step, change, before)) = self.context().final_change_ahead(direction) else {
            return false;
        };
        let mut said = self.final_change_text(&change);
        if let Some(before) = before {
            said.push(' ');
            said.push_str(&ox_core::i18n::format_message(
                "Use Undo again to go on with the step before that: “{step}”.",
                &[("step", &before)],
            ));
        }
        let dialog = Dialog::message_box(self, &step.label(direction), &said);
        dialog.add_button(&ox_core::i18n::gettext("OK"), ButtonStyle::Accent);
        dialog.open();
        dialog.next_response().await;
        dialog.finish();
        self.context().forget_journal_step(&step);
        true
    }

    /// What Undo says of `change`.
    fn final_change_text(&self, change: &FinalChange) -> String {
        match change {
            FinalChange::InArchive { archive_uri } => {
                let name = self.imp().locations.borrow().base_name(archive_uri);
                ox_core::i18n::format_message(
                    "Undo can't take back the changes inside “{name}”.",
                    &[("name", &name)],
                )
            }
            FinalChange::Deleted => ox_core::i18n::gettext(
                "Permanently deleted items are gone for good, so they can't come back.",
            ),
            FinalChange::Formatted => ox_core::i18n::gettext(
                "Formatting erased everything on the drive, so there is nothing to bring back.",
            ),
            FinalChange::Properties => ox_core::i18n::gettext(
                "The old properties were not saved, so Undo can't bring them back. You can change \
                     them again in Properties.",
            ),
            FinalChange::Rotated => ox_core::i18n::gettext(
                "Undo doesn't work for rotated pictures, because the files were saved again. Rotate them \
                     the other way instead.",
            ),
        }
    }

    /// Says that Undo of `step` can't bring back the files its Replace
    /// overwrote, as Windows 11 overwrites them: with OK alone when there
    /// is nothing else to undo, else asking whether to undo the rest.
    async fn tell_what_undo_cannot_bring_back(&self, step: &JournalEntry) -> OverwrittenAnswer {
        let overwritten = step.record.overwritten();
        let Some(first) = overwritten.first() else {
            return OverwrittenAnswer::Nothing;
        };
        let said = if overwritten.len() == 1 {
            let name = gtk::prelude::FileExt::basename(&gtk::gio::File::for_uri(first))
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            ox_core::i18n::format_message(
                "“{name}” was replaced, so Undo can't bring back the old file.",
                &[("name", &name)],
            )
        } else {
            // Through ngettext, so each count takes its language's form.
            let count = overwritten.len();
            ox_core::i18n::ngettext(
                "{count} file was replaced, so Undo can't bring back the old file.",
                "{count} files were replaced, so Undo can't bring back the old files.",
                u64::try_from(count).unwrap_or(u64::MAX),
            )
            .replace("{count}", &count.to_string())
        };
        let title = step.label(JournalDirection::Undo);
        // A Windows message box, as the app's other file questions are:
        // the caption names the step, the icon stands beside the words.
        if !step.record.undoes_more_than_overwrites() {
            let dialog = Dialog::message_box(self, &title, &said);
            dialog.add_button(&ox_core::i18n::gettext("OK"), ButtonStyle::Accent);
            dialog.open();
            dialog.next_response().await;
            dialog.finish();
            return OverwrittenAnswer::Told;
        }
        let message = format!("{said} {}", ox_core::i18n::gettext("Undo the rest anyway?"));
        let dialog = Dialog::message_box(self, &title, &message);
        let undo = dialog.add_button(ox_core::i18n::gettext_static("Undo"), ButtonStyle::Accent);
        dialog.add_cancel_button();
        dialog.open();
        let answer = dialog.next_response().await;
        dialog.finish();
        if answer == Some(undo) {
            OverwrittenAnswer::UndoTheRest
        } else {
            OverwrittenAnswer::Cancelled
        }
    }

    /// The items Undo of `step` removes that cannot go to the Recycle
    /// Bin, as on a share, once the user agreed to delete them
    /// permanently with Delete's own question there ("Are you sure you
    /// want to permanently delete this file?"); empty when every item can
    /// go to the Recycle Bin. `None` when the user answered No.
    async fn confirm_undo_without_recycle_bin(&self, step: &JournalEntry) -> Option<Vec<String>> {
        let removed = removed_by_undo(&step.record);
        if removed.is_empty() {
            return Some(Vec::new());
        }
        // Only a cancellation fails the plan, and nothing cancels it here.
        let plan = plan_delete(&super::delete::named_items(removed), &Cancellation::new())
            .await
            .ok()?;
        // One that is gone counts as one without a Recycle Bin, but there is
        // nothing to delete: the Undo itself says it could not be found.
        let to_delete = items_still_there(plan.to_delete).await;
        if to_delete.is_empty() {
            return Some(Vec::new());
        }
        let items = super::delete::named_items(to_delete.clone());
        self.confirms_permanent_delete(&items).await.then_some(to_delete)
    }

    /// True when Undo may move the copies of `step` to the Trash: none
    /// was modified after the copy, or the user confirmed (OPS-030).
    async fn confirm_undoing_changed_copies(&self, step: &JournalEntry, deleted: &[String]) -> bool {
        let changed = changed_copies_except(&step.record, step.recorded_at, deleted).await;
        let Some(first) = changed.first() else {
            return true;
        };
        let message = if changed.len() == 1 {
            ox_core::i18n::format_message(
                "“{first}” may have changed after it was copied. Undo moves it to the Recycle Bin anyway?",
                &[("first", first)],
            )
        } else {
            ox_core::i18n::format_message("{len} copies, such as “{first}”, may have changed after they were copied. Undo moves them to the Recycle Bin anyway?", &[("len", &changed.len().to_string()), ("first", first)])
        };
        let dialog = Dialog::new(self, ox_core::i18n::gettext_static(UNDO_COPY_TITLE), &message);
        dialog.add_cancel_button();
        dialog.add_button(ox_core::i18n::gettext_static("Undo copy"), ButtonStyle::Accent);
        dialog.open();
        let confirmed = dialog.next_response().await.is_some();
        if confirmed {
            dialog.finish();
        }
        confirmed
    }

    /// The label of the Undo or Redo command now, such as "Undo Rename",
    /// or its plain name while it has nothing to do.
    pub(crate) fn journal_label(&self, direction: JournalDirection) -> String {
        self.context()
            .journal_label(direction)
            .unwrap_or_else(|| direction.command_name().to_owned())
    }
}

#[cfg(test)]
mod tests {
    /// How many old files Undo can't bring back is said through
    /// `ngettext`, so a translation can give each count its own form: the
    /// message template has the plural.
    ///
    /// parity: OPS-028
    #[test]
    fn the_count_of_replaced_files_has_plural_forms() {
        let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../po/openxplorer.pot");
        let template = std::fs::read_to_string(template).expect("the message template");
        let plural = "msgid \"{count} file was replaced, so Undo can't bring back the old file.\"\n\
                      msgid_plural \"{count} files were replaced, so Undo can't bring back the old files.\"";
        assert!(template.contains(plural), "a plural entry in the template");
    }

    use ox_core::ops::{Operation, UndoRecord};

    fn restore(uris: &[&str]) -> UndoRecord {
        UndoRecord::Restore {
            restored: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        }
    }

    /// Redo after an Undo of a delete takes back every item that came
    /// back: those looked up again as no longer in the Recycle Bin and
    /// found after all, and those restored past "Replace or Skip Files".
    ///
    /// parity: OPS-029, OPS-031
    #[test]
    fn redo_takes_back_the_items_of_both_parts_of_the_undo() {
        let (late, asked) = ("file:///tmp/example/late.txt", "file:///tmp/example/asked.txt");
        assert_eq!(super::joined(None, None), None);
        assert_eq!(
            super::joined(Some(restore(&[late])), None),
            Some(restore(&[late]))
        );
        assert_eq!(
            super::joined(None, Some(restore(&[asked]))),
            Some(restore(&[asked]))
        );
        assert_eq!(
            super::joined(Some(restore(&[late])), Some(restore(&[asked]))),
            Some(restore(&[late, asked]))
        );
        let replaced = UndoRecord::Replace {
            operation: Operation::Restore,
            steps: vec![restore(&[asked])],
            replaced: vec![std::path::PathBuf::from("/tmp/example/asked.txt")],
            replaced_files: ox_core::transfer::TrashedFiles::default(),
            replaced_since: 7,
            overwritten: Vec::new(),
        };
        assert_eq!(
            super::joined(Some(restore(&[late])), Some(replaced)),
            Some(UndoRecord::Replace {
                operation: Operation::Restore,
                steps: vec![restore(&[late]), restore(&[asked])],
                replaced: vec![std::path::PathBuf::from("/tmp/example/asked.txt")],
                replaced_files: ox_core::transfer::TrashedFiles::default(),
                replaced_since: 7,
                overwritten: Vec::new(),
            })
        );
    }
}
