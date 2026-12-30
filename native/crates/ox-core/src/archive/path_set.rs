// SPDX-License-Identifier: AGPL-3.0-only
//! Finding the members of an archive that are at or below any of many
//! paths, such as the thousands of items selected in it, by going over the
//! members once instead of once for each path.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// Up to this many paths are compared with a name one by one, which takes
/// less than hashing it.
const FEW: usize = 8;

/// Member paths to look names up in. A path ending with `/` is a folder
/// and holds every name that starts with it; any other path is one name.
///
/// A name is hashed once from its start, and the hash so far is looked up
/// at the end of each folder on the way: an archive of names thousands of
/// folders deep costs no more than the length of its names.
pub(super) struct PathSet<'a> {
    paths: Vec<&'a str>,
    positions: HashMap<u64, Vec<usize>>,
    hashes: RandomState,
}

impl<'a> PathSet<'a> {
    pub(super) fn of(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut set = Self {
            paths: paths.into_iter().collect(),
            positions: HashMap::new(),
            hashes: RandomState::new(),
        };
        for (position, path) in set.paths.iter().enumerate() {
            let mut whole = None;
            prefixes(&set.hashes, path, |hash, _| whole = Some(hash));
            if let Some(hash) = whole {
                set.positions.entry(hash).or_default().push(position);
            }
        }
        set
    }

    /// Calls `found` with the position of each path that `name` is, or is
    /// below.
    pub(super) fn each_holding(&self, name: &str, mut found: impl FnMut(usize)) {
        if self.paths.len() <= FEW {
            for (position, path) in self.paths.iter().enumerate() {
                let is_held = if path.ends_with('/') {
                    name.starts_with(path)
                } else {
                    !path.is_empty() && name == *path
                };
                if is_held {
                    found(position);
                }
            }
            return;
        }
        prefixes(&self.hashes, name, |hash, prefix| {
            for &position in self.positions.get(&hash).into_iter().flatten() {
                if self.paths[position] == prefix {
                    found(position);
                }
            }
        });
    }

    /// Whether `name` is one of the paths, or below one.
    pub(super) fn holds(&self, name: &str) -> bool {
        let mut is_held = false;
        self.each_holding(name, |_| is_held = true);
        is_held
    }
}

/// Calls `each` with every folder `name` is in, from the outermost, then
/// `name` itself, and their hashes.
fn prefixes(hashes: &RandomState, name: &str, mut each: impl FnMut(u64, &str)) {
    let mut hasher = hashes.build_hasher();
    let mut start = 0;
    for (slash, _) in name.match_indices('/') {
        hasher.write(&name.as_bytes()[start..=slash]);
        start = slash + 1;
        each(hasher.finish(), &name[..start]);
    }
    if start < name.len() {
        hasher.write(&name.as_bytes()[start..]);
        each(hasher.finish(), name);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::archive::zip::{CompressionMethod, DosDateTime, ZipMember};

    /// An empty member `name`.
    pub(in crate::archive) fn member(name: &str) -> ZipMember {
        ZipMember {
            name: name.to_owned(),
            original_name: name.to_owned(),
            flags: 0,
            method: CompressionMethod::Stored,
            crc32: 0,
            compressed_size: 0,
            size: 0,
            header_offset: 0,
            data_limit: 0,
            external_attributes: 0,
            version_made_by: 0,
            modified: DosDateTime::UNKNOWN,
        }
    }

    /// Names in which every kind of near miss comes up, from `seed`.
    pub(in crate::archive) fn some_names(seed: u64, count: usize) -> Vec<String> {
        const PARTS: [&str; 9] = ["a", "A", "ab", "a b", "é", "e\u{301}", "\u{fffd}", "", "a\\b"];
        let mut state = seed;
        let mut next = |below: usize| {
            // Knuth's MMIX generator; its high bits are the random ones.
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).expect("31 bits") % below
        };
        (0..count)
            .map(|_| {
                let mut name = String::new();
                for _ in 0..=next(4) {
                    name.push_str(PARTS[next(PARTS.len())]);
                    name.push('/');
                }
                if next(3) > 0 {
                    name.pop();
                }
                name
            })
            .collect()
    }

    /// The set finds what comparing a name with each path finds.
    #[test]
    fn a_name_is_held_by_the_paths_it_is_or_is_below() {
        let is_within =
            |name: &str, path: &str| name == path || (path.ends_with('/') && name.starts_with(path));
        for seed in 0..200 {
            let paths = some_names(seed, if seed % 2 == 0 { FEW } else { 2 * FEW });
            let set = PathSet::of(paths.iter().map(String::as_str));
            for name in some_names(seed + 1000, 60) {
                let mut found = Vec::new();
                set.each_holding(&name, |position| found.push(position));
                found.sort_unstable();
                let expected: Vec<usize> = (0..paths.len())
                    // The empty path is no member's.
                    .filter(|&position| !paths[position].is_empty() && is_within(&name, &paths[position]))
                    .collect();
                assert_eq!(found, expected, "{name:?} in {paths:?}");
                assert_eq!(set.holds(&name), !expected.is_empty());
            }
        }
    }

    /// ARC-005: a crafted name of 32,000 folders, the longest a ZIP holds,
    /// is hashed once, not once for each folder.
    #[test]
    fn a_name_of_many_folders_is_read_once() {
        let name = "a/".repeat(32_000);
        let mut steps = 0;
        prefixes(&RandomState::new(), &name, |_, _| steps += 1);
        assert_eq!(steps, 32_000);
        let others = (0..FEW).map(|index| ["b/", "a", "a/b/"][index % 3]);
        assert!(!PathSet::of(others.clone().chain(["a/a/b/"])).holds(&name));
        assert!(PathSet::of(others.chain(["a/a/"])).holds(&name));
    }
}
