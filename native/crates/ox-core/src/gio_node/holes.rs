// SPDX-License-Identifier: AGPL-3.0-only
//! Files with holes copied with their holes.
//!
//! A hole is a part of a file that was never written: it reads as zeros
//! and takes no room. The disk of a virtual machine, a disk image and a
//! database can be mostly holes. The kernel's plain copy and GIO's read
//! those zeros and write them, so a 100 GB disk that holds 10 GB took
//! 100 GB, and the time to write them. Here only what the file holds is
//! written, and the rest of the copy is left a hole too.
//!
//! A copy must hold what the original held. `SEEK_DATA` says where the
//! holes are, and file systems have called fresh data a hole before it
//! reached the drive (`OpenZFS` until 2.2.2, for one). So:
//!
//! - Only the file systems in [`KEEP_HOLES`] are asked, on both sides.
//!   Everything else (ZFS, shares, FUSE, overlays, FAT, exFAT and NTFS) is
//!   copied whole, as before.
//! - A hole is believed only of a file that nothing has written or changed
//!   for [`QUIET`], which is checked again after each answer. The holes of
//!   any other file, such as the disk of a running virtual machine, are
//!   read, and what is not zero is written.
//!
//! As in the kernel's plain copy, every byte of the copy is thus what the
//! original held there at some moment of the copy, later bytes no earlier
//! than the ones before them.

use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, SystemTime};

use rustix::fs::{fstat, ftruncate, seek, SeekFrom, Stat};
use rustix::io::Errno;

use super::kernel_copy::{kernel_cannot_copy, STEP};
use crate::transfer::{Cancellation, TransferError};

/// The file systems, by the type `fstatfs` reports, whose holes are kept:
/// ext2 to ext4, Btrfs, XFS and tmpfs.
const KEEP_HOLES: [u32; 4] = [0xEF53, 0x9123_683E, 0x5846_5342, 0x0102_1994];

/// The fewest bytes of holes worth looking for.
const LEAST: u64 = 64 * 1024;

/// How long a file must have been left alone for its holes to be believed.
const QUIET: Duration = Duration::from_mins(1);

/// The most read at once.
const READ: usize = 1024 * 1024;

/// The pieces a hole that was read is written in, where not all zeros.
const PIECE: usize = 64 * 1024;

/// Whether the file `stat` describes takes less room than it is long. This
/// costs a file without holes nothing.
pub(super) fn takes_less_room(stat: &Stat) -> bool {
    let size = u64::try_from(stat.st_size).unwrap_or(0);
    size.saturating_sub(room(stat)) >= LEAST
}

/// The bytes the file `stat` describes takes on its drive.
fn room(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks).unwrap_or(0).saturating_mul(512)
}

/// Whether the file system of `file` keeps holes and says truly where they
/// are.
pub(super) fn keeps_holes(file: impl AsFd) -> bool {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the type is a 32-bit number, held in a wider one on some machines"
    )]
    let kind = rustix::fs::fstatfs(file).map(|status| status.f_type as u32);
    kind.is_ok_and(|kind| KEEP_HOLES.contains(&kind))
}

/// Whether `block` holds nothing but zeros.
pub(crate) fn is_empty(block: &[u8]) -> bool {
    // Wide words, which the compiler compares many at a time.
    let (words, rest) = block.as_chunks::<16>();
    rest.iter().all(|byte| *byte == 0) && words.iter().all(|word| u128::from_ne_bytes(*word) == 0)
}

/// The copy of one file with holes.
pub(super) struct HoleCopy<'a> {
    input: BorrowedFd<'a>,
    output: BorrowedFd<'a>,
    /// What the original was when it was opened.
    stat: &'a Stat,
    /// Its size then: as in the plain copy, no more is copied, so a file
    /// that grows meanwhile still ends.
    size: u64,
    /// Whether nothing had changed the original for [`QUIET`].
    was_quiet: bool,
    /// The bytes copied or read so far, and those expected.
    work: (u64, u64),
    /// How far the copy had come at the last report.
    reported_at: u64,
    /// Used where the kernel does not copy between the two files.
    buffer: Vec<u8>,
    kernel_copies: bool,
    /// `lseek(2)`; a test's file system that calls data a hole.
    seek: Seek,
}

/// `lseek(2)`.
type Seek = fn(BorrowedFd<'_>, SeekFrom) -> Result<u64, Errno>;

impl<'a> HoleCopy<'a> {
    /// The copy of `input`, which `stat` describes, into the new and empty
    /// file `output`; `None` when it has no holes or they cannot be kept.
    /// The place `input` is read from is then its start, as before.
    ///
    /// # Errors
    ///
    /// The system's, going back to the start.
    pub(super) fn of(
        input: BorrowedFd<'a>,
        output: BorrowedFd<'a>,
        stat: &'a Stat,
    ) -> Result<Option<Self>, Errno> {
        Self::quiet_for(QUIET, input, output, stat)
    }

    /// [`Self::of`], believing the holes of a file left alone for `quiet`.
    fn quiet_for(
        quiet: Duration,
        input: BorrowedFd<'a>,
        output: BorrowedFd<'a>,
        stat: &'a Stat,
    ) -> Result<Option<Self>, Errno> {
        if !takes_less_room(stat) || !keeps_holes(input) || !keeps_holes(output) {
            return Ok(None);
        }
        let size = u64::try_from(stat.st_size).unwrap_or(0);
        // A file system that does not know says the first hole is the end.
        let has_holes = seek(input, SeekFrom::Hole(0)).is_ok_and(|hole| hole < size);
        seek(input, SeekFrom::Start(0))?;
        if !has_holes {
            return Ok(None);
        }
        let was_quiet = left_alone_for(stat, quiet);
        let expected = if was_quiet { room(stat) } else { size };
        Ok(Some(Self {
            input,
            output,
            stat,
            size,
            was_quiet,
            work: (0, expected.max(1)),
            reported_at: 0,
            buffer: Vec::new(),
            kernel_copies: true,
            seek: |file, to| seek(file, to),
        }))
    }

    /// Copies the file. `progress` receives how far the copy is and the
    /// file's size after each [`STEP`], and may wait.
    ///
    /// # Errors
    ///
    /// A failure while copying, a file cut shorter meanwhile, or
    /// [`TransferError::Cancelled`]. What was copied stays in the output.
    pub(super) fn run(
        mut self,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        let mut at = 0;
        while at < self.size {
            cancel.check()?;
            let data = match (self.seek)(self.input, SeekFrom::Data(at)) {
                Ok(data) => data.min(self.size),
                // Nothing more up to the end.
                Err(Errno::NXIO) => self.size,
                Err(error) => return Err(error.into()),
            };
            let next = if data > at {
                self.pass_hole(at, data, cancel, progress)?
            } else {
                let end = match (self.seek)(self.input, SeekFrom::Hole(at)) {
                    Ok(end) => end.min(self.size),
                    Err(Errno::NXIO) => return Err(changed()),
                    Err(error) => return Err(error.into()),
                };
                self.copy_data(at, end, cancel, progress)?
            };
            at = next;
        }
        progress(self.size, self.size);
        Ok(())
    }

    /// Leaves `from` to `to` a hole in the copy, reading them first unless
    /// the original's word for it can be believed; returns `to`.
    fn pass_hole(
        &mut self,
        from: u64,
        to: u64,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, TransferError> {
        if !self.is_untouched()? {
            let mut at = from;
            while at < to {
                cancel.check()?;
                let read = self.read(at, to)?;
                for (index, piece) in self.buffer[..read].chunks(PIECE).enumerate() {
                    if !is_empty(piece) {
                        write_at(self.output, piece, at + (index * PIECE) as u64)?;
                    }
                }
                at += read as u64;
                self.work.0 += read as u64;
                // The copy is as long as what it holds is right, so one
                // that stops here never looks whole.
                ftruncate(self.output, at)?;
                self.report(at, progress);
            }
        }
        ftruncate(self.output, to)?;
        Ok(to)
    }

    /// Whether nothing has written or changed the original, up to now, for
    /// long enough to believe what was just said of its holes. Any write
    /// moves its times before it changes a byte.
    fn is_untouched(&self) -> Result<bool, Errno> {
        if !self.was_quiet {
            return Ok(false);
        }
        let now = fstat(self.input)?;
        let state = |stat: &Stat| {
            (
                stat.st_size,
                (stat.st_mtime, stat.st_mtime_nsec),
                (stat.st_ctime, stat.st_ctime_nsec),
            )
        };
        Ok(state(&now) == state(self.stat))
    }

    /// Copies the bytes `from` to `to`; returns `to`.
    fn copy_data(
        &mut self,
        from: u64,
        to: u64,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, TransferError> {
        let mut at = from;
        while at < to {
            cancel.check()?;
            let copied = self.copy_some(at, to)?;
            at += copied;
            self.work.0 += copied;
            self.report(at, progress);
        }
        Ok(to)
    }

    /// Copies some of the bytes `from` to `to`, and says how many.
    fn copy_some(&mut self, from: u64, to: u64) -> Result<u64, TransferError> {
        while self.kernel_copies {
            let step = usize::try_from(STEP.min(to - from)).unwrap_or(usize::MAX);
            let (mut read_at, mut write_at) = (from, from);
            match rustix::fs::copy_file_range(
                self.input,
                Some(&mut read_at),
                self.output,
                Some(&mut write_at),
                step,
            ) {
                // Reading says whether the file has become shorter.
                Ok(0) => break,
                Ok(copied) => return Ok(copied as u64),
                Err(Errno::INTR) => {}
                // Two file systems, or a kernel without the call.
                Err(error) if kernel_cannot_copy(error) => self.kernel_copies = false,
                Err(error) => return Err(error.into()),
            }
        }
        let read = self.read(from, to)?;
        write_at(self.output, &self.buffer[..read], from)?;
        Ok(read as u64)
    }

    /// Reads up to [`READ`] of the bytes `from` to `to` into the buffer.
    ///
    /// # Errors
    ///
    /// The system's, and a file that ends before `from`.
    fn read(&mut self, from: u64, to: u64) -> Result<usize, TransferError> {
        self.buffer.resize(READ, 0);
        let wanted = usize::try_from(to - from).map_or(READ, |left| left.min(READ));
        loop {
            match rustix::io::pread(self.input, &mut self.buffer[..wanted], from) {
                Ok(0) => return Err(changed()),
                Ok(read) => return Ok(read),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Reports a copy that has come to `at`. A hole takes no time, so the
    /// file's size is spread over the bytes that do: the speed and the time
    /// left then stay steady. Never more than `at`, up to which the copy is
    /// right, as the transfer journal continues one from what was reported.
    fn report(&mut self, at: u64, progress: &mut dyn FnMut(u64, u64)) {
        if at - self.reported_at < STEP {
            return;
        }
        self.reported_at = at;
        let (done, expected) = self.work;
        let share = u128::from(self.size) * u128::from(done) / u128::from(expected);
        progress(u64::try_from(share).unwrap_or(u64::MAX).min(at), self.size);
    }
}

/// Whether nothing has written or changed the file `stat` describes for
/// `quiet`. A time still to come is no proof.
fn left_alone_for(stat: &Stat, quiet: Duration) -> bool {
    let newest = stat.st_mtime.max(stat.st_ctime);
    let Ok(newest) = u64::try_from(newest) else {
        return false;
    };
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH + Duration::from_secs(newest))
        .is_ok_and(|age| age >= quiet)
}

/// Writes all of `block` at `at`.
fn write_at(output: BorrowedFd<'_>, mut block: &[u8], mut at: u64) -> Result<(), Errno> {
    while !block.is_empty() {
        match rustix::io::pwrite(output, block, at) {
            Ok(0) => return Err(Errno::IO),
            Ok(written) => {
                block = &block[written..];
                at += written as u64;
            }
            Err(Errno::INTR) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The original is shorter than it was: never a short copy.
fn changed() -> TransferError {
    TransferError::failed(crate::i18n::gettext(
        "The original changed while it was copied, so the copy was not kept. Nothing was published.",
    ))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File, OpenOptions};
    use std::os::unix::fs::{FileExt, MetadataExt};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use super::*;

    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;

    /// A folder whose file system keeps holes; `None`, said in the log,
    /// where the tests' folder is on another one.
    fn folder() -> Option<tempfile::TempDir> {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let kind = rustix::fs::statfs(folder.path()).unwrap().f_type;
        if keeps_holes(File::open(folder.path()).unwrap()) {
            eprintln!("holes are tested on a file system of type {kind:x}");
            return Some(folder);
        }
        eprintln!("NOT TESTED: no holes are kept on a file system of type {kind:x}");
        None
    }

    /// Numbers that look random and are the same in each run.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % limit
        }
    }

    /// Copies `source` to the new file `target`, believing holes of files
    /// left alone for `quiet`; the reports, or `None` when it was left to
    /// the plain copy.
    fn copy(source: &Path, target: &Path, quiet: Duration) -> Option<Vec<u64>> {
        let (input, output) = (File::open(source).unwrap(), File::create_new(target).unwrap());
        let stat = fstat(&input).unwrap();
        let copy = HoleCopy::quiet_for(quiet, input.as_fd(), output.as_fd(), &stat).unwrap()?;
        let mut reports = Vec::new();
        copy.run(&Cancellation::new(), &mut |done, total| {
            assert_eq!(total, stat.st_size.cast_unsigned());
            assert!(
                output.metadata().unwrap().len() >= done,
                "nothing past the end is reported"
            );
            reports.push(done);
        })
        .unwrap();
        Some(reports)
    }

    fn same(first: &Path, second: &Path) -> bool {
        fs::read(first).unwrap() == fs::read(second).unwrap()
    }

    /// A copy holds the original's bytes and its length, whatever the
    /// original's layout, and takes no more room than the original and a
    /// piece for each part; its holes believed, or read and found empty.
    ///
    /// parity: OPS-021
    #[test]
    fn a_copy_of_a_file_with_holes_is_the_same_file_with_holes() {
        let Some(folder) = folder() else { return };
        let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
        for round in 0..60 {
            let source = folder.path().join("source");
            let file = File::create(&source).unwrap();
            let size = 128 * KIB + numbers.below(40 * MIB);
            file.set_len(size).unwrap();
            let parts = numbers.below(6);
            for _ in 0..parts {
                let mut at = numbers.below(size);
                if numbers.below(2) == 0 {
                    at &= !4095;
                }
                let length = (1 + numbers.below(300 * KIB)).min(size - at);
                // Zeros that were written are data like any other.
                let byte = if numbers.below(4) == 0 { 0 } else { 0xA5 };
                file.write_all_at(&vec![byte; usize::try_from(length).unwrap()], at)
                    .unwrap();
            }
            if numbers.below(2) == 0 {
                file.sync_all().unwrap();
            }
            for quiet in [Duration::ZERO, QUIET] {
                let target = folder.path().join("target");
                let reports = copy(&source, &target, quiet);
                if reports.is_none() {
                    assert!(
                        room(&fstat(&file).unwrap()) + LEAST > size || parts > 0,
                        "round {round}: left alone"
                    );
                    fs::remove_file(&target).unwrap();
                    continue;
                }
                assert!(same(&source, &target), "round {round}, {quiet:?}");
                let (original, copied) = (fs::metadata(&source).unwrap(), fs::metadata(&target).unwrap());
                assert_eq!(copied.len(), size);
                let most = original.blocks() * 512 + (parts + 1) * 4 * PIECE as u64;
                assert!(
                    copied.blocks() * 512 <= most,
                    "round {round}: {} of {most}",
                    copied.blocks() * 512
                );
                fs::remove_file(&target).unwrap();
            }
            fs::remove_file(&source).unwrap();
        }
    }

    /// What was written before a copy began is in the copy, and nothing is
    /// in it that was not in the original by its end, while another program
    /// goes on writing, into holes too: the disk of a running virtual
    /// machine.
    ///
    /// parity: OPS-021
    #[test]
    fn a_file_written_while_it_is_copied_loses_nothing() {
        const BLOCK: u64 = 4 * KIB;
        const BLOCKS: u64 = 16 * 1024;
        let Some(folder) = folder() else { return };
        let source = folder.path().join("disk.img");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&source)
            .unwrap();
        file.set_len(BLOCKS * BLOCK).unwrap();
        // The number of the last write of each block that was finished, and
        // of the last that was begun.
        let finished: Vec<AtomicU64> = (0..BLOCKS).map(|_| AtomicU64::new(0)).collect();
        let begun: Vec<AtomicU64> = (0..BLOCKS).map(|_| AtomicU64::new(0)).collect();
        let is_over = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut numbers = Numbers(77);
                let mut write = 0_u64;
                while !is_over.load(Ordering::SeqCst) {
                    write += 1;
                    // Mostly near one place, so that holes stay.
                    let near = (write / 200 * 997) % BLOCKS;
                    let index = usize::try_from((near + numbers.below(64)) % BLOCKS).unwrap();
                    begun[index].store(write, Ordering::SeqCst);
                    file.write_all_at(&write.to_le_bytes().repeat(512), index as u64 * BLOCK)
                        .unwrap();
                    finished[index].store(write, Ordering::SeqCst);
                    if write.is_multiple_of(5_000) {
                        file.sync_data().unwrap();
                    }
                }
            });
            let mut copies = 0;
            for round in 0..40 {
                // Holes that would be believed are read once a write moves
                // the file's times.
                let quiet = if round % 2 == 0 { Duration::ZERO } else { QUIET };
                let before: Vec<u64> = finished
                    .iter()
                    .map(|write| write.load(Ordering::SeqCst))
                    .collect();
                let target = folder.path().join("copy.img");
                let copied = copy(&source, &target, quiet).is_some();
                let bytes = fs::read(&target).unwrap();
                fs::remove_file(&target).unwrap();
                if !copied {
                    continue;
                }
                copies += 1;
                assert_eq!(bytes.len() as u64, BLOCKS * BLOCK);
                for (index, block) in bytes.chunks(4096).enumerate() {
                    let held = u64::from_le_bytes(block[..8].try_into().unwrap());
                    let last = begun[index].load(Ordering::SeqCst);
                    assert!(
                        (before[index]..=last).contains(&held),
                        "round {round}, block {index}: {held}, not {} to {last}",
                        before[index]
                    );
                }
            }
            is_over.store(true, Ordering::SeqCst);
            assert!(copies > 0, "the file had holes in some of the rounds");
        });
    }

    /// A file system that calls everything a hole, as `OpenZFS` called data
    /// that had not reached the drive, takes nothing from the copy of a file
    /// that was just written, or is written while it is copied.
    #[test]
    fn data_called_a_hole_is_copied_all_the_same() {
        let Some(folder) = folder() else { return };
        let (source, target) = (folder.path().join("source"), folder.path().join("target"));
        let file = File::create(&source).unwrap();
        file.set_len(50 * MIB).unwrap();
        file.write_all_at(&[1], 20 * MIB + 5).unwrap();
        file.write_all_at(&vec![2; 100_000], 40 * MIB).unwrap();
        for is_written_meanwhile in [false, true] {
            let (input, output) = (File::open(&source).unwrap(), File::create(&target).unwrap());
            let stat = fstat(&input).unwrap();
            let quiet = if is_written_meanwhile {
                Duration::ZERO
            } else {
                QUIET
            };
            let mut copy = HoleCopy::quiet_for(quiet, input.as_fd(), output.as_fd(), &stat)
                .unwrap()
                .expect("a file with holes");
            copy.seek = |_, to| match to {
                SeekFrom::Data(_) => Err(Errno::NXIO),
                _ => unreachable!("there is no data to end"),
            };
            if is_written_meanwhile {
                std::thread::sleep(Duration::from_millis(20));
                file.write_all_at(&[3], 30 * MIB).unwrap();
            }
            copy.run(&Cancellation::new(), &mut |_, _| {}).unwrap();
            assert!(
                same(&source, &target),
                "written meanwhile: {is_written_meanwhile}"
            );
        }
    }

    /// A file cut shorter while it is copied, inside a hole or not, never
    /// gives a copy that passes for whole.
    #[test]
    fn a_file_cut_shorter_meanwhile_is_an_error() {
        let Some(folder) = folder() else { return };
        for (quiet, cut) in [(Duration::ZERO, 20 * MIB), (QUIET, 40 * MIB)] {
            let (source, target) = (folder.path().join("source"), folder.path().join("target"));
            let file = File::create(&source).unwrap();
            file.set_len(100 * MIB).unwrap();
            file.write_all_at(&vec![1; usize::try_from(17 * MIB).unwrap()], 0)
                .unwrap();
            let (input, output) = (File::open(&source).unwrap(), File::create(&target).unwrap());
            let stat = fstat(&input).unwrap();
            let copy = HoleCopy::quiet_for(quiet, input.as_fd(), output.as_fd(), &stat)
                .unwrap()
                .expect("a file with holes");
            let copied = copy.run(&Cancellation::new(), &mut |_, _| file.set_len(cut).unwrap());
            assert!(copied.is_err());
            assert!(
                output.metadata().unwrap().len() < 100 * MIB,
                "it does not look whole"
            );
            fs::remove_file(&source).unwrap();
        }
    }

    /// The file's size is spread over what takes time, so progress neither
    /// jumps over a hole nor runs ahead of the copy.
    ///
    /// parity: OPS-021
    #[test]
    fn a_hole_does_not_make_progress_jump() {
        let Some(folder) = folder() else { return };
        let (source, target) = (folder.path().join("source"), folder.path().join("target"));
        let file = File::create(&source).unwrap();
        // 900 MiB of nothing, then 100 MiB of data.
        file.set_len(900 * MIB).unwrap();
        let mebibyte = vec![7; usize::try_from(MIB).unwrap()];
        for index in 0..100 {
            file.write_all_at(&mebibyte, (900 + index) * MIB).unwrap();
        }
        // XFS counts the room it sets aside for writes to come, until the
        // file is closed, and still some of it then.
        drop(file);
        let reports = copy(&source, &target, Duration::ZERO).expect("a file with holes");
        assert!(reports.is_sorted(), "{reports:?}");
        assert_eq!(reports.last(), Some(&(1000 * MIB)));
        assert!(reports[0] < 300 * MIB, "{reports:?}");
        assert!(
            reports.windows(2).all(|pair| pair[1] - pair[0] < 300 * MIB),
            "{reports:?}"
        );
    }

    /// A file that only seemed to have holes is left to the plain copy,
    /// which reads on from where the file is: its start.
    #[test]
    fn a_file_that_has_no_holes_after_all_is_read_from_its_start() {
        let Some(folder) = folder() else { return };
        let source = folder.path().join("source");
        fs::write(&source, vec![1; 200_000]).unwrap();
        let input = File::open(&source).unwrap();
        let output = File::create(folder.path().join("target")).unwrap();
        let mut stat = fstat(&input).unwrap();
        stat.st_blocks = 0;
        let copy = HoleCopy::of(input.as_fd(), output.as_fd(), &stat).unwrap();
        assert!(copy.is_none());
        assert_eq!(rustix::fs::tell(&input).unwrap(), 0);
    }

    /// A file written a moment ago, or with a time still to come, is not
    /// one whose holes are believed.
    #[test]
    fn only_a_file_left_alone_is_believed() {
        let folder = tempfile::tempdir().unwrap();
        let file = File::create(folder.path().join("file")).unwrap();
        let mut stat = fstat(&file).unwrap();
        assert!(!left_alone_for(&stat, QUIET));
        assert!(left_alone_for(&stat, Duration::ZERO));
        (stat.st_mtime, stat.st_ctime) = (stat.st_mtime - 61, stat.st_ctime - 61);
        assert!(left_alone_for(&stat, QUIET));
        // Its date was set back, which its time of change tells.
        stat.st_ctime += 30;
        assert!(!left_alone_for(&stat, QUIET));
        stat.st_ctime += 3600;
        assert!(!left_alone_for(&stat, Duration::ZERO));
    }

    #[test]
    fn one_byte_makes_a_block_not_empty() {
        for length in [0, 1, 15, 16, 17, 4096, 4099] {
            let mut block = vec![0_u8; length];
            assert!(is_empty(&block));
            for index in 0..length {
                block[index] = 1;
                assert!(!is_empty(&block), "{index} of {length}");
                block[index] = 0;
            }
        }
    }
}
