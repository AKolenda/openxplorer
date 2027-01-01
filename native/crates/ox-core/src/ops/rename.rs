// SPDX-License-Identifier: AGPL-3.0-only
//! Rename (F2).
//!
//! Ports `rename_item` in `v2.0.0:desktop/gio_backend.py` and the check the
//! `rename` branch of `dispatch` in `v2.0.0:desktop/winspace.py` runs first. The
//! rules (OPS-008): the new name is one valid path component; a whole
//! share, a device or a filesystem root is never renamed; the same name is
//! a no-op; the whole tree is checked against the write protection first
//! (XFER-020); and the item is renamed by a native move within its folder
//! that never overwrites (`set_display_name` on a phone, XFER-024).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};

use gio::prelude::*;

use super::context::{on_worker, OperationContext};
use super::create::name_taken_or;
use super::error::OpsError;
use super::undo::UndoRecord;
use crate::gio_node::GioNode;
use crate::location::{require_item_uri, validate_name};
use crate::transfer::{staging_name, Cancellation, Node, SourceChange, TransferError};

/// A finished rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedItem {
    /// The item's URI before the rename.
    pub original_uri: String,
    /// The item's URI now, to select it.
    pub uri: String,
    /// The item's name now.
    pub name: String,
}

impl RenamedItem {
    /// True when the new name was the old one, so nothing changed.
    pub fn is_unchanged(&self) -> bool {
        self.original_uri == self.uri
    }

    /// How Undo renames the item back, or `None` when nothing changed.
    pub fn undo_record(&self) -> Option<UndoRecord> {
        if self.is_unchanged() {
            return None;
        }
        Some(UndoRecord::Rename {
            original_uri: self.original_uri.clone(),
            renamed_uri: self.uri.clone(),
        })
    }
}

/// Renames the item at `uri` to `new_name` within its folder.
///
/// # Errors
///
/// An invalid name, a share, device or filesystem root, a protected
/// location anywhere in the item's tree, a taken name
/// ([`OpsError::Exists`]; nothing is overwritten), cancellation, or the
/// backend's failure.
pub async fn rename_item(
    uri: &str,
    new_name: &str,
    context: &OperationContext,
) -> Result<RenamedItem, OpsError> {
    let uri = uri.to_owned();
    let new_name = new_name.to_owned();
    let context = context.clone();
    on_worker(move || rename_item_blocking(&uri, &new_name, &context)).await
}

/// [`rename_item`] on the calling thread.
pub(super) fn rename_item_blocking(
    uri: &str,
    new_name: &str,
    context: &OperationContext,
) -> Result<RenamedItem, OpsError> {
    rename_item_of_batch(uri, new_name, context, &mut ListedNames::default())
}

/// [`rename_item_blocking`] for one of several renames, which share what
/// they `listed`.
pub(super) fn rename_item_of_batch(
    uri: &str,
    new_name: &str,
    context: &OperationContext,
    listed: &mut ListedNames,
) -> Result<RenamedItem, OpsError> {
    validate_name(new_name)?;
    // OPS-035: a whole share or device is not an item that can be renamed.
    let uri = require_item_uri(uri)?;
    context.protection.check(&uri)?;
    let source = GioNode::new(&uri);
    let Some(folder) = source.parent() else {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Cannot rename a filesystem root.",
        )));
    };
    let destination = folder.child(new_name.as_ref());
    let renamed = RenamedItem {
        original_uri: source.uri(),
        uri: destination.uri(),
        name: new_name.to_owned(),
    };
    if renamed.is_unchanged() {
        return Ok(renamed);
    }
    move_within_folder(&source, destination.as_ref(), context, listed)
        .map_err(|error| rename_refusal(error, &source.display_name(), new_name))?;
    Ok(renamed)
}

/// The message for a rename the backend refused: a taken `new_name`
/// says which name is taken, and a denied permission names the item,
/// `old_name`, in place of GIO's "Error moving file" with the item's
/// whole path, as Windows says it needs permission to rename it. Other
/// refusals keep their messages.
fn rename_refusal(error: OpsError, old_name: &str, new_name: &str) -> OpsError {
    match name_taken_or(error, new_name) {
        OpsError::PermissionDenied(_) => OpsError::PermissionDenied(crate::i18n::format_message(
            "You don't have permission to rename “{name}” here.",
            &[("name", old_name)],
        )),
        other => other,
    }
}

/// Undoes a rename: gives the item at `renamed_uri` its name from
/// `original_uri` back, under the same rules as a rename. The original
/// name is used byte for byte, so a name that is not valid UTF-8 comes
/// back exactly. The renames of one Undo share what they `listed`.
///
/// # Errors
///
/// A location that is no longer in the same folder, a protected location,
/// a taken original name (nothing is overwritten), cancellation, or the
/// backend's failure.
pub(crate) fn rename_back(
    original_uri: &str,
    renamed_uri: &str,
    context: &OperationContext,
    listed: &mut ListedNames,
) -> Result<(), OpsError> {
    let source = GioNode::new(renamed_uri);
    let original = GioNode::new(original_uri);
    if !are_in_same_folder(&source, &original) {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Undo can only rename an item back within its own folder.",
        )));
    }
    context.protection.check(renamed_uri)?;
    move_within_folder(&source, &original, context, listed)
        .map_err(|error| rename_refusal(error, &source.display_name(), &original.display_name()))
}

/// True when `first` and `second` have the same parent folder.
fn are_in_same_folder(first: &GioNode, second: &GioNode) -> bool {
    let (Some(first_folder), Some(second_folder)) = (first.parent(), second.parent()) else {
        return false;
    };
    let first_folder = gio::File::for_uri(&first_folder.uri());
    first_folder.equal(&gio::File::for_uri(&second_folder.uri()))
}

/// The whole-tree write check, then the native same-folder move that never
/// overwrites.
fn move_within_folder(
    source: &GioNode,
    destination: &dyn Node,
    context: &OperationContext,
    listed: &mut ListedNames,
) -> Result<(), OpsError> {
    // XFER-020: every location in the renamed tree and its new location,
    // as `_check_write_tree` with `source_writable=True`, which
    // `rename_item` in `v2.0.0:desktop/gio_backend.py` runs.
    let protection = &context.protection;
    protection.check_tree(source, destination, &context.cancel, SourceChange::Changed)?;
    let (Some(folder), old_name, new_name) = (source.parent(), source.name(), destination.name()) else {
        source.move_native(destination, Some(&context.cancel))?;
        return Ok(());
    };
    let cancel = &context.cancel;
    rename_keeping_case(
        &old_name,
        &new_name,
        |from, to, may_stop| {
            folder
                .child(from)
                .move_native(folder.child(to).as_ref(), may_stop.then_some(cancel))
        },
        |spelling| {
            // Only this computer is asked: a share ignores case anyway, and
            // a phone answers from what GVfs remembers of it.
            folder.walks_by_path().is_some()
                && folder
                    .child(spelling)
                    .info(Some(cancel))
                    .is_err_and(|error| error.is_not_found())
        },
        |again| listed.has_only(folder.as_ref(), &old_name, cancel, again),
        || staging_name().map(OsString::from),
    )?;
    Ok(())
}

/// Renames `old` to `new` in one folder with `move_named`, as
/// [`Node::move_native`] does.
///
/// A folder on a FAT32 or exFAT drive or on a share ignores case, so it
/// says `new` is taken when it differs from `old` only in case: the only
/// item by that name is the one being renamed. Windows 11 then leaves the
/// name as it was, without a word. Here, a case-only change that no other
/// item in the folder matches goes through the temporary name `temporary`
/// gives (a private staging name, which OPS-038 reports and never deletes)
/// and then to `new`; when that second step fails, the item is given `old`
/// back. Neither step stops for the user's Cancel, which `move_named` is
/// told: the item would stay under the hidden name. When it can have
/// neither name, the error says which one it has.
///
/// Whether `old` is the only match is what `is_only` says from a listing
/// of the folder: from one made for an earlier rename, or a new one when
/// asked `again`. An old listing may only send the item through the
/// temporary name, where a name taken since is refused all the same.
///
/// A folder that keeps case needs no listing, and is told by a third
/// spelling of the name that `is_missing` there: the item is renamed at
/// once. That is not asked where an earlier rename's listing says enough.
/// `new` itself is never asked about or tried first in a folder that
/// ignores case: a FUSE driver (exfat-fuse) keeps the answer that it
/// exists for a second, and the second step would be refused too.
fn rename_keeping_case(
    old: &OsStr,
    new: &OsStr,
    mut move_named: impl FnMut(&OsStr, &OsStr, bool) -> Result<(), TransferError>,
    is_missing: impl FnOnce(&OsStr) -> bool,
    mut is_only: impl FnMut(bool) -> bool,
    temporary: impl FnOnce() -> Result<OsString, TransferError>,
) -> Result<(), TransferError> {
    if !differs_only_in_case(old, new) {
        return move_named(old, new, true);
    }
    let is_own_case_change = if is_only(false) {
        true
    } else if third_spelling(old, new).is_some_and(|third| is_missing(&third)) {
        match move_named(old, new, true) {
            // Taken after all: the listing says by which item. By another
            // one, that settles it: a second try could only meet a name
            // that changes hands at that moment.
            Err(TransferError::Exists(_)) if is_only(true) => true,
            settled => return settled,
        }
    } else {
        is_only(true)
    };
    if !is_own_case_change {
        return move_named(old, new, true);
    }
    let temporary = temporary()?;
    move_named(old, &temporary, true)?;
    move_named(&temporary, new, false).map_err(|error| match move_named(&temporary, old, false) {
        Ok(()) => error,
        Err(_) => TransferError::failed(crate::i18n::format_message(
            "The item could not get its name back and is now named {kept}: {reason} Rename it by hand.",
            &[
                ("kept", &temporary.to_string_lossy()),
                ("reason", &error.to_string()),
            ],
        )),
    })
}

/// `old` with one of its letters A to Z in other case, spelled neither as
/// `old` nor as `new`; `None` when it has no such letter. Every folder that
/// ignores case at all ignores it in these letters.
fn third_spelling(old: &OsStr, new: &OsStr) -> Option<OsString> {
    let old = old.to_str()?;
    old.char_indices()
        .filter(|(_, letter)| letter.is_ascii_alphabetic())
        .map(|(at, letter)| {
            let other = if letter.is_ascii_lowercase() {
                letter.to_ascii_uppercase()
            } else {
                letter.to_ascii_lowercase()
            };
            OsString::from(format!("{}{other}{}", &old[..at], &old[at + 1..]))
        })
        .find(|spelling| spelling != new)
}

/// The names in the folders of one batch of renames, listed once: a
/// listing for each file would make the batch slower the more files the
/// folder has.
#[derive(Debug, Default)]
pub(crate) struct ListedNames {
    /// By folder, its names by how a folder that ignores case compares
    /// them.
    folders: HashMap<String, HashMap<String, Vec<OsString>>>,
}

impl ListedNames {
    /// Whether, among the names in `folder`, only `name` itself matches it
    /// in any case. The folder is listed `again`, or the listing an
    /// earlier rename made is asked; without one, or when the folder
    /// cannot be listed, the answer is no.
    fn has_only(&mut self, folder: &dyn Node, name: &OsStr, cancel: &Cancellation, again: bool) -> bool {
        let uri = folder.uri();
        if again {
            let Ok(children) = folder.children(Some(cancel)) else {
                self.folders.remove(&uri);
                return false;
            };
            let mut names: HashMap<String, Vec<OsString>> = HashMap::with_capacity(children.len());
            for name in children.iter().map(|child| child.name()) {
                if let Some(folded) = folded(&name) {
                    names.entry(folded).or_default().push(name);
                }
            }
            self.folders.insert(uri.clone(), names);
        }
        let matching = folded(name).and_then(|folded| self.folders.get(&uri)?.get(&folded));
        matching.is_some_and(|matching| *matching == [name])
    }
}

/// The name `name` as a folder that ignores case compares it, or `None`
/// for a name that is not text.
fn folded(name: &OsStr) -> Option<String> {
    name.to_str().map(str::to_lowercase)
}

/// Whether `new` is `old` in other case.
fn differs_only_in_case(old: &OsStr, new: &OsStr) -> bool {
    old != new && folded(old).is_some_and(|old| folded(new) == Some(old))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that ignores case, as on a FAT32 or exFAT drive: a name is
    /// taken when any item's name matches it in any case. Or one that keeps
    /// case, as on most drives of this computer.
    struct TestFolder {
        ignores_case: bool,
        names: Vec<OsString>,
        /// The rename that fails, by its destination name.
        failing: Option<OsString>,
        /// Names it said were taken, which it keeps saying for a while, as
        /// exfat-fuse does.
        remembered: Vec<OsString>,
        /// An item another program makes once the folder was asked about a
        /// name.
        made_meanwhile: Option<OsString>,
        /// Whether the user cancels once the first item was renamed.
        cancelled: bool,
        /// How often it was listed.
        listings: usize,
        /// How often an item was to be renamed.
        tries: usize,
    }

    impl TestFolder {
        fn new(ignores_case: bool, names: &[&str]) -> Self {
            Self {
                ignores_case,
                names: names.iter().map(OsString::from).collect(),
                failing: None,
                remembered: Vec::new(),
                made_meanwhile: None,
                cancelled: false,
                listings: 0,
                tries: 0,
            }
        }

        fn has(&mut self, name: &OsStr) -> bool {
            let folded = |name: &OsStr| name.to_string_lossy().to_lowercase();
            let ignores_case = self.ignores_case;
            let has = self.remembered.iter().any(|remembered| remembered == name)
                || self
                    .names
                    .iter()
                    .any(|item| item == name || (ignores_case && folded(item) == folded(name)));
            if has {
                self.remembered.push(name.to_owned());
            }
            has
        }

        fn rename(&mut self, from: &OsStr, to: &OsStr) -> Result<(), TransferError> {
            self.tries += 1;
            if self.has(to) {
                return Err(TransferError::Exists(String::new()));
            }
            if self.failing.as_deref() == Some(to) {
                return Err(TransferError::failed("Input/output error"));
            }
            let item = self.names.iter_mut().find(|name| name.as_os_str() == from);
            *item.ok_or_else(|| TransferError::NotFound(String::new()))? = to.to_owned();
            Ok(())
        }

        fn rename_unless_cancelled(
            &mut self,
            from: &OsStr,
            to: &OsStr,
            may_stop: bool,
        ) -> Result<(), TransferError> {
            if self.cancelled && self.tries > 0 && may_stop {
                return Err(TransferError::Cancelled);
            }
            self.rename(from, to)
        }

        fn rename_keeping_case(&mut self, old: &str, new: &str) -> Result<(), TransferError> {
            let folder = std::cell::RefCell::new(self);
            rename_keeping_case(
                OsStr::new(old),
                OsStr::new(new),
                |from, to, may_stop| folder.borrow_mut().rename_unless_cancelled(from, to, may_stop),
                |spelling| {
                    let mut folder = folder.borrow_mut();
                    let is_missing = !folder.has(spelling);
                    let made = folder.made_meanwhile.take();
                    folder.names.extend(made);
                    is_missing
                },
                |again| {
                    let mut folder = folder.borrow_mut();
                    folder.listings += usize::from(again);
                    let matches = |name: &&OsString| folded(name) == folded(OsStr::new(old));
                    again && folder.names.iter().filter(matches).eq([OsStr::new(old)])
                },
                || Ok(OsString::from(".winspace-transfer-0123.part")),
            )
        }
    }

    /// A folder that keeps case is not listed for a case-only rename,
    /// which would take longer the more items it has: the name is free
    /// unless an item has exactly it, also one that another program made a
    /// moment ago, and that item is never replaced.
    ///
    /// parity: OPS-008
    #[test]
    fn a_case_only_rename_does_not_list_a_folder_that_keeps_case() {
        let mut folder = TestFolder::new(false, &["photo.txt", "PHOTO.TXT"]);
        folder
            .rename_keeping_case("photo.txt", "Photo.txt")
            .expect("renamed");
        assert_eq!(folder.names, [OsString::from("Photo.txt"), "PHOTO.TXT".into()]);
        assert_eq!(folder.listings, 0);

        let mut raced = TestFolder::new(false, &["photo.txt"]);
        raced.made_meanwhile = Some("Photo.txt".into());
        assert_eq!(
            raced.rename_keeping_case("photo.txt", "Photo.txt"),
            Err(TransferError::Exists(String::new()))
        );
        assert_eq!(raced.names, [OsString::from("photo.txt"), "Photo.txt".into()]);
        assert_eq!(raced.tries, 1, "a taken name is not tried again");
    }

    /// Cancel after the item got its hidden name does not leave it there.
    #[test]
    fn a_cancel_in_the_middle_of_a_case_change_still_names_the_item() {
        let mut folder = TestFolder::new(true, &["photo.txt"]);
        folder.cancelled = true;

        folder
            .rename_keeping_case("photo.txt", "Photo.txt")
            .expect("renamed");

        assert_eq!(folder.names, [OsString::from("Photo.txt")]);
    }

    /// An item that can have neither name is not left without a word.
    #[test]
    fn an_item_left_under_its_hidden_name_is_told() {
        let mut names = vec![OsString::from("photo.txt")];
        let error = rename_keeping_case(
            OsStr::new("photo.txt"),
            OsStr::new("Photo.txt"),
            |_, to, _| {
                if to != "hidden" {
                    return Err(TransferError::failed("The server is gone."));
                }
                names = vec![to.to_owned()];
                Ok(())
            },
            |_| false,
            |_| true,
            || Ok(OsString::from("hidden")),
        )
        .expect_err("refused");

        assert_eq!(names, [OsString::from("hidden")]);
        assert!(error.to_string().contains("is now named hidden"), "{error}");
    }

    /// A batch lists a folder that ignores case once: the next rename is
    /// answered from the listing an earlier one made, until a new one is
    /// asked for.
    #[test]
    fn a_batch_asks_the_listing_an_earlier_rename_made() {
        let folder = crate::test_support::temporary_folder();
        let write = |name: &str| std::fs::write(folder.path().join(name), name).expect("fixture file");
        write("a.txt");
        write("b.txt");
        let node = GioNode::new(&crate::location::file_uri(folder.path()));
        let mut listed = ListedNames::default();
        let mut has_only =
            |name: &str, again: bool| listed.has_only(&node, OsStr::new(name), &Cancellation::new(), again);

        assert!(!has_only("a.txt", false), "not listed yet");
        assert!(has_only("a.txt", true));
        write("B.txt");
        assert!(has_only("b.txt", false), "from the first listing");
        assert!(!has_only("b.txt", true), "B.txt is there too");
        assert!(!has_only("A.TXT", false), "not this spelling");

        // Listed before, the folder is asked nothing more.
        let mut renamed = Vec::new();
        rename_keeping_case(
            OsStr::new("b.txt"),
            OsStr::new("B.txt"),
            |from, to, _| {
                renamed.push((from.to_owned(), to.to_owned()));
                Ok(())
            },
            |_| panic!("asked about another spelling"),
            |again| {
                assert!(!again, "listed again");
                true
            },
            || Ok(OsString::from("staged")),
        )
        .expect("renamed");
        assert_eq!(
            renamed,
            [
                ("b.txt".into(), "staged".into()),
                ("staged".into(), "B.txt".into())
            ]
        );
    }

    /// The name asked about is neither the item's own nor the new one, and
    /// differs from both in a letter every folder that ignores case folds.
    #[test]
    fn the_third_spelling_is_neither_name() {
        let third = |old: &str, new: &str| third_spelling(OsStr::new(old), OsStr::new(new));

        assert_eq!(third("IMG_1.JPG", "img_1.jpg"), Some("iMG_1.JPG".into()));
        assert_eq!(third("photo", "Photo"), Some("pHoto".into()));
        assert_eq!(third("é 1", "É 1"), None, "no letter A to Z");
        assert_eq!(third("Été", "été"), Some("ÉTé".into()));
        assert_eq!(third("a1", "A1"), None, "only the two names");
    }

    /// A case-only rename on a drive that ignores case (photo.txt to
    /// Photo.txt on FAT32 or exFAT) goes through a temporary name, where
    /// Windows 11 keeps the old name without a word. The new name is never
    /// tried first, which exfat-fuse would remember as taken. Another item
    /// by the new name, in any case, still refuses it, and an item that
    /// cannot take its new name gets its old one back.
    ///
    /// parity: OPS-008
    #[test]
    fn a_case_only_rename_works_on_a_drive_that_ignores_case() {
        let mut folder = TestFolder::new(true, &["photo.txt", "notes.txt"]);
        folder
            .rename_keeping_case("photo.txt", "Photo.txt")
            .expect("renamed");
        assert_eq!(folder.names, [OsString::from("Photo.txt"), "notes.txt".into()]);

        let mut taken = TestFolder::new(true, &["photo.txt", "PHOTO.TXT"]);
        assert_eq!(
            taken.rename_keeping_case("photo.txt", "Photo.txt"),
            Err(TransferError::Exists(String::new()))
        );
        assert_eq!(taken.names, [OsString::from("photo.txt"), "PHOTO.TXT".into()]);

        let mut other = TestFolder::new(true, &["photo.txt", "notes.txt"]);
        assert_eq!(
            other.rename_keeping_case("photo.txt", "Notes.txt"),
            Err(TransferError::Exists(String::new())),
            "not a case-only change"
        );

        let mut failing = TestFolder::new(true, &["photo.txt"]);
        failing.failing = Some("Photo.txt".into());
        assert_eq!(
            failing.rename_keeping_case("photo.txt", "Photo.txt"),
            Err(TransferError::failed("Input/output error"))
        );
        assert_eq!(failing.names, [OsString::from("photo.txt")]);
    }
}
