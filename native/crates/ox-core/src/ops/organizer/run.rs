// SPDX-License-Identifier: AGPL-3.0-only
//! Running a preview the user saw: every move and copy goes through the
//! transfer engine with its safety rules, as one operation that one Undo
//! reverses.
//!
//! Before anything changes, each file is checked again: one that is gone,
//! no longer a regular file, or of another size or date than the preview
//! showed is left alone. The year and month folders a date rule needs are
//! made, never over an item. The files then go, folder by folder, with
//! their rules' Skip or Keep both; the organizer has no Replace, so it
//! never overwrites. Undo moves the moved files back, sends the copies to
//! the Recycle Bin, then removes the folders it made while they are empty.

use gio::prelude::*;

use super::plan::{OrganizePreview, PlannedAction};
use crate::location::ItemKind;
use crate::ops::context::{on_worker, OperationContext};
use crate::ops::create::{create_item_blocking, existing_folder};
use crate::ops::results::{merge_results, AskedItem, ItemQuestions};
use crate::ops::run_transfer::{gio_transfer_engine, run_on_engine};
use crate::ops::undo::{Operation, UndoRecord};
use crate::ops::{OpsError, TransferOutcome, TransferRequest};
use crate::transfer::{ConflictPolicy, Progress, TransferMode, TransferResult};

/// Carries out the actions of `preview` that run ([`PlannedAction::runs`]),
/// sending throttled progress to `progress` on the worker thread. Cancel
/// through `context`; files already moved or copied stay so, and Undo
/// still reverses them.
///
/// # Errors
///
/// Only the cancellation before anything started; every file's failure is
/// in [`TransferOutcome::result`].
pub async fn run_organizer(
    preview: &OrganizePreview,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferOutcome, OpsError> {
    let actions: Vec<PlannedAction> = preview
        .actions
        .iter()
        .filter(|action| action.runs())
        .cloned()
        .collect();
    let context = context.clone();
    on_worker(move || run_blocking(&actions, &context, progress)).await
}

/// [`run_organizer`] on the calling thread.
fn run_blocking(
    actions: &[PlannedAction],
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferOutcome, OpsError> {
    context.cancel.check()?;
    let mut total = TransferResult::default();
    let mut made_folders: Vec<String> = Vec::new();
    let mut ready: Vec<&PlannedAction> = Vec::new();
    // A file left alone is asked about in the progress window, as every
    // failed item of a copy or move is (OPS-047), worded for its own mode;
    // "Do this for all current items" carries over from one to the next.
    let mut skip_all = false;
    for (index, action) in actions.iter().enumerate() {
        if total.cancelled || context.cancel.is_cancelled() {
            total.cancelled = true;
            break;
        }
        let item = AskedItem {
            name: &action.name,
            uri: &action.source_uri,
            more_items: index + 1 < actions.len(),
        };
        let mut questions = ItemQuestions::new(context, mode_of(action.moves)).skipping_all(skip_all);
        let checked = questions.run(&mut total, item, || {
            still_as_previewed(action)?;
            make_folders(&action.new_folders, &mut made_folders, context)
        });
        skip_all = questions.skips_all();
        if checked.is_some() {
            ready.push(action);
        }
    }
    let mut engine = gio_transfer_engine(context, progress);
    let mut created = Vec::new();
    let mut steps = Vec::new();
    for group in groups(&ready) {
        if total.cancelled || context.cancel.is_cancelled() {
            total.cancelled = true;
            break;
        }
        let request = TransferRequest {
            mode: group.mode,
            uris: group.uris,
            destination_folder: Some(group.destination_folder),
            policy: group.policy,
        };
        match run_on_engine(&mut engine, &request, context) {
            Ok(outcome) => {
                created.extend(outcome.created);
                steps.extend(outcome.undo);
                merge_results(&mut total, outcome.result);
            }
            Err(error) => {
                // A refusal of the whole group, such as a protected
                // destination or too little room in it, is about the
                // destination folder, as a paste's "Operation stopped" is.
                let destination = request.destination_folder.unwrap_or_default();
                let name = gio::File::for_uri(&destination).basename().unwrap_or_default();
                let item = AskedItem {
                    name: &name.to_string_lossy(),
                    uri: &destination,
                    more_items: false,
                };
                ItemQuestions::new(context, request.mode)
                    .skipping_all(skip_all)
                    .tell(&mut total, item, &error);
            }
        }
    }
    let made_folders = remove_empty_folders(made_folders, context);
    Ok(TransferOutcome {
        result: total,
        created,
        undo: undo_record(steps, made_folders),
    })
}

/// Removes, innermost first, each folder of `made` the run left empty
/// because its files failed or were skipped, and returns the others that
/// are still folders, innermost first. Only an empty folder is removed, so
/// an item another program put there or in its place is never touched.
fn remove_empty_folders(mut made: Vec<String>, context: &OperationContext) -> Vec<String> {
    // Innermost first: a month folder before its year folder.
    made.sort_by_key(|folder| std::cmp::Reverse(folder.matches('/').count()));
    made.into_iter()
        .filter(|folder| {
            let file = gio::File::for_uri(folder);
            let is_folder = file
                .query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
                == gio::FileType::Directory;
            let removed = is_folder
                && !holds_anything(folder)
                && context.protection.check(folder).is_ok()
                && file.delete(gio::Cancellable::NONE).is_ok();
            // Something other than a folder there now is not ours to undo.
            is_folder && !removed
        })
        .collect()
}

/// Checks that the file of `action` is still the one the preview showed.
fn still_as_previewed(action: &PlannedAction) -> Result<(), OpsError> {
    let changed = || {
        OpsError::failed(crate::i18n::gettext(
            "The file changed after the preview, so it was left where it is.",
        ))
    };
    let info = gio::File::for_uri(&action.source_uri).query_info(
        "standard::type,standard::size,time::modified",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    )?;
    let size = u64::try_from(info.size()).unwrap_or(0);
    let modified = info.modification_date_time().map(|time| time.to_unix());
    if info.file_type() != gio::FileType::Regular || size != action.size || modified != action.modified {
        return Err(changed());
    }
    Ok(())
}

/// Makes each of `folders` that is still missing, the outer one first,
/// adding those it made to `made`. One that exists by now is entered, as
/// long as it is a folder; nothing is ever made over an item.
fn make_folders(
    folders: &[String],
    made: &mut Vec<String>,
    context: &OperationContext,
) -> Result<(), OpsError> {
    for folder in folders {
        if made.contains(folder) {
            continue;
        }
        let file = gio::File::for_uri(folder);
        let parent = file
            .parent()
            .map(|parent| parent.uri().to_string())
            .ok_or_else(|| OpsError::failed(crate::i18n::gettext("The folder cannot be made.")))?;
        let name = file
            .basename()
            .and_then(|name| name.to_str().map(str::to_owned))
            .ok_or_else(|| OpsError::failed(crate::i18n::gettext("The folder cannot be made.")))?;
        match create_item_blocking(&parent, &name, ItemKind::Folder, context) {
            Ok(_) => made.push(folder.clone()),
            Err(OpsError::Exists(message)) => {
                existing_folder(&parent, &name).ok_or(OpsError::Exists(message))?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The engine's mode for a file that `moves`, or else is copied.
fn mode_of(moves: bool) -> TransferMode {
    if moves {
        TransferMode::Move
    } else {
        TransferMode::Copy
    }
}

/// One run of the engine: the files that go the same way into one folder.
struct Group {
    mode: TransferMode,
    destination_folder: String,
    policy: ConflictPolicy,
    uris: Vec<String>,
}

/// `actions` grouped by how and where their files go, in the order each
/// group first appears.
fn groups(actions: &[&PlannedAction]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for action in actions {
        let mode = mode_of(action.moves);
        let policy = action.conflict_choice.policy();
        let existing = groups.iter_mut().find(|group| {
            group.mode == mode
                && group.policy == policy
                && group.destination_folder == action.destination_folder
        });
        match existing {
            Some(group) => group.uris.push(action.source_uri.clone()),
            None => groups.push(Group {
                mode,
                destination_folder: action.destination_folder.clone(),
                policy,
                uris: vec![action.source_uri.clone()],
            }),
        }
    }
    groups
}

/// The one record Undo reverses the whole run with: the engine's record of
/// each group, then the folders the run made (`made`, innermost first),
/// which Undo removes only while they are empty. Named Move when the run moved
/// anything, else Copy.
fn undo_record(steps: Vec<UndoRecord>, made: Vec<String>) -> Option<UndoRecord> {
    let mut steps = steps;
    if steps.is_empty() {
        return None;
    }
    if made.is_empty() && steps.len() == 1 {
        return steps.pop();
    }
    let operation = if steps.iter().any(|step| step.operation() == Operation::Move) {
        Operation::Move
    } else {
        Operation::Copy
    };
    if !made.is_empty() {
        steps.push(UndoRecord::RemadeFolders { folders: made });
    }
    Some(UndoRecord::Replace {
        operation,
        steps,
        replaced: Vec::new(),
        replaced_files: crate::transfer::TrashedFiles::default(),
        replaced_since: 0,
        overwritten: Vec::new(),
    })
}

/// Whether the folder at `uri` holds any item.
fn holds_anything(uri: &str) -> bool {
    gio::File::for_uri(uri)
        .enumerate_children(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|children| children.next_file(gio::Cancellable::NONE).ok().flatten())
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::super::plan::{child_uri, exists};
    use super::*;

    fn action(name: &str, moves: bool, folder: &str) -> PlannedAction {
        PlannedAction {
            source_uri: format!("file:///demo/Downloads/{name}"),
            name: name.into(),
            rule_id: "r".into(),
            rule_name: "Rule".into(),
            moves,
            destination_folder: folder.into(),
            new_folders: Vec::new(),
            conflict: false,
            conflict_choice: super::super::rules::ConflictChoice::Skip,
            size: 1,
            modified: Some(1),
        }
    }

    #[test]
    fn files_are_grouped_by_mode_policy_and_folder_in_order() {
        let a = action("a", true, "file:///demo/A");
        let b = action("b", false, "file:///demo/A");
        let c = action("c", true, "file:///demo/B");
        let d = action("d", true, "file:///demo/A");

        let groups = groups(&[&a, &b, &c, &d]);

        let shapes: Vec<(TransferMode, &str, usize)> = groups
            .iter()
            .map(|group| (group.mode, group.destination_folder.as_str(), group.uris.len()))
            .collect();
        assert_eq!(
            shapes,
            [
                (TransferMode::Move, "file:///demo/A", 2),
                (TransferMode::Copy, "file:///demo/A", 1),
                (TransferMode::Move, "file:///demo/B", 1),
            ]
        );
    }

    #[test]
    fn one_step_stays_itself_and_several_become_one_record() {
        let moved = UndoRecord::Move { items: Vec::new() };
        let copied = UndoRecord::Copy { copies: Vec::new() };

        assert_eq!(undo_record(Vec::new(), Vec::new()), None);
        assert_eq!(undo_record(vec![moved.clone()], Vec::new()), Some(moved.clone()));
        let both = undo_record(vec![copied.clone(), moved], Vec::new()).expect("a record");
        assert_eq!(both.operation(), Operation::Move);
        let copies = undo_record(vec![copied.clone(), copied], Vec::new()).expect("a record");
        assert_eq!(copies.operation(), Operation::Copy);
    }

    #[test]
    fn the_folder_check_never_reads_a_missing_folder_as_holding_items() {
        assert!(!holds_anything("file:///nonexistent/organizer/folder"));
        assert!(!exists(&child_uri("file:///nonexistent", "x")));
    }
}
