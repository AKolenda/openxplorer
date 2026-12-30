// SPDX-License-Identifier: AGPL-3.0-only
//! What the compressed TAR browsed last holds, so that opening folder
//! after folder of it does not unpack it again each time (ARC-003).
//!
//! What was read is used again only for the very same bytes: the archive
//! is read from its first byte to its last each time, and its BLAKE3
//! digest compared with that of the bytes the members came from. No date,
//! size or name is trusted. That takes a small part of what unpacking
//! takes; for every other kind of archive it would gain little, so those
//! are read as if nothing were kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::source::{available_memory, ArchiveOpener, ArchiveStream};
use super::zip::ZipMember;
use super::ArchiveError;
use crate::transfer::Cancellation;

/// The most memory a kept index takes, and the share of the memory the
/// system has left. An archive of 100,000 members takes about 14 MiB.
const MAX_KEPT_BYTES: usize = 16 * 1024 * 1024;
const MEMORY_SHARE: u64 = 32;

/// A smaller archive is unpacked again as fast as anyone clicks.
const MIN_ARCHIVE_BYTES: u64 = 1024 * 1024;

/// The most bytes read in order from the first to see what an archive is,
/// before its reader starts again.
const MAX_SIGNATURE_BYTES: u64 = 512;

/// The most bytes read after the end of a TAR to complete its digest:
/// usually none, or a few of padding.
const MAX_BYTES_AFTER_END: u64 = 1024 * 1024;

/// Bytes read at a time to compare an archive.
const COMPARED_AT_ONCE: usize = 256 * 1024;

/// The members of one archive, and the bytes they were read from.
pub(super) struct Index {
    uri: String,
    length: u64,
    digest: blake3::Hash,
    pub(super) members: Vec<ZipMember>,
    /// The targets of its symbolic links, by member.
    pub(super) link_targets: HashMap<usize, String>,
}

/// Room for what one compressed TAR holds, for an
/// [`ArchiveBrowser`](super::ArchiveBrowser) to list its folders from.
/// Clones share it, and it is freed with the last.
#[derive(Clone, Default)]
pub struct KeptIndex(Arc<Mutex<Option<Arc<Index>>>>);

impl std::fmt::Debug for KeptIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let is_empty = self.kept().is_none();
        formatter
            .debug_struct("KeptIndex")
            .field("is_empty", &is_empty)
            .finish()
    }
}

impl KeptIndex {
    fn kept(&self) -> MutexGuard<'_, Option<Arc<Index>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of the archive at `uri`, when it still is, byte for byte,
    /// what the index was read from. Anything else, an error too, is left
    /// to reading the archive.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Cancelled`].
    pub(super) fn find(
        &self,
        opener: &Arc<dyn ArchiveOpener>,
        uri: &str,
        cancel: &Cancellation,
    ) -> Result<Option<Arc<Index>>, ArchiveError> {
        let Some(index) = self.kept().clone().filter(|index| index.uri == uri) else {
            return Ok(None);
        };
        let is_same = opener
            .open(uri, cancel)
            .and_then(|mut stream| index.is_read_from(stream.as_mut(), cancel));
        cancel.check()?;
        if is_same.unwrap_or(false) {
            return Ok(Some(index));
        }
        *self.kept() = None;
        Ok(None)
    }

    /// Keeps `members` and `link_targets` in place of what was kept before,
    /// if `source`, which they were read from, is worth it and was read as
    /// one piece.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Cancelled`].
    pub(super) fn keep(
        &self,
        uri: &str,
        source: &DigestedStream,
        members: &[ZipMember],
        link_targets: &HashMap<usize, String>,
        cancel: &Cancellation,
    ) -> Result<(), ArchiveError> {
        let room = usize::try_from(available_memory() / MEMORY_SHARE).unwrap_or(0);
        if bytes_of(members, link_targets) > MAX_KEPT_BYTES.min(room) {
            return Ok(());
        }
        let whole = source.0.borrow_mut().read_rest(cancel);
        cancel.check()?;
        if let Some((length, digest)) = whole.ok().flatten() {
            *self.kept() = Some(Arc::new(Index {
                uri: uri.to_owned(),
                length,
                digest,
                members: members.to_vec(),
                link_targets: link_targets.clone(),
            }));
        }
        Ok(())
    }
}

impl Index {
    /// Whether `archive` holds exactly the bytes this was read from.
    fn is_read_from(
        &self,
        archive: &mut dyn ArchiveStream,
        cancel: &Cancellation,
    ) -> Result<bool, ArchiveError> {
        if archive.seek(SeekFrom::End(0))? != self.length {
            return Ok(false);
        }
        archive.seek(SeekFrom::Start(0))?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0_u8; COMPARED_AT_ONCE];
        loop {
            cancel.check()?;
            match archive.read(&mut buffer)? {
                0 => return Ok(hasher.finalize() == self.digest),
                count => hasher.update(&buffer[..count]),
            };
        }
    }
}

/// About the bytes an index of `members` and `link_targets` takes.
fn bytes_of(members: &[ZipMember], link_targets: &HashMap<usize, String>) -> usize {
    let names = members
        .iter()
        .map(|member| member.name.len() + member.original_name.len());
    let links = link_targets.values().map(String::len);
    names.chain(links).sum::<usize>()
        + size_of_val(members)
        + link_targets.capacity() * size_of::<(usize, String)>()
}

/// An archive whose bytes are digested as its reader takes them, so that
/// the digest is that of the bytes the members came from even if the file
/// changes meanwhile. Clones share the stream.
#[derive(Clone)]
pub(super) struct DigestedStream(Rc<RefCell<Digested>>);

struct Digested {
    stream: Box<dyn ArchiveStream>,
    position: u64,
    hasher: blake3::Hasher,
    /// Where the bytes digested, from the first on, end.
    end: u64,
    /// Every length the stream gave was this one: the members' sizes are
    /// worked out from it.
    length: Option<u64>,
    /// Every byte was read once and in order, or this is no longer worth
    /// digesting.
    is_whole: bool,
}

impl DigestedStream {
    pub(super) fn new(stream: Box<dyn ArchiveStream>) -> Self {
        Self(Rc::new(RefCell::new(Digested {
            stream,
            position: 0,
            hasher: blake3::Hasher::new(),
            end: 0,
            length: None,
            is_whole: true,
        })))
    }
}

impl Digested {
    /// Reads what is left, and gives the length and the digest of the
    /// whole stream; `None` when they are not worth having or not certain.
    fn read_rest(&mut self, cancel: &Cancellation) -> Result<Option<(u64, blake3::Hash)>, ArchiveError> {
        let length = self.length.filter(|&length| {
            length >= MIN_ARCHIVE_BYTES && length.saturating_sub(self.end) <= MAX_BYTES_AFTER_END
        });
        let Some(length) = length else { return Ok(None) };
        let mut buffer = vec![0_u8; COMPARED_AT_ONCE];
        while self.is_whole && self.end <= length && self.read(&mut buffer)? > 0 {
            cancel.check()?;
        }
        let is_certain = self.is_whole && self.end == length;
        Ok(is_certain.then(|| (length, self.hasher.finalize())))
    }
}

impl Read for Digested {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.stream.read(buffer)?;
        self.is_whole &= self.position == self.end;
        self.position += count as u64;
        if self.is_whole {
            self.hasher.update(&buffer[..count]);
            self.end = self.position;
        }
        Ok(count)
    }
}

impl Seek for Digested {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.stream.seek(to)?;
        if to == SeekFrom::End(0) {
            self.is_whole &= self.length.is_none_or(|length| length == self.position);
            self.length = Some(self.position);
        } else if self.position == 0 && self.end <= MAX_SIGNATURE_BYTES {
            // The reader saw what the archive is, and starts.
            self.hasher.reset();
            self.end = 0;
            self.is_whole = true;
        }
        Ok(self.position)
    }
}

impl Read for DigestedStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(buffer)
    }
}

impl Seek for DigestedStream {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.borrow_mut().seek(to)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};
    use std::path::Path;

    use super::super::tar::tests::tar_of;
    use super::super::{ArchiveBrowser, ArchiveListing, GioArchiveOpener};
    use super::*;
    use crate::location::file_uri;

    /// Numbers from Knuth's MMIX generator; its high bits are the random
    /// ones.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 33).expect("31 bits") % limit
        }
    }

    /// `bytes`, stored as they are in a gzip stream, so that archives with
    /// names of one length are all of one length.
    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(bytes).expect("compressed");
        encoder.finish().expect("compressed")
    }

    /// A .tar.gz worth keeping: folders with and without an entry of their
    /// own, a link that is shown, an unsafe name, and `name`.
    fn log_with(name: &str) -> Vec<u8> {
        let fog = vec![b'f'; usize::try_from(MIN_ARCHIVE_BYTES).expect("small")];
        gz(&tar_of(&[
            ("Log/", b'5', b""),
            ("Log/fog.txt", b'0', &fog),
            (&format!("Log/{name}"), b'0', b"noon"),
            ("Tides/low.txt", b'0', b"six"),
            ("Log/today", b'2', b""),
            ("../escape.txt", b'0', b"no"),
        ]))
    }

    fn browser(opener: impl ArchiveOpener + 'static) -> ArchiveBrowser {
        ArchiveBrowser::new(Arc::new(opener), "/unused".into())
    }

    fn list(browser: &ArchiveBrowser, path: &Path, folder: &str) -> Result<ArchiveListing, ArchiveError> {
        browser.list(&file_uri(path), folder, &Cancellation::new())
    }

    /// Whether a click in the archive at `path` now needs no unpacking.
    fn is_kept(kept: &KeptIndex, path: &Path) -> bool {
        let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
        kept.find(&opener, &file_uri(path), &Cancellation::new())
            .expect("not cancelled")
            .is_some()
    }

    /// The folders of a large compressed TAR are listed from one
    /// unpacking, and show what unpacking it for each shows.
    ///
    /// parity: ARC-003, ARC-004
    #[test]
    fn the_folders_of_a_compressed_tar_are_listed_from_one_unpacking() {
        let base = tempfile::tempdir().expect("a folder");
        let path = base.path().join("Log.tar.gz");
        std::fs::write(&path, log_with("high.txt")).expect("written");
        let kept = KeptIndex::default();
        let keeping = browser(GioArchiveOpener).with_kept_index(kept.clone());
        for folder in ["", "Log/", "Tides/", "Log/", "", "Missing/"] {
            let listing = list(&keeping, &path, folder);
            assert!(listing.is_ok(), "{listing:?}");
            assert_eq!(listing, list(&browser(GioArchiveOpener), &path, folder));
            assert!(is_kept(&kept, &path));
        }
    }

    /// However an archive is changed, every folder shows what a browser
    /// that keeps nothing shows, the error too: written over with another
    /// of the same length and date, one byte changed, cut, grown, put
    /// back, replaced, removed.
    ///
    /// parity: ARC-003
    #[test]
    fn a_changed_archive_is_never_listed_from_before() {
        let base = tempfile::tempdir().expect("a folder");
        let path = base.path().join("Log.tar.gz");
        let states = ["high.txt", "Low.txt.", "ebb1.txt"].map(log_with);
        assert!(states.iter().all(|state| state.len() == states[0].len()));
        let kept = KeptIndex::default();
        let keeping = browser(GioArchiveOpener).with_kept_index(kept.clone());
        let date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_772_600_768);
        let mut random = Random(9);
        let (mut from_kept, mut errors) = (0, 0);
        for step in 0..60 {
            let mut bytes = states[random.below(states.len())].clone();
            let place = random.below(bytes.len());
            match random.below(8) {
                0 => bytes[place] ^= 1,
                1 => bytes.truncate(place),
                2 => bytes.extend_from_slice(&states[1][..place]),
                _ => {}
            }
            match random.below(6) {
                0 => {
                    let next = base.path().join("next");
                    std::fs::write(&next, &bytes).expect("written");
                    std::fs::rename(&next, &path).expect("replaced");
                }
                1 => drop(std::fs::remove_file(&path)),
                2 => {}
                _ => std::fs::write(&path, &bytes).expect("written"),
            }
            if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                file.set_modified(date).expect("dated");
            }
            from_kept += usize::from(is_kept(&kept, &path));
            let folder = ["", "Log/", "Tides/"][random.below(3)];
            let listing = list(&keeping, &path, folder);
            errors += usize::from(listing.is_err());
            assert_eq!(
                listing,
                list(&browser(GioArchiveOpener), &path, folder),
                "step {step}"
            );
        }
        assert!(from_kept > 5 && errors > 10, "{from_kept} {errors}");
    }

    /// An archive in memory that another program writes over while it is
    /// read: from byte `switch` on, reading gives `after`.
    struct Changing {
        before: Vec<u8>,
        after: Vec<u8>,
        switch: usize,
        position: usize,
    }

    impl Read for Changing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let (from, end) = if self.position < self.switch {
                (&self.before, self.switch)
            } else {
                (&self.after, self.after.len())
            };
            let count = (&from[self.position.min(end)..end]).read(buffer)?;
            self.position += count;
            Ok(count)
        }
    }

    impl Seek for Changing {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let mut place = Cursor::new(&self.after);
            place.set_position(self.position as u64);
            let position = place.seek(to)?;
            self.position = usize::try_from(position).expect("small");
            Ok(position)
        }
    }

    /// What was read of an archive that changed meanwhile is never taken
    /// for what the archive holds afterwards, or held before.
    ///
    /// parity: ARC-003
    #[test]
    fn an_archive_changed_while_it_is_read_is_read_again() {
        let base = tempfile::tempdir().expect("a folder");
        let path = base.path().join("Log.tar.gz");
        let (before, after) = (log_with("high.txt"), log_with("Low.txt."));
        let name = before
            .iter()
            .zip(&after)
            .position(|(one, other)| one != other)
            .expect("they differ");
        for switch in [name + 1, name + 600, before.len() - 8] {
            // The checksum at the end is that of `after` too: the reader
            // stops before it.
            let (first, then) = (before.clone(), after.clone());
            let opener = move |_: &str, _: &Cancellation| {
                let stream = Changing {
                    before: first.clone(),
                    after: then.clone(),
                    switch,
                    position: 0,
                };
                Ok(Box::new(stream) as Box<dyn ArchiveStream>)
            };
            let kept = KeptIndex::default();
            for now in [&after, &before] {
                std::fs::write(&path, now).expect("written");
                // A listing or an error, as main gives while it changes.
                let _ = list(
                    &browser(opener.clone()).with_kept_index(kept.clone()),
                    &path,
                    "Log/",
                );
                assert!(!is_kept(&kept, &path), "{switch}");
            }
        }
    }

    /// Only what was read once, in order and to its end counts as read, and
    /// only under one length.
    #[test]
    fn bytes_passed_over_or_read_twice_are_not_vouched_for() {
        let bytes = vec![7_u8; 2 * 1024 * 1024];
        let digest_after = |steps: &[(SeekFrom, usize)]| {
            let mut stream = DigestedStream::new(Box::new(Cursor::new(bytes.clone())));
            for &(to, count) in steps {
                stream.seek(to).expect("sought");
                stream.read_exact(&mut vec![0; count]).expect("read");
            }
            let mut digested = stream.0.borrow_mut();
            digested.read_rest(&Cancellation::new()).expect("read")
        };
        let whole = Some((bytes.len() as u64, blake3::hash(&bytes)));
        let (start, end) = (SeekFrom::Start(0), SeekFrom::End(0));
        let most = 1536 * 1024;
        assert_eq!(
            digest_after(&[(start, 300), (start, 0), (end, 0), (start, most)]),
            whole
        );
        assert_eq!(digest_after(&[(start, most), (end, 0), (start, 300)]), None);
        assert_eq!(
            digest_after(&[(start, most), (end, 0), (SeekFrom::Start(most as u64 + 1), 5)]),
            None
        );
        // A reader that starts again has seen some bytes twice.
        assert_eq!(
            digest_after(&[(start, 600), (start, 0), (end, 0), (start, most)]),
            None
        );
        assert_eq!(digest_after(&[(start, most)]), None, "its length was never asked");
        assert_eq!(digest_after(&[(end, 0), (start, 600)]), None, "too much is left");
    }

    /// Nor is a file that grew while it was read, whether its reader asked
    /// for the length before that or on both sides of it.
    #[test]
    fn a_file_that_grows_while_it_is_read_is_not_vouched_for() {
        let base = tempfile::tempdir().expect("a folder");
        let path = base.path().join("Log.tar.gz");
        for asks_again in [false, true] {
            std::fs::write(&path, vec![7_u8; 1024 * 1024]).expect("written");
            let mut stream = DigestedStream::new(Box::new(std::fs::File::open(&path).expect("opened")));
            let mut file = std::fs::File::options().append(true).open(&path).expect("opened");
            stream.read_exact(&mut vec![0; 1024 * 1024]).expect("read");
            for asks in [true, asks_again] {
                if asks {
                    stream.seek(SeekFrom::End(0)).expect("sought");
                    stream.seek(SeekFrom::Start(1024 * 1024)).expect("sought");
                }
                file.write_all(b"more").expect("written");
            }
            // Nothing more arrives after the last length asked for.
            file.set_len(1024 * 1024 + 4).expect("cut");
            let digested = stream.0.borrow_mut().read_rest(&Cancellation::new());
            assert_eq!(digested.expect("read"), None, "{asks_again}");
        }
    }

    /// Only a large compressed TAR is kept, one at a time, within the
    /// memory allowed, and nothing after a cancelled listing.
    ///
    /// parity: ARC-003, ARC-005
    #[test]
    fn only_one_large_compressed_tar_is_kept() {
        let base = tempfile::tempdir().expect("a folder");
        let write = |name: &str, bytes: &[u8]| {
            let path = base.path().join(name);
            std::fs::write(&path, bytes).expect("written");
            path
        };
        let large = vec![b'f'; usize::try_from(MIN_ARCHIVE_BYTES).expect("small")];
        let kept = KeptIndex::default();
        let keeping = browser(GioArchiveOpener).with_kept_index(kept.clone());

        let first = write("Log.tar.gz", &log_with("high.txt"));
        let cancelled = Cancellation::new();
        cancelled.cancel();
        assert_eq!(
            keeping.list(&file_uri(&first), "", &cancelled),
            Err(ArchiveError::Cancelled)
        );
        assert!(kept.kept().is_none());

        for (name, bytes) in [
            ("small.tar.gz", gz(&tar_of(&[("a.txt", b'0', b"a")]))),
            ("plain.tar", tar_of(&[("a.txt", b'0', &large)])),
            // Read from its first byte to its last, as a compressed one is.
            (
                "empty.tar",
                tar_of(&vec![("Log/a.txt", b'0', b"".as_slice()); 2_100]),
            ),
            (
                "parts.zip",
                crate::ops::stored_zip(&[("a.txt", large.as_slice())]),
            ),
        ] {
            let path = write(name, &bytes);
            assert_eq!(list(&keeping, &path, "").expect("listed").entries.len(), 1);
            assert!(kept.kept().is_none(), "{name}");
        }

        let second = write("Next.tar.gz", &log_with("ebb1.txt"));
        for path in [&first, &second] {
            list(&keeping, path, "").expect("listed");
            assert!(is_kept(&kept, path));
        }
        assert!(!is_kept(&kept, &first), "the second took its place");

        // Names of 600 bytes: 16 MiB hold about 20,000 of them.
        let mut member = kept.kept().as_ref().expect("the second").members[0].clone();
        member.name = "n".repeat(600);
        for (count, fits) in [(2_000, true), (30_000, false)] {
            let kept = KeptIndex::default();
            let mut stream = DigestedStream::new(Box::new(Cursor::new(large.clone())));
            stream.seek(SeekFrom::End(0)).expect("sought");
            stream.seek(SeekFrom::Start(0)).expect("sought");
            let members = vec![member.clone(); count];
            kept.keep("a", &stream, &members, &HashMap::new(), &Cancellation::new())
                .expect("not cancelled");
            assert_eq!(kept.kept().is_some(), fits, "{count}");
        }
    }
}
