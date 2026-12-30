// SPDX-License-Identifier: AGPL-3.0-only
//! New folder and New file (an empty file with any name).
//!
//! Ports `create_item` in `v2.0.0:desktop/gio_backend.py` and the checks the
//! `create` branch of `dispatch` in `v2.0.0:desktop/winspace.py` runs first.
//! Creating never overwrites (OPS-008): a folder is made with GIO's
//! exclusive `make_directory` and a file with an exclusive `create`, so a
//! taken name fails and the existing item stays as it was.

use gio::prelude::*;

use super::context::{on_worker, OperationContext};
use super::error::OpsError;
use super::run_transfer::{gio_transfer_engine, TransferOutcome};
use super::undo::{MovedItem, Operation as UndoOperation, UndoRecord};
use crate::location::{is_smb_server, normalise_item, require_item_uri, validate_name, ItemKind};
use crate::transfer::{ConflictPolicy, Operation, Progress, MAX_ITEMS};

/// An item an operation created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedItem {
    /// The new item's URI, to select it.
    pub uri: String,
    /// Whether it is a folder or a file.
    pub kind: ItemKind,
}

impl CreatedItem {
    /// How Undo removes the item again: it goes to the Trash.
    pub fn undo_record(&self) -> UndoRecord {
        UndoRecord::Create {
            uri: self.uri.clone(),
            kind: self.kind,
        }
    }
}

/// Creates an empty folder or file called `name` in the folder at
/// `folder_uri`.
///
/// # Errors
///
/// An invalid name, a server listing ("Open a network share before
/// creating files or folders."), a protected folder, a taken name
/// ([`OpsError::Exists`]; nothing is overwritten), cancellation, or the
/// backend's failure.
pub async fn create_item(
    folder_uri: &str,
    name: &str,
    kind: ItemKind,
    context: &OperationContext,
) -> Result<CreatedItem, OpsError> {
    let folder_uri = folder_uri.to_owned();
    let name = name.to_owned();
    let context = context.clone();
    on_worker(move || create_item_blocking(&folder_uri, &name, kind, &context)).await
}

/// What [`create_folder_path`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFolderPath {
    /// The outermost folder it created, which Undo moves to the Trash.
    pub created: CreatedItem,
    /// The item of the first name in the folder it started from, new or
    /// not, to select there.
    pub first: String,
}

/// Creates the folders `names` name, each inside the one before, in the
/// folder at `folder_uri`, as Dolphin's New folder does with a name that
/// holds slashes (`a/b/c`, OPS-007). A folder of an earlier name that
/// exists already is entered; the last name must be free, so nothing is
/// overwritten (OPS-008).
///
/// # Errors
///
/// As [`create_item`]: no names, an invalid name, a taken last name, or an
/// earlier name taken by something that is not a folder.
pub async fn create_folder_path(
    folder_uri: &str,
    names: &[&str],
    context: &OperationContext,
) -> Result<CreatedFolderPath, OpsError> {
    let folder_uri = folder_uri.to_owned();
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    let context = context.clone();
    on_worker(move || create_folder_path_blocking(&folder_uri, &names, &context)).await
}

/// [`create_folder_path`] on the calling thread.
fn create_folder_path_blocking(
    folder_uri: &str,
    names: &[String],
    context: &OperationContext,
) -> Result<CreatedFolderPath, OpsError> {
    let (last, earlier) = names
        .split_last()
        .ok_or_else(|| OpsError::failed(crate::i18n::gettext("Type a name for the new folder.")))?;
    let mut parent = folder_uri.to_owned();
    let mut first = None;
    let mut created = None;
    for name in earlier {
        let entered = match create_item_blocking(&parent, name, ItemKind::Folder, context) {
            Ok(item) => {
                let uri = item.uri.clone();
                created.get_or_insert(item);
                uri
            }
            Err(OpsError::Exists(message)) => {
                existing_folder(&parent, name).ok_or(OpsError::Exists(message))?
            }
            Err(error) => return Err(error),
        };
        first.get_or_insert_with(|| entered.clone());
        parent = entered;
    }
    let item = create_item_blocking(&parent, last, ItemKind::Folder, context)?;
    let first = first.unwrap_or_else(|| item.uri.clone());
    Ok(CreatedFolderPath {
        created: created.unwrap_or(item),
        first,
    })
}

/// The URI of the folder `name` in the folder at `parent_uri`, when it is
/// a folder and not a link to one.
pub(super) fn existing_folder(parent_uri: &str, name: &str) -> Option<String> {
    let item = gio::File::for_uri(parent_uri).child(name);
    let file_type = item.query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE);
    (file_type == gio::FileType::Directory).then(|| item.uri().to_string())
}

/// The most numbered names New folder, and New ▸ Text document, try
/// before they give up.
pub(super) const MAX_NUMBERED_NAMES: u32 = 10_000;

/// Creates an empty folder in the folder at `folder_uri` under the first
/// free name of `base_name`, `base_name (2)`, `base_name (3)`, ..., as
/// Windows names new folders. It is the first half of Explorer's New
/// folder, which then renames the folder in place; the window asks for the
/// name first (OPS-001) until it can rename in place (OPS-010).
///
/// # Errors
///
/// As [`create_item`], except that a taken name tries the next number;
/// after [`MAX_NUMBERED_NAMES`] taken names the refusal says to rename
/// some of them.
pub async fn create_numbered_folder(
    folder_uri: &str,
    base_name: &str,
    context: &OperationContext,
) -> Result<CreatedItem, OpsError> {
    let folder_uri = folder_uri.to_owned();
    let base_name = base_name.to_owned();
    let context = context.clone();
    on_worker(move || create_numbered_folder_blocking(&folder_uri, &base_name, &context)).await
}

/// [`create_numbered_folder`] on the calling thread. Each attempt is an
/// exclusive creation, so a folder that appears meanwhile is never taken
/// over; it only moves the new folder to the next number.
fn create_numbered_folder_blocking(
    folder_uri: &str,
    base_name: &str,
    context: &OperationContext,
) -> Result<CreatedItem, OpsError> {
    for number in 1..=MAX_NUMBERED_NAMES {
        let name = numbered_name(base_name, number);
        match create_item_blocking(folder_uri, &name, ItemKind::Folder, context) {
            Err(OpsError::Exists(_)) => {}
            outcome => return outcome,
        }
    }
    Err(OpsError::failed(crate::i18n::format_message(
        "Too many folders are called “{base_name}”. Rename some of them, then try again.",
        &[("base_name", base_name)],
    )))
}

/// `base_name` for the first attempt, then `base_name (number)`.
fn numbered_name(base_name: &str, number: u32) -> String {
    if number == 1 {
        base_name.to_owned()
    } else {
        format!("{base_name} ({number})")
    }
}

/// What [`create_folder_with_items`] made and moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFolderWithItems {
    /// The newly created folder's URI.
    pub folder_uri: String,
    /// Outcome of moving the selected items into the new folder.
    pub outcome: TransferOutcome,
    /// True when no items were moved and the empty new folder was removed.
    pub folder_removed: bool,
}

/// Creates a new folder under the next free numbered name of `base_name` in
/// `folder_uri` and moves `uris` into it, sending throttled progress to
/// `progress` on the worker thread.
///
/// # Errors
///
/// No items or more than [`MAX_ITEMS`], an invalid name or source URI, a
/// server listing, a protected source or destination, moving the destination
/// or its ancestor into itself, cancellation, or a folder creation / engine
/// refusal.
pub async fn create_folder_with_items(
    folder_uri: &str,
    base_name: &str,
    uris: &[String],
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<CreatedFolderWithItems, OpsError> {
    let folder_uri = folder_uri.to_owned();
    let base_name = base_name.to_owned();
    let uris = uris.to_vec();
    let context = context.clone();
    on_worker(move || create_folder_with_items_blocking(&folder_uri, &base_name, &uris, &context, progress))
        .await
}

/// [`create_folder_with_items`] on the calling thread.
fn create_folder_with_items_blocking(
    folder_uri: &str,
    base_name: &str,
    uris: &[String],
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<CreatedFolderWithItems, OpsError> {
    if uris.is_empty() || uris.len() > MAX_ITEMS {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Select between 1 and 100,000 items.",
        )));
    }
    if is_smb_server(folder_uri) {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Open a network share before creating files or folders.",
        )));
    }
    let folder_uri = normalise_item(folder_uri)?;
    context.protection.check(&folder_uri)?;
    let destination_file = gio::File::for_uri(&folder_uri);
    for uri in uris {
        let item_uri = require_item_uri(uri)?;
        context.protection.check(&item_uri)?;
        let source_file = gio::File::for_uri(&item_uri);
        if source_file == destination_file || destination_file.has_prefix(&source_file) {
            return Err(OpsError::failed(crate::i18n::gettext(
                "Cannot place a folder inside itself.",
            )));
        }
    }
    context.cancel.check()?;

    let created = create_numbered_folder_blocking(&folder_uri, base_name, context)?;
    let new_folder_uri = created.uri;
    let mut engine = gio_transfer_engine(context, progress);
    let operation = Operation::Move {
        destination_folder: &new_folder_uri,
        policy: ConflictPolicy::Skip,
    };
    let result = match engine.run(operation, uris, &context.cancel) {
        Ok(result) => result,
        Err(error) => {
            // The engine refused before moving anything: remove the new
            // folder, or say where it was left.
            let error = OpsError::from(error);
            if remove_new_folder(&new_folder_uri) {
                return Err(error);
            }
            return Err(OpsError::failed(crate::i18n::format_message(
                "{error} The new folder {uri} was left behind.",
                &[
                    ("error", &error.to_string()),
                    ("uri", &gio::File::for_uri(&new_folder_uri).parse_name()),
                ],
            )));
        }
    };

    if result.done.is_empty() {
        let removed = remove_new_folder(&new_folder_uri);
        // Undo removes the folder only while it is still empty.
        let undo = (!removed).then(|| new_folder_undo(Vec::new(), &new_folder_uri));
        return Ok(CreatedFolderWithItems {
            folder_uri: new_folder_uri,
            outcome: TransferOutcome {
                result,
                created: Vec::new(),
                undo,
            },
            folder_removed: removed,
        });
    }

    let moved: Vec<MovedItem> = result
        .landed
        .iter()
        .map(|item| MovedItem {
            original_uri: item.source.clone(),
            moved_uri: item.destination.clone(),
        })
        .collect();
    let created_items: Vec<String> = result
        .landed
        .iter()
        .map(|item| item.destination.clone())
        .collect();
    let undo = new_folder_undo(moved, &new_folder_uri);
    Ok(CreatedFolderWithItems {
        folder_uri: new_folder_uri,
        outcome: TransferOutcome {
            result,
            created: created_items,
            undo: Some(undo),
        },
        folder_removed: false,
    })
}

/// Removes the empty folder New folder with selection made; true once it
/// is gone. Anything that replaced it, such as another program's file or
/// link, is left alone and counts as the folder being gone.
fn remove_new_folder(uri: &str) -> bool {
    let folder = gio::File::for_uri(uri);
    // On this computer, rmdir removes only an empty directory.
    if let Some(path) = folder.path() {
        return match std::fs::remove_dir(path) {
            Ok(()) => true,
            Err(error) => matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ),
        };
    }
    match folder.query_info(
        gio::FILE_ATTRIBUTE_STANDARD_TYPE,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    ) {
        Ok(info) if info.file_type() == gio::FileType::Directory => {
            match folder.delete(gio::Cancellable::NONE) {
                Ok(()) => true,
                Err(error) => error.matches(gio::IOErrorEnum::NotFound),
            }
        }
        Ok(_) => true,
        Err(error) => error.matches(gio::IOErrorEnum::NotFound),
    }
}

/// Undo New for New folder with selection: moves `moved` back first, then
/// removes the folder at `uri` only if it is empty.
fn new_folder_undo(moved: Vec<MovedItem>, uri: &str) -> UndoRecord {
    let mut steps = Vec::new();
    if !moved.is_empty() {
        steps.push(UndoRecord::Move { items: moved });
    }
    steps.push(UndoRecord::RemadeFolders {
        folders: vec![uri.to_owned()],
    });
    UndoRecord::Replace {
        operation: UndoOperation::New,
        steps,
        replaced: Vec::new(),
        replaced_files: crate::transfer::TrashedFiles::default(),
        replaced_since: 0,
        overwritten: Vec::new(),
    }
}

/// [`create_item`] on the calling thread.
pub(super) fn create_item_blocking(
    folder_uri: &str,
    name: &str,
    kind: ItemKind,
    context: &OperationContext,
) -> Result<CreatedItem, OpsError> {
    validate_name(name)?;
    // A server listing holds shares, not files; nothing can be created there.
    if is_smb_server(folder_uri) {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Open a network share before creating files or folders.",
        )));
    }
    let folder_uri = normalise_item(folder_uri)?;
    context.protection.check(&folder_uri)?;
    context.cancel.check()?;
    let item = gio::File::for_uri(&folder_uri).child(name);
    create_exclusively(&item, kind, context).map_err(|error| name_taken_or(error, name))?;
    Ok(CreatedItem {
        uri: item.uri().to_string(),
        kind,
    })
}

/// OPS-008: creates `item` only when its name is free. Both GIO calls are
/// exclusive, so an item that appears meanwhile is never replaced.
fn create_exclusively(item: &gio::File, kind: ItemKind, context: &OperationContext) -> Result<(), OpsError> {
    let cancellable = Some(context.cancellable());
    match kind {
        ItemKind::Folder => item.make_directory(cancellable)?,
        ItemKind::File => {
            let stream = item.create(gio::FileCreateFlags::NONE, cancellable)?;
            stream.close(cancellable)?;
        }
    }
    Ok(())
}

/// A taken name reported in the app's wording (OPS-008); other failures
/// keep their message.
pub(crate) fn name_taken_or(error: OpsError, name: &str) -> OpsError {
    match error {
        OpsError::Exists(_) => OpsError::Exists(crate::i18n::format_message(
            "An item named “{name}” already exists. Nothing was overwritten.",
            &[("name", name)],
        )),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_uri(path: &std::path::Path) -> String {
        gio::File::for_path(path).uri().to_string()
    }

    #[test]
    fn numbered_names_follow_windows() {
        assert_eq!(numbered_name("New folder", 1), "New folder");
        assert_eq!(numbered_name("New folder", 2), "New folder (2)");
    }

    /// A name with slashes makes folders inside folders, entering one that
    /// exists; Undo takes the outermost new one.
    ///
    /// parity: OPS-007
    #[test]
    fn a_folder_path_creates_each_folder_inside_the_one_before() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::create_dir(temp.path().join("Photos")).expect("an existing folder");
        let context = OperationContext::default();

        let created = glib::MainContext::new().block_on(create_folder_path(
            &folder_uri(temp.path()),
            &["Photos", "2026", "Summer"],
            &context,
        ));

        let created = created.expect("the folders are made");
        assert!(temp.path().join("Photos/2026/Summer").is_dir());
        assert_eq!(created.created.uri, folder_uri(&temp.path().join("Photos/2026")));
        assert_eq!(created.first, folder_uri(&temp.path().join("Photos")));
        let again = glib::MainContext::new().block_on(create_folder_path(
            &folder_uri(temp.path()),
            &["Photos", "2026", "Summer"],
            &context,
        ));
        assert!(matches!(again, Err(OpsError::Exists(_))), "{again:?}");
    }

    /// parity: OPS-001, OPS-008
    #[test]
    fn a_new_folder_takes_the_next_free_number_and_leaves_the_others_alone() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::create_dir(temp.path().join("New folder")).expect("a taken name");
        std::fs::write(temp.path().join("New folder (2)"), b"a file").expect("a taken name");
        let context = OperationContext::default();

        let created = glib::MainContext::new().block_on(create_numbered_folder(
            &folder_uri(temp.path()),
            "New folder",
            &context,
        ));

        let created = created.expect("a free name");
        assert_eq!(created.uri, folder_uri(&temp.path().join("New folder (3)")));
        assert!(temp.path().join("New folder (3)").is_dir());
        let taken = std::fs::read(temp.path().join("New folder (2)")).expect("the file stays");
        assert_eq!(taken, b"a file");
    }

    /// parity: OPS-052
    #[test]
    fn create_folder_with_items_moves_selection_and_leaves_other_items() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::write(temp.path().join("a.txt"), b"alpha").expect("write a");
        std::fs::create_dir(temp.path().join("sub")).expect("mkdir sub");
        std::fs::write(temp.path().join("sub/nested.txt"), b"beta").expect("write nested");
        std::fs::write(temp.path().join("keep.txt"), b"stay").expect("write keep");
        let uris = [
            folder_uri(&temp.path().join("a.txt")),
            folder_uri(&temp.path().join("sub")),
        ];

        let created = glib::MainContext::new()
            .block_on(create_folder_with_items(
                &folder_uri(temp.path()),
                "New folder",
                &uris,
                &OperationContext::default(),
                |_| {},
            ))
            .expect("folder created with items");

        assert!(!created.folder_removed);
        assert_eq!(created.folder_uri, folder_uri(&temp.path().join("New folder")));
        assert!(temp.path().join("New folder/a.txt").is_file());
        assert!(temp.path().join("New folder/sub/nested.txt").is_file());
        assert!(!temp.path().join("a.txt").exists());
        assert!(!temp.path().join("sub").exists());
        assert!(temp.path().join("keep.txt").is_file());
        assert_eq!(created.outcome.result.done.len(), 2);
    }

    /// parity: OPS-052
    #[test]
    fn create_folder_with_items_uses_next_free_numbered_folder() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::create_dir(temp.path().join("New folder")).expect("existing folder");
        std::fs::write(temp.path().join("New folder/keep.txt"), b"keep").expect("write keep");
        std::fs::write(temp.path().join("item.txt"), b"move").expect("write item");
        let uris = [folder_uri(&temp.path().join("item.txt"))];

        let created = glib::MainContext::new()
            .block_on(create_folder_with_items(
                &folder_uri(temp.path()),
                "New folder",
                &uris,
                &OperationContext::default(),
                |_| {},
            ))
            .expect("numbered folder created");

        assert_eq!(
            created.folder_uri,
            folder_uri(&temp.path().join("New folder (2)"))
        );
        assert!(temp.path().join("New folder (2)/item.txt").is_file());
        assert!(temp.path().join("New folder/keep.txt").is_file());
    }

    /// parity: OPS-052
    #[test]
    fn create_folder_with_items_undo_redo_round_trip() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::write(temp.path().join("a.txt"), b"alpha").expect("write a");
        std::fs::create_dir(temp.path().join("sub")).expect("mkdir sub");
        std::fs::write(temp.path().join("sub/b.txt"), b"beta").expect("write b");
        let uris = [
            folder_uri(&temp.path().join("a.txt")),
            folder_uri(&temp.path().join("sub")),
        ];
        let context = OperationContext::default();

        let created = glib::MainContext::new()
            .block_on(create_folder_with_items(
                &folder_uri(temp.path()),
                "New folder",
                &uris,
                &context,
                |_| {},
            ))
            .expect("folder created");
        let undo_record = created.outcome.undo.expect("undo record");
        assert_eq!(undo_record.undo_label(), "Undo New");

        let undone = glib::MainContext::new()
            .block_on(super::super::undo_apply::reverse(&undo_record, &context, |_| {}))
            .expect("undo runs");
        assert!(!temp.path().join("New folder").exists());
        assert_eq!(std::fs::read(temp.path().join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(temp.path().join("sub/b.txt")).unwrap(), b"beta");
        let redo_record = undone.inverse.expect("redo record");
        assert_eq!(
            redo_record
                .operation()
                .label(super::super::JournalDirection::Redo),
            "Redo New"
        );

        let redone = glib::MainContext::new()
            .block_on(super::super::undo_apply::reverse(&redo_record, &context, |_| {}))
            .expect("redo runs");
        assert!(temp.path().join("New folder/a.txt").is_file());
        assert!(temp.path().join("New folder/sub/b.txt").is_file());
        assert!(!temp.path().join("a.txt").exists());
        assert!(!temp.path().join("sub").exists());
        let second_undo = redone.inverse.expect("second undo record");

        let _ = glib::MainContext::new()
            .block_on(super::super::undo_apply::reverse(&second_undo, &context, |_| {}))
            .expect("second undo runs");
        assert!(!temp.path().join("New folder").exists());
        assert!(temp.path().join("a.txt").is_file());
        assert!(temp.path().join("sub/b.txt").is_file());
    }

    /// parity: OPS-052
    #[test]
    fn create_folder_with_items_undo_keeps_folder_if_extra_file_added() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        std::fs::write(temp.path().join("a.txt"), b"alpha").expect("write a");
        let uris = [folder_uri(&temp.path().join("a.txt"))];
        let context = OperationContext::default();

        let created = glib::MainContext::new()
            .block_on(create_folder_with_items(
                &folder_uri(temp.path()),
                "New folder",
                &uris,
                &context,
                |_| {},
            ))
            .expect("folder created");
        std::fs::write(temp.path().join("New folder/extra.txt"), b"keep").expect("write extra");

        let undo_record = created.outcome.undo.expect("undo record");
        let _ = glib::MainContext::new()
            .block_on(super::super::undo_apply::reverse(&undo_record, &context, |_| {}))
            .expect("undo runs");

        assert!(temp.path().join("a.txt").is_file());
        assert!(temp.path().join("New folder/extra.txt").is_file());
    }

    /// parity: OPS-052
    #[test]
    fn create_folder_with_items_cleans_up_empty_folder_when_nothing_moves() {
        let temp = tempfile::tempdir().expect("a temporary folder");
        let missing = [folder_uri(&temp.path().join("missing.txt"))];
        let mut context = OperationContext::default();
        // Skip the missing item without asking interactively.
        context.item_failure = Some(super::super::context::FailureAsker::new(|_| {
            crate::transfer::FailureAnswer::Skip
        }));

        let created = glib::MainContext::new()
            .block_on(create_folder_with_items(
                &folder_uri(temp.path()),
                "New folder",
                &missing,
                &context,
                |_| {},
            ))
            .expect("returns outcome");

        assert!(created.folder_removed);
        assert!(created.outcome.undo.is_none());
        assert!(!temp.path().join("New folder").exists());
    }
}
