// SPDX-License-Identifier: AGPL-3.0-only
//! Asking the system to read a file from the disk in order, before it is
//! needed in pieces.
//!
//! A hard disk reads a hundred megabytes a second from one place, but
//! goes to only about a hundred places a second. After the computer was
//! switched on nothing is in memory, and a file used here and there, such as
//! a program or a database, costs one such journey for every piece.

use std::fs::File;
use std::num::NonZeroU64;
use std::ops::Range;

use rustix::fs::Advice;

/// How much is asked for at a time. The kernel cuts a longer request to the
/// device's read-ahead window, 128 KiB unless it was changed, without saying
/// so: one request for a whole file reads only its beginning.
const STEP: NonZeroU64 = NonZeroU64::new(128 * 1024).expect("not zero");

/// Asks for the part `range` of `file` in order, and returns how many bytes
/// were asked for: fewer where the file ends before.
///
/// This is only advice. What is in memory already is not read again, and
/// where the advice cannot be followed the file is read as it is used, as
/// without it. The caller may wait while the disk is busy.
pub fn read_ahead(file: &File, range: Range<u64>) -> u64 {
    let size = file.metadata().map_or(0, |metadata| metadata.len());
    let end = size.min(range.end);
    let mut next = range.start;
    while next < end {
        if rustix::fs::fadvise(file, next, Some(STEP), Advice::WillNeed).is_err() {
            break;
        }
        next = next.saturating_add(STEP.get());
    }
    next.min(end).saturating_sub(range.start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_asked_for_up_to_the_end_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("database");
        let size = 3 * STEP.get() + 1;
        std::fs::write(&path, vec![1; usize::try_from(size).unwrap()]).unwrap();
        let file = File::open(&path).unwrap();

        assert_eq!(read_ahead(&file, 0..u64::MAX), size);
        assert_eq!(read_ahead(&file, 0..STEP.get() + 1), STEP.get() + 1);
        assert_eq!(read_ahead(&file, STEP.get()..u64::MAX), size - STEP.get());
        assert_eq!(read_ahead(&file, 0..0), 0);
        assert_eq!(read_ahead(&file, size..u64::MAX), 0);
        assert_eq!(read_ahead(&file, 2 * size..u64::MAX), 0);
    }

    /// Nothing depends on the advice: what cannot take it is left alone.
    #[test]
    fn what_cannot_be_read_ahead_is_left_alone() {
        assert_eq!(read_ahead(&File::open("/dev/null").unwrap(), 0..u64::MAX), 0);
        let (pipe, _writer) = std::io::pipe().unwrap();
        let pipe = File::from(std::os::fd::OwnedFd::from(pipe));
        assert_eq!(read_ahead(&pipe, 0..u64::MAX), 0);
    }
}
