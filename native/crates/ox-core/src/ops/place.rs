// SPDX-License-Identifier: AGPL-3.0-only
//! Whether two addresses are one place.
//!
//! A drive may take "Report.txt" and "report.txt" for one name, as FAT and
//! most shares do, or for two, as Linux drives do, and a share does not say
//! which. Undo of a transfer whose items met each other must know: it
//! moves what is at a place, so taking two places for one puts a file
//! where another one was. Folded names only find the candidates here
//! ([`place_key`]); the folder itself decides ([`is_same_place`]).

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

use gio::prelude::*;

/// What the addresses of one place have in common on any drive. Two places
/// may have it in common too, so it never says that they are one.
pub(super) fn place_key(uri: &str) -> String {
    let written_out = String::from_utf8_lossy(&bytes(uri)).into_owned();
    if written_out.is_ascii() {
        return written_out.to_ascii_lowercase();
    }
    let composed = gio::glib::normalize(written_out, gio::glib::NormalizeMode::AllCompose);
    gio::glib::casefold(composed).into()
}

/// The bytes of `uri` with nothing escaped: `(` and `%28` are one spelling.
fn bytes(uri: &str) -> Vec<u8> {
    percent_encoding::percent_decode_str(uri.trim_end_matches('/')).collect()
}

/// Whether `one` and `other` are spelled the same, however escaped.
pub(super) fn is_same_spelling(one: &str, other: &str) -> bool {
    one == other || bytes(one) == bytes(other)
}

/// Whether the addresses `one` and `other` are one place: spelled the same,
/// or two spellings their drive takes for one name. Asks the drive only
/// when they differ in what [`place_key`] ignores. Where nothing is left at
/// one of them, they are two.
pub(super) fn is_same_place(one: &str, other: &str) -> bool {
    if is_same_spelling(one, other) {
        return true;
    }
    if place_key(one) != place_key(other) {
        return false;
    }
    let names = |uri: &str| {
        uri.trim_end_matches('/')
            .split('/')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (one, other) = (names(one), names(other));
    if one.len() != other.len() {
        return false;
    }
    // The folder both are in so far, as `one` spells it.
    let mut folder = String::new();
    for (one, other) in one.iter().zip(&other) {
        if !is_same_spelling(one, other) && !is_one_name(&folder, one, other) {
            return false;
        }
        folder.push_str(one);
        folder.push('/');
    }
    true
}

/// Whether the folder at `folder` takes the escaped names `one` and `other`
/// for one: it answers to both, but does not list both. It may list the
/// item under a third spelling.
fn is_one_name(folder: &str, one: &str, other: &str) -> bool {
    let [one, other] = [one, other].map(|name| gio::File::for_uri(&format!("{folder}{name}")));
    let is_there = |file: &gio::File| {
        file.query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
            != gio::FileType::Unknown
    };
    if !is_there(&one) || !is_there(&other) {
        return false;
    }
    let names = [one, other].map(|file| file.basename().map(PathBuf::into_os_string));
    listed_among(folder, &names).is_some_and(|listed| listed < names.len())
}

/// How many of `names` the folder at `folder` lists; `None` when it cannot
/// be listed.
fn listed_among(folder: &str, names: &[Option<OsString>; 2]) -> Option<usize> {
    let listing = gio::File::for_uri(folder)
        .enumerate_children(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let mut listed = 0;
    for info in listing {
        let name = info.ok()?.name().into_os_string();
        listed += names
            .iter()
            .filter(|wanted| wanted.as_ref() == Some(&name))
            .count();
    }
    Some(listed)
}

/// Places, to be found again under any address of theirs.
#[derive(Debug)]
pub(super) struct Places<T> {
    /// Each address and what is known of it, by its [`place_key`].
    by_key: HashMap<String, Vec<(String, T)>>,
}

impl<T> Default for Places<T> {
    fn default() -> Self {
        Self {
            by_key: HashMap::new(),
        }
    }
}

impl<T> Places<T> {
    /// Adds the place at `uri`.
    pub(super) fn add(&mut self, uri: &str, value: T) {
        self.by_key
            .entry(place_key(uri))
            .or_default()
            .push((uri.to_owned(), value));
    }

    /// What was last added for the place `uri`, of those `wanted`.
    pub(super) fn find(&self, uri: &str, wanted: impl Fn(&T) -> bool) -> Option<&T> {
        let candidates = self.by_key.get(&place_key(uri))?;
        let latest = |is_it: fn(&str, &str) -> bool| {
            let mut found = candidates.iter().rev();
            found.find(|(place, value)| wanted(value) && is_it(uri, place))
        };
        // The drive is asked only when no address is spelled the same.
        latest(is_same_spelling)
            .or_else(|| latest(is_same_place))
            .map(|(_, value)| value)
    }

    /// Whether there is none.
    pub(super) fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

/// The address of every folder around the item at `uri`, the innermost
/// first.
pub(super) fn folders_around(uri: &str) -> impl Iterator<Item = &str> {
    let start = uri.find("://").map_or(0, |scheme| scheme + 3);
    let mut inner = uri.trim_end_matches('/');
    std::iter::from_fn(move || {
        let end = inner.get(start..)?.rfind('/')?;
        inner = &inner[..start + end];
        (end > 0).then_some(inner)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::file_uri;

    /// Two names that differ only in case are two places on this drive,
    /// whether both, one or neither is there, and hard links to one file
    /// are still two.
    #[test]
    fn the_drive_decides_whether_two_names_are_one_place() {
        let temp = tempfile::tempdir().unwrap();
        let [upper, lower] = ["Report.txt", "report.txt"].map(|name| temp.path().join(name));
        let [upper_uri, lower_uri] = [&upper, &lower].map(|path| file_uri(path));
        assert_eq!(place_key(&upper_uri), place_key(&lower_uri));
        assert!(!is_same_place(&upper_uri, &lower_uri), "neither is there");
        std::fs::write(&upper, b"one").unwrap();
        assert!(!is_same_place(&upper_uri, &lower_uri), "one is there");
        std::fs::hard_link(&upper, &lower).unwrap();
        assert!(!is_same_place(&upper_uri, &lower_uri), "both are there");
        assert!(is_same_place(&upper_uri, &upper_uri));
        assert!(is_same_place("file:///tmp/a(1)", "file:///tmp/a%281%29"));
        assert!(
            !is_same_place("file:///tmp/%E9", "file:///tmp/%E8"),
            "both unreadable"
        );
    }

    #[test]
    fn a_place_is_found_by_its_latest_entry_and_its_folders() {
        let mut places = Places::default();
        places.add("file:///tmp/a", 1);
        places.add("file:///tmp/A", 2);
        places.add("file:///tmp/a", 3);
        assert_eq!(places.find("file:///tmp/a", |_| true), Some(&3));
        assert_eq!(places.find("file:///tmp/a", |value| *value < 3), Some(&1));
        assert_eq!(places.find("file:///tmp/A", |_| true), Some(&2));
        assert_eq!(places.find("file:///tmp/b", |_| true), None);
        let around: Vec<&str> = folders_around("smb://nas/work/a/b").collect();
        assert_eq!(around, ["smb://nas/work/a", "smb://nas/work", "smb://nas"]);
    }
}
