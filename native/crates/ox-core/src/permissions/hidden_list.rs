// SPDX-License-Identifier: AGPL-3.0-only
//! The Hidden attribute kept in a folder's `.hidden` list (PROP-002,
//! PROP-005).
//!
//! In Windows, Hidden is an attribute: "The file or directory is hidden.
//! It is not included in an ordinary directory listing." Setting it never
//! renames the item, so links, scripts and other apps' recent lists keep
//! working. Linux has no such attribute, but GIO, Nautilus, Dolphin and
//! this app hide every name listed, one per line, in the folder's
//! `.hidden` file. Properties' Hidden box adds the name there instead of
//! renaming the item to a dot-name; an item hidden by its name's leading
//! dot is still shown hidden, and clearing the box then removes the dot,
//! as before.
//!
//! The list is rewritten whole through a new file renamed over it, so a
//! crash never leaves half a list, and every line the app did not ask to
//! change is kept as it was.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

use gio::prelude::*;
use rustix::fs::OFlags;

use crate::private_storage::KernelOpenFlags;

/// The file in a folder that lists the names hidden there.
pub const HIDDEN_LIST: &str = ".hidden";

/// The local path of the `.hidden` list of the folder that holds the item
/// at `uri`; `None` for an item that is not on this computer, where no
/// list can be written and Hidden renames instead.
pub fn hidden_list_for(uri: &str) -> Option<PathBuf> {
    let file = gio::File::for_uri(uri);
    if file.uri_scheme().as_deref() != Some("file") {
        return None;
    }
    Some(file.path()?.parent()?.join(HIDDEN_LIST))
}

/// Whether `name` is listed in the `.hidden` list at `list`. A missing or
/// unreadable list lists nothing.
pub fn is_listed(list: &Path, name: &str) -> bool {
    fs::read_to_string(list).is_ok_and(|text| text.lines().any(|line| line == name))
}

/// The `.hidden` lists of several items' folders, each read once, when the
/// first item of its folder is asked about.
#[derive(Debug, Default)]
pub struct HiddenLists {
    names: HashMap<PathBuf, HashSet<String>>,
}

impl HiddenLists {
    /// Whether the list of the folder that holds the item `name` at `uri`
    /// names it. As with [`is_listed`], a missing or unreadable list lists
    /// nothing.
    pub fn lists(&mut self, uri: &str, name: &str) -> bool {
        let Some(list) = hidden_list_for(uri) else {
            return false;
        };
        self.names
            .entry(list)
            .or_insert_with_key(|list| {
                let text = fs::read_to_string(list).unwrap_or_default();
                text.lines().map(str::to_owned).collect()
            })
            .contains(name)
    }
}

/// Refuses a name that cannot stand on a line of its own.
///
/// # Errors
///
/// An error for an empty name or one holding a line break.
pub fn check_listable(name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains(['\n', '\r']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name with a line break cannot be listed as hidden",
        ));
    }
    Ok(())
}

/// Adds `name` to the `.hidden` list at `list` for `hide`, or removes every
/// line that is exactly `name` for not `hide`. Nothing is written when the
/// list already says so, and a list that would be left empty is removed
/// only if the app is what emptied it. Returns whether anything was written.
///
/// # Errors
///
/// The error of reading or writing the list, or of a name that cannot be
/// listed (one holding a line break).
pub fn set_listed(list: &Path, name: &str, hide: bool) -> io::Result<bool> {
    set_all_listed(list, &[name], hide)
}

/// [`set_listed`] for several items of one folder. The list is read and
/// written once, so either every name is changed or, on an error, none.
/// A list that is a link stays as it is, and so does what it leads to, which
/// may be any other file.
///
/// # Errors
///
/// As [`set_listed`]; one name that cannot be listed refuses them all, and so
/// does a list that is a link.
pub fn set_all_listed(list: &Path, names: &[&str], hide: bool) -> io::Result<bool> {
    for name in names {
        check_listable(name)?;
    }
    let _change = ListChange::begin(list);
    let text = match read_own(list) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let kept: Vec<&str> = if hide {
        // A name is added once, however often it is asked for.
        let mut listed: HashSet<&str> = text.lines().collect();
        let added: Vec<&str> = names.iter().copied().filter(|name| listed.insert(name)).collect();
        if added.is_empty() {
            return Ok(false);
        }
        text.lines().chain(added).collect()
    } else {
        let removed: HashSet<&str> = names.iter().copied().collect();
        let kept: Vec<&str> = text.lines().filter(|line| !removed.contains(line)).collect();
        if kept.len() == text.lines().count() {
            return Ok(false);
        }
        kept
    };
    if kept.iter().all(|line| line.trim().is_empty()) {
        return match fs::remove_file(list) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
    }
    let mut new_text = kept.join("\n");
    new_text.push('\n');
    write_replacing(list, &new_text).map(|()| true)
}

/// The text of `list` itself, never of a file a link at its place leads to.
///
/// # Errors
///
/// That it is a link, or the error of reading it.
fn read_own(list: &Path) -> io::Result<String> {
    let opened = fs::OpenOptions::new()
        .read(true)
        .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
        .open(list);
    let mut file = opened.map_err(|error| {
        if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
            return io::Error::other(crate::i18n::format_message(
                "Refusing to replace a symlink: {path}",
                &[("path", &list.display().to_string())],
            ));
        }
        error
    })?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// The folders whose list this app is changing, by device and inode, so
/// two paths to one folder count as one.
static CHANGING: Mutex<BTreeSet<(u64, u64)>> = Mutex::new(BTreeSet::new());
/// Told when a folder leaves [`CHANGING`].
static CHANGED: Condvar = Condvar::new();

/// The only change to one folder's list until dropped. Two Properties
/// windows may apply at once, one of them on a worker thread, and neither
/// may write over what the other just listed.
struct ListChange {
    /// `None` when the folder cannot be read; its list cannot be either.
    folder: Option<(u64, u64)>,
}

impl ListChange {
    /// Waits until no other change to the folder of `list` runs.
    fn begin(list: &Path) -> Self {
        let folder = list
            .parent()
            .and_then(|folder| fs::metadata(folder).ok())
            .map(|folder| (folder.dev(), folder.ino()));
        if let Some(folder) = folder {
            let changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
            CHANGED
                .wait_while(changing, |changing| changing.contains(&folder))
                .unwrap_or_else(PoisonError::into_inner)
                .insert(folder);
        }
        Self { folder }
    }
}

impl Drop for ListChange {
    fn drop(&mut self) {
        if let Some(folder) = self.folder {
            CHANGING
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&folder);
            CHANGED.notify_all();
        }
    }
}

/// Writes `text` to a new file beside `list` and renames it over `list`.
fn write_replacing(list: &Path, text: &str) -> io::Result<()> {
    let folder = list.parent().unwrap_or_else(|| Path::new("."));
    let staging = folder.join(format!(".hidden.openxplorer-{}.part", std::process::id()));
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        file.write_all(text.as_bytes())?;
        // Who may read the list stays as it was.
        if let Ok(old) = fs::symlink_metadata(list) {
            file.set_permissions(old.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&staging, list)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&staging);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list after `names` were hidden or shown, and its inode, which
    /// every write of the list changes.
    fn changed(list: &Path, names: &[&str], hide: bool) -> Option<(String, u64)> {
        set_all_listed(list, names, hide).expect("the list is changed");
        let inode = fs::metadata(list).ok()?.ino();
        Some((fs::read_to_string(list).expect("the list"), inode))
    }

    /// Several names change the list as one after another would: other
    /// lines, blank and doubled ones too, stay where they are, a listed
    /// name is not added again, and every line naming an item shown again
    /// goes. The list the last name leaves is removed, and one that
    /// already says so is not written.
    ///
    /// parity: PROP-002
    #[test]
    fn several_names_change_a_list_as_one_after_another_would() {
        let texts = [
            "",
            "Other.txt\n",
            "b.txt\n\nOther.txt\nb.txt\nOther.txt",
            " \nb.txt\n",
            "a.txt\nb.txt\n",
        ];
        let folder = tempfile::tempdir().expect("a folder");
        let (together, single) = (folder.path().join("together"), folder.path().join("single"));
        for text in texts {
            for hide in [true, false] {
                for names in [&["a.txt", "b.txt", "a.txt"][..], &["b.txt"], &["c d.txt"], &[]] {
                    let lists = [&together, &single].map(|folder| {
                        fs::create_dir_all(folder).expect("a folder");
                        folder.join(HIDDEN_LIST)
                    });
                    for list in &lists {
                        let _ = fs::remove_file(list);
                        if !text.is_empty() {
                            fs::write(list, text).expect("a list");
                        }
                    }
                    set_all_listed(&lists[0], names, hide).expect("changed together");
                    for name in names {
                        set_listed(&lists[1], name, hide).expect("changed one by one");
                    }
                    let [together, single] = lists.map(|list| fs::read_to_string(list).ok());
                    assert_eq!(together, single, "{names:?} in {text:?}, hide: {hide}");
                }
            }
        }

        let list = folder.path().join(HIDDEN_LIST);
        let first = changed(&list, &["a.txt", "b.txt"], true);
        assert_eq!(
            first.as_ref().map(|(text, _)| text.as_str()),
            Some("a.txt\nb.txt\n")
        );
        assert_eq!(
            changed(&list, &["b.txt", "a.txt"], true),
            first,
            "not written again"
        );
        assert_eq!(changed(&list, &["c.txt"], false), first, "not written again");
        assert_eq!(changed(&list, &["b.txt", "a.txt"], false), None, "removed");
    }

    /// One name that no line can hold refuses the whole change.
    ///
    /// parity: PROP-002
    #[test]
    fn a_name_with_a_line_break_changes_nothing() {
        let folder = tempfile::tempdir().expect("a folder");
        let list = folder.path().join(HIDDEN_LIST);
        fs::write(&list, "Other.txt\n").expect("a list");

        for name in ["two\nlines", "two\rlines", ""] {
            assert!(set_all_listed(&list, &["a.txt", name], true).is_err());
        }

        assert_eq!(fs::read_to_string(&list).expect("the list"), "Other.txt\n");
    }

    /// Changes made at the same time, through two paths to the folder, all
    /// reach its list.
    ///
    /// parity: PROP-002
    #[test]
    fn changes_at_the_same_time_all_reach_the_list() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Letters");
        fs::create_dir(&folder).expect("a folder");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).expect("a link");

        std::thread::scope(|scope| {
            for (thread, folder) in [&folder, &link, &folder, &link].into_iter().enumerate() {
                scope.spawn(move || {
                    for index in 0..20 {
                        let name = format!("{thread}-{index}.txt");
                        set_listed(&folder.join(HIDDEN_LIST), &name, true).expect("listed");
                    }
                });
            }
        });

        let text = fs::read_to_string(folder.join(HIDDEN_LIST)).expect("the list");
        assert_eq!(text.lines().collect::<HashSet<_>>().len(), 80);
    }

    /// Each folder's list is read once, however many items it holds.
    ///
    /// parity: PROP-002
    #[test]
    fn a_folders_list_is_read_once_for_all_its_items() {
        let folder = tempfile::tempdir().expect("a folder");
        let list = folder.path().join(HIDDEN_LIST);
        fs::write(&list, "a.txt\nb.txt\n").expect("a list");
        let uri = |name: &str| gio::File::for_path(folder.path().join(name)).uri();
        let mut lists = HiddenLists::default();

        assert!(lists.lists(&uri("a.txt"), "a.txt"));
        fs::remove_file(&list).expect("the list goes");

        assert!(
            lists.lists(&uri("b.txt"), "b.txt"),
            "known from the first reading"
        );
        assert!(!lists.lists(&uri("c.txt"), "c.txt"));
        assert!(
            !lists.lists("smb://server/share/a.txt", "a.txt"),
            "not on this computer"
        );
    }

    /// Only a list that was written counts as a change.
    ///
    /// parity: PROP-004, OPS-029
    #[test]
    fn a_list_that_says_so_already_is_not_written() {
        let folder = tempfile::tempdir().expect("a folder");
        let list = folder.path().join(HIDDEN_LIST);
        for (names, hide, is_written) in [
            (&["a.txt"][..], false, false),
            (&["a.txt"], true, true),
            (&["a.txt"], true, false),
            (&["a.txt", "b.txt"], true, true),
            (&["c.txt"], false, false),
            (&["a.txt", "b.txt"], false, true),
        ] {
            let written = set_all_listed(&list, names, hide).expect("the list is read");
            assert_eq!(written, is_written, "{names:?}, {hide}");
        }
        assert!(!list.exists());
    }

    /// Who may read the list stays as it was.
    #[test]
    fn a_changed_list_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().expect("a folder");
        let list = root.path().join(HIDDEN_LIST);
        fs::write(&list, "old\n").expect("the list");
        fs::set_permissions(&list, fs::Permissions::from_mode(0o600)).expect("private");
        set_listed(&list, "new", true).expect("hidden");
        let mode = fs::metadata(&list).expect("the list").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// A list that is a link stays as it is, whether it leads out of its
    /// folder, to another file in it or nowhere, and so does what it leads to.
    ///
    /// parity: PROP-002
    #[test]
    fn a_list_that_is_a_link_is_left_alone() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("folder");
        fs::create_dir(&folder).expect("a folder");
        let list = folder.join(HIDDEN_LIST);
        for (place, exists) in [("../outside.txt", true), ("inside.txt", true), ("gone", false)] {
            let target = folder.join(place);
            if exists {
                fs::write(&target, "old\n").expect("a file");
            }
            std::os::unix::fs::symlink(place, &list).expect("the link");

            for hide in [true, false] {
                let refused = set_all_listed(&list, &["new", "old"], hide).expect_err(place);
                assert!(refused.to_string().starts_with("Refusing to replace a symlink"));
            }

            assert_eq!(fs::read_link(&list).expect("the link"), Path::new(place));
            assert_eq!(
                fs::read_to_string(&target).ok().as_deref(),
                exists.then_some("old\n")
            );
            fs::remove_file(&list).expect("removed");
        }
    }
}
