// SPDX-License-Identifier: AGPL-3.0-only
//! Whether the system has an inotify watch left.
//!
//! All programs of a user share a number of watches: 1 % of the memory on
//! Linux 5.11 and later, at least 8,192, and 8,192 before. A program that
//! follows a large tree takes one for each folder in it, this app's search
//! index too, and can use them up.

use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use rustix::io::Errno;

/// How many watches a user's programs may have.
const LIMIT: &str = "/proc/sys/fs/inotify/max_user_watches";

/// The part of them the search index leaves to the folders on screen and to
/// other programs: one in so many.
const LEFT_BY_INDEX: usize = 8;

/// The answer of [`ask_for_one`].
#[derive(Debug)]
pub struct Answer {
    /// No watch is left.
    pub is_refused: bool,
    /// Ending a queue takes the kernel far longer than asking: it is ended
    /// with this answer, when nothing waits for it any more.
    _queue: Option<OwnedFd>,
}

/// Asks the kernel for a watch on `folder` and gives it back at once: GIO
/// does not say when it was refused one. Any other failure is left for GIO
/// to report.
///
/// This walks the path as GIO does: ask only for a folder GIO may be given
/// (see [`crate::share_watch::local_folder`]).
pub fn ask_for_one(folder: &Path) -> Answer {
    let queue = inotify::init(CreateFlags::CLOEXEC).ok();
    let watch = queue
        .as_ref()
        .map(|queue| inotify::add_watch(queue, folder, WatchFlags::DELETE_SELF | WatchFlags::ONLYDIR));
    if let (Some(queue), Some(Ok(watch))) = (&queue, watch) {
        let _ = inotify::remove_watch(queue, watch);
    }
    Answer {
        is_refused: watch == Some(Err(Errno::NOSPC)),
        _queue: queue,
    }
}

/// How many of the `wanted` watches the search index may take. Where the
/// system allows few, a folder on screen must not go without because the
/// index has them all.
pub(crate) fn share_of_index(wanted: usize) -> usize {
    let limit = std::fs::read_to_string(LIMIT).ok();
    share_of(wanted, limit.and_then(|limit| limit.trim().parse().ok()))
}

fn share_of(wanted: usize, limit: Option<usize>) -> usize {
    limit.map_or(wanted, |limit| wanted.min(limit - limit / LEFT_BY_INDEX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watch_that_is_left_is_given_back() {
        let folder = tempfile::tempdir().unwrap();
        let answer = ask_for_one(folder.path());
        assert!(!answer.is_refused);
        assert!(
            !ask_for_one(&folder.path().join("missing")).is_refused,
            "GIO says so"
        );
    }

    #[test]
    fn the_index_leaves_some_watches_where_there_are_few() {
        assert_eq!(share_of(8192, Some(8192)), 7168);
        assert_eq!(share_of(8192, Some(65_536)), 8192);
        assert_eq!(share_of(8192, None), 8192);
        assert_eq!(share_of(8192, Some(0)), 0);
    }
}
