// SPDX-License-Identifier: AGPL-3.0-only
//! What changed in a watched folder since the index last read it.
//!
//! New in the native app: the Python app re-read the whole folder for each
//! change, which in a folder of 100,000 files took a second of processor
//! time for one saved file. inotify names the file that changed, so a live
//! update looks at that file alone. Whatever a file's name does not settle
//! by itself still reads the whole folder: a change of a subfolder, a file
//! that decides about other items, and many files at once.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

use super::policy::is_marker_file;

/// Most files of one folder looked at one by one. Beyond it the folder is
/// read as a whole, which costs less for each file.
const MAX_FILES: usize = 64;

/// The file whose lines name the hidden items beside it.
pub(super) const HIDDEN_LIST: &str = ".hidden";

/// What one event says changed in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChangedItem {
    /// Anything in the folder: only reading all of it tells.
    Unknown,
    /// The item with this name, which is not a folder.
    File { name: OsString, event: FileEvent },
    /// The subfolder with this URI was deleted or moved, here or away. A
    /// folder found there now is not the one that was read before.
    FolderReplaced(String),
}

/// What an event says happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileEvent {
    /// It is new.
    Created,
    /// Its contents or attributes changed.
    Written,
    /// It was deleted, or moved here or away. A file moved here takes the
    /// place of one of its name.
    Replaced,
}

/// What happened to one file since its folder was last read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FileChange {
    is_new: bool,
    /// It was written, and was there before.
    is_written: bool,
}

/// Everything that changed in one folder since its last update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChangedItems {
    /// The whole folder has to be read.
    Unknown,
    /// Only these files changed.
    Files(BTreeMap<OsString, FileChange>),
}

impl ChangedItems {
    /// Nothing yet.
    pub(super) fn none() -> Self {
        Self::Files(BTreeMap::new())
    }

    /// Adds what one more event says.
    pub(super) fn add(&mut self, item: ChangedItem) {
        if let Self::Files(files) = self {
            if !add_file(files, item) {
                *self = Self::Unknown;
            }
        }
    }
}

/// Adds what `item` says to `files`; false when only reading the whole
/// folder tells what changed.
fn add_file(files: &mut BTreeMap<OsString, FileChange>, item: ChangedItem) -> bool {
    let ChangedItem::File { name, event } = item else {
        return false;
    };
    let is_one_too_many = files.len() >= MAX_FILES && !files.contains_key(&name);
    if is_one_too_many || decides_about_others(&name) {
        return false;
    }
    let change = files.entry(name).or_default();
    match event {
        FileEvent::Created => change.is_new = true,
        FileEvent::Written => change.is_written |= !change.is_new,
        // The file may have another hard link in the folder. That one holds
        // what was written, no event named it, and nothing is left here that
        // says so. A new file, as programs write before they rename it, has
        // none, unless it was made as a link just now: the one case missed.
        FileEvent::Replaced if change.is_written => return false,
        FileEvent::Replaced => *change = FileChange::default(),
    }
    true
}

/// Whether the file `name` decides whether other items of its folder are
/// indexed: the list of hidden items, or the project file that makes a
/// folder beside it build output.
fn decides_about_others(name: &OsStr) -> bool {
    name == HIDDEN_LIST || is_marker_file(name)
}

#[cfg(test)]
mod tests {
    use super::FileEvent::{Created, Replaced, Written};
    use super::*;

    fn file(name: &str, event: FileEvent) -> ChangedItem {
        ChangedItem::File {
            name: name.into(),
            event,
        }
    }

    fn after(items: impl IntoIterator<Item = ChangedItem>) -> ChangedItems {
        let mut changed = ChangedItems::none();
        for item in items {
            changed.add(item);
        }
        changed
    }

    #[test]
    fn files_are_named_until_there_are_too_many() {
        let names = |count: usize| (0..count).map(|number| file(&format!("{number}.txt"), Written));

        let ChangedItems::Files(files) = after(names(MAX_FILES).chain(names(MAX_FILES))) else {
            panic!("the same files again are not more files");
        };
        assert_eq!(files.len(), MAX_FILES);
        assert_eq!(after(names(MAX_FILES + 1)), ChangedItems::Unknown);
    }

    #[test]
    fn what_a_name_does_not_settle_reads_the_whole_folder() {
        for item in [
            ChangedItem::Unknown,
            ChangedItem::FolderReplaced("file:///data/plans".to_owned()),
            file(".hidden", Written),
            file("Cargo.toml", Created),
            file("pyvenv.cfg", Replaced),
        ] {
            let changed = after([file("a.txt", Written), item.clone(), file("b.txt", Written)]);
            assert_eq!(changed, ChangedItems::Unknown, "{item:?}");
        }
    }

    #[test]
    fn a_file_gone_after_it_was_written_may_have_left_that_in_another_link() {
        let reads_the_folder = |events: &[FileEvent]| {
            after(events.iter().map(|event| file("a", *event))) == ChangedItems::Unknown
        };

        assert!(!reads_the_folder(&[Written]));
        assert!(!reads_the_folder(&[Replaced]), "a deleted file");
        assert!(
            !reads_the_folder(&[Created, Written, Replaced]),
            "a temporary file"
        );
        assert!(!reads_the_folder(&[Replaced, Created, Written, Replaced]));
        assert!(reads_the_folder(&[Written, Replaced]));
        assert!(reads_the_folder(&[Written, Replaced, Created]));
        assert!(reads_the_folder(&[Created, Replaced, Written, Replaced]));
    }
}
