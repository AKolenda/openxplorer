// SPDX-License-Identifier: AGPL-3.0-only
//! Deciding what Delete does with each item, and the confirmation that
//! says so (OPS-015, OPS-017, OPS-018).
//!
//! Ports `trash_support` in `v2.0.0:desktop/gio_backend.py` and `trashScope`,
//! `trashSupported` and the confirmation of `trash` in
//! `v2.0.0:desktop/ui/app.js`. Each item is decided by what GIO reports for the
//! item itself (`access::can-trash`): where it can go to the Trash it goes
//! there, elsewhere (SMB shares, most remote backends, tmpfs) it is deleted
//! permanently, and the confirmation says which, in Windows Explorer's
//! words ("Delete File", "Are you sure you want to permanently delete this
//! file?"). GIO answers for an item
//! from the folder that holds it, so the folder is never asked about
//! itself: that answer is about the folder's own parent, and a folder
//! directly in the home folder, whose parent `/home` only root may change,
//! would wrongly count as having no Trash.

use std::collections::{HashMap, HashSet};

use gio::prelude::*;

use super::context::{on_worker, unless_cancelled};
use super::error::OpsError;
use crate::gio_node::GioNode;
use crate::location::{parent_location, require_item_uri};
use crate::transfer::{Cancellation, ChosenItems, Node};

/// The unlisted items of one folder, still to be decided once the folder
/// has answered "no Trash", from which the planner reads their answers
/// from one listing of the folder instead of asking about each. Below it,
/// asking each item costs a few queries, while the folder may hold many
/// thousands of items.
const LISTING_MIN_ITEMS: usize = 32;

/// The children a listing reads per selected item before it stops, so a
/// selection in a huge folder never reads all of it; the selected items it
/// did not reach are asked about one by one.
const CHILDREN_READ_PER_ITEM: usize = 64;

#[cfg(test)]
thread_local! {
    /// The children this thread's listings read.
    static CHILDREN_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Notes the items at `uris` as they are now, before anything is asked about
/// them, so that only these are deleted afterwards, by an operation with
/// [`OperationContext::chosen`]. Only local ones are looked at.
///
/// [`OperationContext::chosen`]: super::OperationContext::chosen
pub async fn note_chosen_items(uris: Vec<String>) -> ChosenItems {
    let noted = on_worker(move || {
        let items = uris.iter().filter_map(|uri| {
            // The address the engine deletes it by.
            let uri = require_item_uri(uri).ok()?;
            let node: Box<dyn Node> = Box::new(GioNode::new(&uri));
            Some((uri, node))
        });
        Ok(ChosenItems::noting(items))
    });
    noted.await.unwrap_or_default()
}

/// One selected item, as the confirmation names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteItem {
    /// The item's URI.
    pub uri: String,
    /// The name the listing shows for it.
    pub name: String,
    /// `access::can-trash` as the folder's listing reported it; `None`
    /// when the item was not listed (a drop, the folder tree) or the
    /// backend does not report it.
    pub can_trash: Option<bool>,
}

/// What Delete does with a selection: the items that go to the Trash and
/// the ones deleted permanently, each run as its own operation, Trash
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePlan {
    /// Items in folders with a Trash.
    pub to_trash: Vec<String>,
    /// Items in folders without a Trash.
    pub to_delete: Vec<String>,
}

/// What a delete confirmation asks about, which names its caption and its
/// question as Windows Explorer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteSubject {
    /// One item that is not a folder: "Delete File".
    File,
    /// One folder: "Delete Folder".
    Folder,
    /// Several items, counted: "Delete Multiple Items".
    Items(usize),
}

impl DeleteSubject {
    /// The subject of `count` items: several are counted, and one is a
    /// folder when `is_folder` says so, else a file.
    pub fn of(count: usize, is_folder: bool) -> Self {
        match count {
            1 if is_folder => DeleteSubject::Folder,
            1 => DeleteSubject::File,
            count => DeleteSubject::Items(count),
        }
    }

    /// The caption of the question: "Delete File", "Delete Folder" or
    /// "Delete Multiple Items".
    pub fn title(self) -> &'static str {
        match self {
            DeleteSubject::File => crate::i18n::gettext_static("Delete File"),
            DeleteSubject::Folder => crate::i18n::gettext_static("Delete Folder"),
            DeleteSubject::Items(_) => crate::i18n::gettext_static("Delete Multiple Items"),
        }
    }
}

/// A delete confirmation: Windows Explorer's caption and question, which
/// the window asks with Yes and No.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirmation {
    /// The caption.
    pub title: &'static str,
    /// The question, saying what happens to the items.
    pub body: String,
}

/// Decides what Delete does with each of `items`, by `access::can-trash`
/// of each item.
///
/// A listed item carries the answer its folder's listing reported
/// ([`DeleteItem::can_trash`]), which decides for it alone with no query.
/// An item without a listed answer (a drop, the folder tree, a search
/// result) is decided by an item of its folder that can go to the Trash,
/// listed or asked; failing that, by its own answer. "No Trash" always
/// decides for its item alone, so another user's file in `/tmp`, or one
/// that vanished before its query, never sends a sibling that can go to
/// the Trash to a permanent delete. Once a folder has answered "no Trash"
/// for one unlisted item, its other unlisted items are asked about one by
/// one; when there are at least [`LISTING_MIN_ITEMS`] of them, they are
/// first read from one listing of the folder, bounded by
/// [`CHILDREN_READ_PER_ITEM`], so a large selection on a share without a
/// Trash does not cost a query per item.
///
/// OPS-017: an item on a share that is not mounted, which GIO cannot be
/// asked about, counts as going to the Trash, so that failure never turns
/// into a permanent delete; the Trash attempt then fails visibly instead.
/// Any other failed query answers "no Trash", as `trash_support` in
/// `v2.0.0:desktop/gio_backend.py` does, and the confirmation then says that the
/// item is deleted permanently.
///
/// # Errors
///
/// Only [`OpsError::Cancelled`], also when the user cancels during the
/// last folder's query, so a cancelled plan never reaches a confirmation.
pub async fn plan_delete(items: &[DeleteItem], cancel: &Cancellation) -> Result<DeletePlan, OpsError> {
    let items = items.to_vec();
    let cancel = cancel.clone();
    on_worker(move || plan_delete_blocking(&items, &cancel)).await
}

/// [`plan_delete`] on the calling thread.
fn plan_delete_blocking(items: &[DeleteItem], cancel: &Cancellation) -> Result<DeletePlan, OpsError> {
    plan_with(
        items,
        cancel,
        |uri| item_has_trash(uri, cancel),
        |folder, wanted| children_have_trash(folder, wanted, cancel),
    )
}

/// [`plan_delete`] with `has_trash` answering for each item it asks
/// about, and `children_have_trash` for the wanted children of a folder
/// at once.
fn plan_with(
    items: &[DeleteItem],
    cancel: &Cancellation,
    mut has_trash: impl FnMut(&str) -> Result<bool, OpsError>,
    mut children_have_trash: impl FnMut(&str, &HashSet<String>) -> Result<HashMap<String, bool>, OpsError>,
) -> Result<DeletePlan, OpsError> {
    let folders: Vec<String> = items.iter().map(|item| trash_scope(&item.uri)).collect();
    // The unlisted items of each folder, by their place in the selection,
    // in order, so a folder's items still to be decided are found without
    // scanning the rest of the selection again.
    let mut unlisted_by_folder: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, (item, folder)) in items.iter().zip(&folders).enumerate() {
        if item.can_trash.is_none() {
            unlisted_by_folder.entry(folder).or_default().push(index);
        }
    }
    // The folders where an item can go to the Trash, the folders where an
    // unlisted item was asked about and answered "no Trash", the folders
    // considered for a listing, and the answers listings gave, by item.
    let mut folders_with_trash: HashSet<String> = HashSet::new();
    let mut asked_in_folder: HashSet<String> = HashSet::new();
    let mut listed_folders: HashSet<String> = HashSet::new();
    let mut listed_answers: HashMap<String, bool> = HashMap::new();
    let mut plan = DeletePlan {
        to_trash: Vec::new(),
        to_delete: Vec::new(),
    };
    for (index, (item, folder)) in items.iter().zip(&folders).enumerate() {
        cancel.check()?;
        let goes_to_trash = match item.can_trash {
            Some(listed) => listed,
            None if folders_with_trash.contains(folder) => true,
            None => {
                if asked_in_folder.contains(folder) && listed_folders.insert(folder.clone()) {
                    let group = unlisted_by_folder
                        .get(folder.as_str())
                        .map_or(&[][..], Vec::as_slice);
                    let remaining = &group[group.partition_point(|&other| other < index)..];
                    // A URI selected twice counts once, so the set is only
                    // built when it can reach the threshold.
                    if remaining.len() >= LISTING_MIN_ITEMS {
                        let wanted: HashSet<String> =
                            remaining.iter().map(|&other| items[other].uri.clone()).collect();
                        if wanted.len() >= LISTING_MIN_ITEMS {
                            listed_answers.extend(children_have_trash(folder, &wanted)?);
                        }
                    }
                }
                // An item the listing did not answer for, or one of a
                // folder that was not listed, is asked about itself.
                let answer = match listed_answers.get(&item.uri) {
                    Some(&answer) => answer,
                    None => has_trash(&item.uri)?,
                };
                asked_in_folder.insert(folder.clone());
                answer
            }
        };
        if goes_to_trash {
            folders_with_trash.insert(folder.clone());
            plan.to_trash.push(item.uri.clone());
        } else {
            plan.to_delete.push(item.uri.clone());
        }
    }
    Ok(plan)
}

/// The items at `uris` without those that are gone for certain, so nobody
/// is asked about deleting an item that is not there. One whose folder
/// cannot be asked, as on a share that does not answer, counts as there.
pub async fn items_still_there(uris: Vec<String>) -> Vec<String> {
    let unasked = uris.clone();
    on_worker(move || Ok(still_there_blocking(uris)))
        .await
        .unwrap_or(unasked)
}

/// [`items_still_there`] on the calling thread. Many items of one folder
/// are looked up in one listing of it, as each question to a share takes
/// a moment. It reads no more of a big folder than [`selected_answers`]
/// does; items it did not come to are asked about one by one.
fn still_there_blocking(uris: Vec<String>) -> Vec<String> {
    let mut per_folder: HashMap<String, HashSet<String>> = HashMap::new();
    for uri in &uris {
        per_folder
            .entry(trash_scope(uri))
            .or_default()
            .insert(uri.clone());
    }
    let cancel = Cancellation::new();
    let listed: HashSet<String> = per_folder
        .into_iter()
        .filter(|(_, wanted)| wanted.len() >= LISTING_MIN_ITEMS)
        .flat_map(|(folder, wanted)| {
            let there = |_: &gio::FileInfo| Some(true);
            children_answers(&folder, "standard::name", &wanted, &cancel, there).unwrap_or_default()
        })
        .map(|(child, _)| child)
        .collect();
    let is_gone = |uri: &String| {
        GioNode::new(uri)
            .info(None)
            .is_err_and(|error| error.is_not_found())
    };
    uris.into_iter()
        .filter(|uri| listed.contains(uri) || !is_gone(uri))
        .collect()
}

/// The folder whose Trash an item goes to: its parent, or the item itself
/// when it has none (`trashScope` in `app.js`).
fn trash_scope(uri: &str) -> String {
    parent_location(uri).unwrap_or_else(|| uri.to_owned())
}

/// Whether the item at `item_uri` goes to the Trash, by the rules of
/// [`plan_delete`].
///
/// # Errors
///
/// [`OpsError::Cancelled`]: a query the user cancelled answers "no Trash",
/// which must never plan a permanent delete.
fn item_has_trash(item_uri: &str, cancel: &Cancellation) -> Result<bool, OpsError> {
    let can_trash = unless_cancelled(cancel, || GioNode::new(item_uri).can_trash(Some(cancel)))?;
    // OPS-017: the only failure `can_trash` reports is a share that is not
    // mounted, and it counts as having a Trash.
    Ok(can_trash.unwrap_or(true))
}

/// `access::can-trash` of the `wanted` children of the folder at
/// `folder_uri`, by URI, from one listing read by [`selected_answers`]. A
/// folder that cannot be listed answers for none of them, so each is asked
/// about itself.
///
/// # Errors
///
/// [`OpsError::Cancelled`], also when the user cancels during the listing.
fn children_have_trash(
    folder_uri: &str,
    wanted: &HashSet<String>,
    cancel: &Cancellation,
) -> Result<HashMap<String, bool>, OpsError> {
    children_answers(
        folder_uri,
        "standard::name,access::can-trash",
        wanted,
        cancel,
        |info| {
            info.has_attribute("access::can-trash")
                .then(|| info.boolean("access::can-trash"))
        },
    )
}

/// What `answer` says of the `wanted` children of the folder at
/// `folder_uri`, by URI, from one listing of its `attributes` read by
/// [`selected_answers`]; nothing of a folder that cannot be listed.
///
/// # Errors
///
/// [`OpsError::Cancelled`], also when the user cancels during the listing.
fn children_answers(
    folder_uri: &str,
    attributes: &str,
    wanted: &HashSet<String>,
    cancel: &Cancellation,
    answer: impl Fn(&gio::FileInfo) -> Option<bool>,
) -> Result<HashMap<String, bool>, OpsError> {
    let folder = gio::File::for_uri(folder_uri);
    let listing = unless_cancelled(cancel, || {
        folder.enumerate_children(
            attributes,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )
    })?;
    let Ok(listing) = listing else {
        return Ok(HashMap::new());
    };
    let answers = selected_answers(wanted, cancel, || {
        match listing.next_file(Some(cancel.cancellable())) {
            Ok(Some(info)) => {
                #[cfg(test)]
                CHILDREN_READ.set(CHILDREN_READ.get() + 1);
                Some((listing.child(&info).uri().to_string(), answer(&info)))
            }
            // What the listing read before it failed stays valid.
            Ok(None) | Err(_) => None,
        }
    });
    // Closing only releases the listing; what was read stays valid.
    let _ = listing.close(gio::Cancellable::NONE);
    answers
}

/// The answers for the `wanted` children among those `next_child` reads,
/// each a URI and its answer, `None` where the backend reports none. It
/// stops once every wanted child has its answer, at the end of the listing,
/// or after [`CHILDREN_READ_PER_ITEM`] children per wanted child, and keeps
/// no answer for a child that was not wanted.
///
/// # Errors
///
/// [`OpsError::Cancelled`], also when the user cancels during the listing.
fn selected_answers(
    wanted: &HashSet<String>,
    cancel: &Cancellation,
    mut next_child: impl FnMut() -> Option<(String, Option<bool>)>,
) -> Result<HashMap<String, bool>, OpsError> {
    let mut answers = HashMap::new();
    for _ in 0..wanted.len().saturating_mul(CHILDREN_READ_PER_ITEM) {
        cancel.check()?;
        let Some((child, answer)) = next_child() else {
            break;
        };
        if let Some(answer) = answer.filter(|_| wanted.contains(&child)) {
            answers.insert(child, answer);
            if answers.len() == wanted.len() {
                break;
            }
        }
    }
    cancel.check()?;
    Ok(answers)
}

/// The confirmation of a permanent delete, as Shift+Delete, Delete where
/// there is no Recycle Bin and Delete in the Recycle Bin ask it (OPS-016):
/// Windows Explorer's "Are you sure you want to permanently delete this
/// file?", "...this folder?" or "...these N items?".
pub fn permanent_delete_confirmation(subject: DeleteSubject) -> DeleteConfirmation {
    let body = match subject {
        DeleteSubject::File => crate::i18n::gettext("Are you sure you want to permanently delete this file?"),
        DeleteSubject::Folder => {
            crate::i18n::gettext("Are you sure you want to permanently delete this folder?")
        }
        DeleteSubject::Items(count) => crate::i18n::format_message(
            "Are you sure you want to permanently delete these {count} items?",
            &[("count", &crate::format::group_digits(count as u64))],
        ),
    };
    DeleteConfirmation {
        title: subject.title(),
        body,
    }
}

/// The confirmation of a move to the Recycle Bin, asked only when the
/// settings say so: Windows Explorer's "Are you sure you want to move this
/// file to the Recycle Bin?", "...this folder..." or "...these N items...".
fn recycle_confirmation(subject: DeleteSubject) -> DeleteConfirmation {
    let body = match subject {
        DeleteSubject::File => {
            crate::i18n::gettext("Are you sure you want to move this file to the Recycle Bin?")
        }
        DeleteSubject::Folder => {
            crate::i18n::gettext("Are you sure you want to move this folder to the Recycle Bin?")
        }
        DeleteSubject::Items(count) => crate::i18n::format_message(
            "Are you sure you want to move these {count} items to the Recycle Bin?",
            &[("count", &crate::format::group_digits(count as u64))],
        ),
    };
    DeleteConfirmation {
        title: subject.title(),
        body,
    }
}

impl DeletePlan {
    /// The plan with the items inside any of `drives` (the roots of the
    /// removable drives, a USB stick or an SD card) deleted permanently
    /// instead of moved to the Trash, as Windows 11 deletes on a removable
    /// drive; for the setting "Delete files on removable drives
    /// permanently" (OPS-018). The other items keep their way, and each
    /// list keeps its order.
    #[must_use]
    pub fn deleting_permanently_inside(self, drives: &[String]) -> Self {
        let roots: Vec<gio::File> = drives.iter().map(|root| gio::File::for_uri(root)).collect();
        let is_on_drive = |uri: &str| {
            let item = gio::File::for_uri(uri);
            roots.iter().any(|root| item.has_prefix(root))
        };
        let (to_delete, to_trash): (Vec<String>, Vec<String>) =
            self.to_trash.into_iter().partition(|uri| is_on_drive(uri));
        Self {
            to_trash,
            to_delete: self.to_delete.into_iter().chain(to_delete).collect(),
        }
    }

    /// The confirmation for this plan about `subject`, the items planned:
    /// Windows Explorer's question for the Recycle Bin or for a permanent
    /// delete, and for a mix, which Windows never meets in one folder, a
    /// question that counts both.
    pub fn confirmation(&self, subject: DeleteSubject) -> DeleteConfirmation {
        let trash_count = self.to_trash.len();
        let delete_count = self.to_delete.len();
        if trash_count > 0 && delete_count > 0 {
            let count = crate::format::group_digits((trash_count + delete_count) as u64);
            return DeleteConfirmation {
                title: subject.title(),
                body: crate::i18n::format_message("Are you sure you want to delete these {count} items?\n\n{trash_count} item(s) go to the Recycle Bin and can be restored from there.\n{delete_count} item(s) are on a location without a Recycle Bin and are deleted permanently, without any way to recover them.", &[("count", &count), ("trash_count", &(trash_count).to_string()), ("delete_count", &(delete_count).to_string())]),
            };
        }
        if delete_count > 0 {
            return permanent_delete_confirmation(subject);
        }
        recycle_confirmation(subject)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(to_trash: &[&str], to_delete: &[&str]) -> DeletePlan {
        DeletePlan {
            to_trash: to_trash.iter().map(ToString::to_string).collect(),
            to_delete: to_delete.iter().map(ToString::to_string).collect(),
        }
    }

    /// With "Delete files on removable drives permanently" on, the items
    /// on a removable drive are deleted permanently, and the question is
    /// Windows' permanent one; items elsewhere still go to the Trash, and
    /// a drive whose name only starts like another's is not inside it.
    ///
    /// parity: OPS-018
    #[test]
    fn items_on_a_removable_drive_can_be_deleted_permanently() {
        let stick = "file:///media/demo/STICK".to_owned();
        let planned = plan(
            &[
                "file:///media/demo/STICK/a.txt",
                "file:///home/demo/b.txt",
                "file:///media/demo/STICK/Photos",
                "file:///media/demo/STICK2/c.txt",
            ],
            &["smb://nas/s/d"],
        );

        let changed = planned
            .clone()
            .deleting_permanently_inside(std::slice::from_ref(&stick));

        assert_eq!(
            changed,
            plan(
                &["file:///home/demo/b.txt", "file:///media/demo/STICK2/c.txt"],
                &[
                    "smb://nas/s/d",
                    "file:///media/demo/STICK/a.txt",
                    "file:///media/demo/STICK/Photos",
                ],
            )
        );
        assert_eq!(planned.clone().deleting_permanently_inside(&[]), planned);
        let only_stick = plan(&["file:///media/demo/STICK/a.txt"], &[])
            .deleting_permanently_inside(std::slice::from_ref(&stick));
        assert_eq!(
            only_stick.confirmation(DeleteSubject::File).body,
            "Are you sure you want to permanently delete this file?"
        );
        let two = plan(
            &["file:///media/demo/STICK/a.txt", "file:///media/demo/STICK/b.txt"],
            &[],
        )
        .deleting_permanently_inside(&[stick]);
        assert_eq!(
            two.confirmation(DeleteSubject::Items(2)).body,
            "Are you sure you want to permanently delete these 2 items?"
        );
    }

    /// One plan, what it is about and the question Windows Explorer asks.
    struct ConfirmationCase {
        plan: DeletePlan,
        subject: DeleteSubject,
        title: &'static str,
        body: &'static str,
    }

    /// parity: OPS-015
    #[test]
    fn each_mix_of_trash_and_permanent_delete_has_windows_question() {
        let cases = [
            ConfirmationCase {
                plan: plan(&["file:///a"], &[]),
                subject: DeleteSubject::File,
                title: "Delete File",
                body: "Are you sure you want to move this file to the Recycle Bin?",
            },
            ConfirmationCase {
                plan: plan(&["file:///a"], &[]),
                subject: DeleteSubject::Folder,
                title: "Delete Folder",
                body: "Are you sure you want to move this folder to the Recycle Bin?",
            },
            ConfirmationCase {
                plan: plan(&["file:///a", "file:///b", "file:///c"], &[]),
                subject: DeleteSubject::Items(3),
                title: "Delete Multiple Items",
                body: "Are you sure you want to move these 3 items to the Recycle Bin?",
            },
            ConfirmationCase {
                plan: plan(&[], &["smb://nas/s/a"]),
                subject: DeleteSubject::File,
                title: "Delete File",
                body: "Are you sure you want to permanently delete this file?",
            },
            ConfirmationCase {
                plan: plan(&[], &["smb://nas/s/a", "smb://nas/s/b"]),
                subject: DeleteSubject::Items(2),
                title: "Delete Multiple Items",
                body: "Are you sure you want to permanently delete these 2 items?",
            },
            ConfirmationCase {
                plan: plan(&["file:///a"], &["smb://nas/s/b"]),
                subject: DeleteSubject::Items(2),
                title: "Delete Multiple Items",
                body: "Are you sure you want to delete these 2 items?\n\n1 item(s) go to the Recycle Bin and \
                       can be restored from there.\n1 item(s) are on a location without a Recycle Bin and are \
                       deleted permanently, without any way to recover them.",
            },
        ];
        for case in cases {
            let confirmation = case.plan.confirmation(case.subject);

            assert_eq!(confirmation.title, case.title);
            assert_eq!(confirmation.body, case.body);
        }
    }

    #[test]
    fn one_item_is_a_file_or_a_folder_and_several_are_counted() {
        assert_eq!(DeleteSubject::of(1, false), DeleteSubject::File);
        assert_eq!(DeleteSubject::of(1, true), DeleteSubject::Folder);
        assert_eq!(DeleteSubject::of(2, true), DeleteSubject::Items(2));
    }

    /// parity: OPS-016
    #[test]
    fn shift_delete_asks_windows_question_to_delete_permanently() {
        let file = permanent_delete_confirmation(DeleteSubject::File);
        let folder = permanent_delete_confirmation(DeleteSubject::Folder);
        let many = permanent_delete_confirmation(DeleteSubject::Items(1234));

        assert_eq!(file.title, "Delete File");
        assert_eq!(
            file.body,
            "Are you sure you want to permanently delete this file?"
        );
        assert_eq!(folder.title, "Delete Folder");
        assert_eq!(
            folder.body,
            "Are you sure you want to permanently delete this folder?"
        );
        assert_eq!(many.title, "Delete Multiple Items");
        assert_eq!(
            many.body,
            format!(
                "Are you sure you want to permanently delete these {} items?",
                crate::format::group_digits(1234)
            )
        );
    }

    #[test]
    fn a_cancelled_trash_query_is_a_cancellation_not_a_permanent_delete() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let item_uri = gio::File::for_path(temp.path()).uri().to_string();
        let cancelled = Cancellation::new();
        cancelled.cancel();

        let answer = item_has_trash(&item_uri, &cancelled);

        assert_eq!(answer, Err(OpsError::Cancelled));
    }

    fn items(uris: &[&str]) -> Vec<DeleteItem> {
        uris.iter()
            .map(|uri| DeleteItem {
                uri: (*uri).to_owned(),
                name: (*uri).to_owned(),
                can_trash: None,
            })
            .collect()
    }

    fn listed(uri: &str, can_trash: bool) -> DeleteItem {
        DeleteItem {
            uri: uri.to_owned(),
            name: uri.to_owned(),
            can_trash: Some(can_trash),
        }
    }

    /// A listed item's own `access::can-trash` decides for it, with no
    /// query: a remote item without a Trash, such as one whose query
    /// failed, does not decide for its siblings, and the one that can goes
    /// to the Trash.
    #[test]
    fn a_remote_item_without_a_trash_does_not_decide_for_its_folder() {
        let selection = [
            listed("sftp://host/dir/gone.txt", false),
            listed("sftp://host/dir/kept.txt", true),
            listed("sftp://host/dir/other.txt", false),
        ];
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(true)
            },
            |folder, _| panic!("{folder} was listed"),
        )
        .unwrap();

        assert!(asked.is_empty(), "{asked:?}");
        assert_eq!(plan.to_trash, ["sftp://host/dir/kept.txt"]);
        assert_eq!(
            plan.to_delete,
            ["sftp://host/dir/gone.txt", "sftp://host/dir/other.txt"]
        );
    }

    /// `count` unlisted items named `0`, `1`, … in `folder`.
    fn numbered(folder: &str, count: usize) -> Vec<DeleteItem> {
        let uris: Vec<String> = (0..count).map(|number| format!("{folder}/{number}")).collect();
        items(&uris.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// A few unlisted items on a share without a Trash are asked about one
    /// by one, so the folder, which may be huge, is never listed for them.
    #[test]
    fn a_few_unlisted_items_without_a_trash_are_asked_about_without_a_listing() {
        let selection = numbered("smb://nas/share", LISTING_MIN_ITEMS);
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(false)
            },
            |folder, _| panic!("{folder} was listed"),
        )
        .unwrap();

        assert_eq!(asked.len(), LISTING_MIN_ITEMS);
        assert_eq!(plan.to_delete.len(), LISTING_MIN_ITEMS);
    }

    /// Many unlisted items on a share without a Trash cost one query and
    /// one listing for the items still to be decided, not a query each.
    #[test]
    fn many_unlisted_items_without_a_trash_are_read_from_one_listing() {
        let mut selection = numbered("smb://nas/share", LISTING_MIN_ITEMS + 1);
        selection.extend(items(&["smb://nas/other/d"]));
        let mut asked = Vec::new();
        let mut listed = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(false)
            },
            |folder, wanted| {
                listed.push((folder.to_owned(), wanted.clone()));
                Ok(wanted.iter().map(|uri| (uri.clone(), false)).collect())
            },
        )
        .unwrap();

        assert_eq!(asked, ["smb://nas/share/0", "smb://nas/other/d"]);
        let expected: HashSet<String> = selection[1..=LISTING_MIN_ITEMS]
            .iter()
            .map(|item| item.uri.clone())
            .collect();
        assert_eq!(listed, [("smb://nas/share".to_owned(), expected)]);
        assert!(plan.to_trash.is_empty());
        assert_eq!(plan.to_delete.len(), LISTING_MIN_ITEMS + 2);
    }

    /// An unlisted item that vanished answers "no Trash" for itself alone:
    /// its sibling is asked about and goes to the Trash.
    #[test]
    fn a_vanished_unlisted_item_does_not_decide_for_its_folder() {
        let selection = items(&["sftp://host/dir/gone.txt", "sftp://host/dir/kept.txt"]);
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(uri != "sftp://host/dir/gone.txt")
            },
            |folder, _| panic!("{folder} was listed"),
        )
        .unwrap();

        assert_eq!(asked, ["sftp://host/dir/gone.txt", "sftp://host/dir/kept.txt"]);
        assert_eq!(plan.to_trash, ["sftp://host/dir/kept.txt"]);
        assert_eq!(plan.to_delete, ["sftp://host/dir/gone.txt"]);
    }

    /// Two unlisted items in each of many folders without a Trash are each
    /// asked about once, and no folder is listed for them.
    #[test]
    fn two_unlisted_items_in_each_of_many_folders_are_each_asked_about_once() {
        let selection: Vec<DeleteItem> = (0..2000)
            .flat_map(|folder| numbered(&format!("smb://nas/share/{folder}"), 2))
            .collect();
        let mut asked: HashMap<String, usize> = HashMap::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                *asked.entry(uri.to_owned()).or_default() += 1;
                Ok(false)
            },
            |folder, _| panic!("{folder} was listed"),
        )
        .unwrap();

        assert_eq!(asked.len(), selection.len());
        assert!(asked.values().all(|&times| times == 1));
        assert_eq!(plan.to_delete.len(), selection.len());
    }

    /// A listing that fails partway keeps the answers it read, and the
    /// items it did not reach are asked about themselves.
    #[test]
    fn a_listing_that_fails_partway_keeps_what_it_read() {
        let selection = numbered("smb://nas/share", LISTING_MIN_ITEMS + 1);
        let read_before_failing = 10;
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(false)
            },
            |folder, wanted| {
                let mut children =
                    (1..=read_before_failing).map(|number| (format!("{folder}/{number}"), Some(false)));
                selected_answers(wanted, &Cancellation::new(), || children.next())
            },
        )
        .unwrap();

        let unread =
            (read_before_failing + 1..=LISTING_MIN_ITEMS).map(|number| format!("smb://nas/share/{number}"));
        let expected: Vec<String> = std::iter::once("smb://nas/share/0".to_owned())
            .chain(unread)
            .collect();
        assert_eq!(asked, expected);
        assert_eq!(plan.to_delete.len(), LISTING_MIN_ITEMS + 1);
    }

    /// An item its folder's listing did not answer for is asked about
    /// itself.
    #[test]
    fn an_item_the_listing_does_not_answer_for_is_asked_about() {
        let selection = numbered("sftp://host/dir", LISTING_MIN_ITEMS + 1);
        let unanswered = format!("sftp://host/dir/{LISTING_MIN_ITEMS}");
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(uri == unanswered)
            },
            |_, wanted| {
                let answered = wanted.iter().filter(|uri| **uri != unanswered);
                Ok(answered.map(|uri| (uri.clone(), false)).collect())
            },
        )
        .unwrap();

        assert_eq!(asked, ["sftp://host/dir/0".to_owned(), unanswered.clone()]);
        assert_eq!(plan.to_trash, [unanswered]);
        assert_eq!(plan.to_delete.len(), LISTING_MIN_ITEMS);
    }

    /// A listing keeps the answers of the selected children only, and
    /// stops reading once it has all of them.
    #[test]
    fn a_listing_keeps_only_the_selected_children_and_stops_once_it_has_them() {
        let wanted: HashSet<String> = ["smb://nas/share/b", "smb://nas/share/d"]
            .map(str::to_owned)
            .into();
        let mut children = ["a", "b", "c", "d", "e", "f"]
            .map(|name| (format!("smb://nas/share/{name}"), Some(false)))
            .into_iter();
        let mut read = 0;

        let answers = selected_answers(&wanted, &Cancellation::new(), || {
            read += 1;
            children.next()
        })
        .unwrap();

        assert_eq!(answers.keys().cloned().collect::<HashSet<_>>(), wanted);
        assert_eq!(read, 4);
    }

    /// A listing that never reaches a selected child stops after a bounded
    /// number of children, so a huge folder is never read to its end.
    #[test]
    fn a_listing_stops_after_a_bounded_number_of_children() {
        let wanted: HashSet<String> = ["smb://nas/share/gone"].map(str::to_owned).into();
        let mut read = 0;

        let answers = selected_answers(&wanted, &Cancellation::new(), || {
            read += 1;
            Some((format!("smb://nas/share/{read}"), Some(false)))
        })
        .unwrap();

        assert!(answers.is_empty());
        assert_eq!(read, CHILDREN_READ_PER_ITEM);
    }

    /// GIO's listing answers for the selected children it finds, by the
    /// same URIs the selection names, and for no other child.
    #[test]
    fn the_listing_answers_only_for_the_selected_children() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        for name in ["a", "b", "c"] {
            std::fs::write(temp.path().join(name), b"x").expect("a test file");
        }
        let uri = |name: &str| gio::File::for_path(temp.path().join(name)).uri().to_string();
        let folder = gio::File::for_path(temp.path()).uri().to_string();
        let wanted: HashSet<String> = [uri("a"), uri("c"), uri("gone")].into();

        let answers = children_have_trash(&folder, &wanted, &Cancellation::new()).unwrap();

        let answered: HashSet<String> = answers.keys().cloned().collect();
        assert_eq!(answered, [uri("a"), uri("c")].into());
    }

    /// An item that can go to the Trash answers for the rest of its
    /// folder, so a large selection asks once per folder.
    #[test]
    fn an_item_with_a_trash_answers_for_its_folder() {
        let selection = items(&[
            "sftp://host/dir/a",
            "sftp://host/dir/b",
            "file:///tmp/c",
            "file:///tmp/d",
        ]);
        let mut asked = Vec::new();

        let plan = plan_with(
            &selection,
            &Cancellation::new(),
            |uri| {
                asked.push(uri.to_owned());
                Ok(true)
            },
            |folder, _| panic!("{folder} was listed"),
        )
        .unwrap();

        assert_eq!(asked, ["sftp://host/dir/a", "file:///tmp/c"]);
        assert_eq!(plan.to_trash.len(), 4);
    }

    #[test]
    fn an_item_uses_the_trash_of_its_own_folder() {
        assert_eq!(trash_scope("file:///home/user/a.txt"), "file:///home/user");
        assert_eq!(trash_scope("smb://nas/share/a"), "smb://nas/share");
        assert_eq!(trash_scope("file:///"), "file:///");
    }

    /// Looking up which copies are still there reads only so much of a big
    /// folder, and asks about the others one by one.
    ///
    /// parity: OPS-029
    #[test]
    fn looking_up_a_few_items_never_reads_all_of_a_big_folder() {
        let folder = tempfile::tempdir().unwrap();
        let selected = LISTING_MIN_ITEMS;
        let bound = selected * CHILDREN_READ_PER_ITEM;
        for number in 0..bound + 500 {
            std::fs::write(folder.path().join(format!("other {number}")), b"").unwrap();
        }
        let mut uris = Vec::new();
        for number in 0..selected {
            let path = folder.path().join(format!("copy {number}"));
            std::fs::write(&path, b"").unwrap();
            uris.push(crate::location::file_uri(&path));
        }
        std::fs::remove_file(folder.path().join("copy 3")).unwrap();
        CHILDREN_READ.set(0);

        let there = still_there_blocking(uris.clone());

        uris.remove(3);
        assert_eq!(there, uris);
        let read = CHILDREN_READ.get();
        assert!(read > 0 && read <= bound, "{read} children read");
    }
}
