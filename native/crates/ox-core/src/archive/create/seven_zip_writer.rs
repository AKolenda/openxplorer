// SPDX-License-Identifier: AGPL-3.0-only
//! The `.7z` format, as Windows 11's Compress to › 7z File writes it: each
//! file an LZMA2 stream of its own, then the 7z headers, written by the
//! `sevenz-rust2` crate.
//!
//! A 7z archive starts with a header that says where its last header is,
//! so the writer goes back to the start once every entry is written: the
//! output must be seekable. A local file is, and so is a file on a share
//! that `GVfs` writes; an output that is not is refused before anything is
//! compressed.
//!
//! With a password, the files are encrypted with AES-256, as 7-Zip
//! encrypts them: the key comes from the password and a random salt by
//! 2^19 rounds of SHA-256 (7-Zip's own number; the crate's default of 2^8
//! is far weaker). Making that key takes a noticeable fraction of a
//! second, and every block makes it again, on writing and on reading, so
//! the files then go into one solid block, as 7-Zip's own default packs
//! them ([`SevenZipWriter::add_solid`]). The headers stay readable, so the
//! archive is listed without the password, as a password-protected ZIP
//! is.

use std::cell::RefCell;
use std::io::{self, Read, Seek, SeekFrom, Write};

use gio::prelude::*;
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, NtTime, Password, SourceReader};

use super::super::{ArchiveError, ArchivePassword};
use crate::transfer::Cancellation;

/// The level a 7z gets unless one is asked for: 7-Zip's "Normal".
const DEFAULT_LEVEL: u32 = 5;

/// Windows' attribute of a folder.
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// The attribute 7-Zip and p7zip set when the high 16 bits hold the item's
/// Unix mode.
const FILE_ATTRIBUTE_UNIX_EXTENSION: u32 = 0x8000;
/// Hundreds of nanoseconds in a second, the unit of a 7z time.
const NT_TICKS_PER_SECOND: u64 = 10_000_000;
/// 2 to this power SHA-256 rounds make the key, as 7-Zip makes it.
const KEY_ROUNDS_POWER: u8 = 19;

/// A new 7z archive being written into a GIO output stream.
pub(in crate::archive) struct SevenZipWriter {
    archive: ArchiveWriter<SeekableOutput>,
    compression: Lzma2Options,
    /// The password and the salt of its key, when the files are
    /// encrypted.
    encryption: Option<(Password, [u8; 16])>,
}

impl SevenZipWriter {
    /// A writer into `output`, compressing at `level` (1 to 9) and, with
    /// `password`, encrypting each file with AES-256.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::SevenZipNotSeekable`] when `output` cannot seek back to the
    /// start, the kernel's random source failing, or the output's error.
    pub(in crate::archive) fn new(
        output: &gio::FileOutputStream,
        level: Option<u32>,
        password: Option<&ArchivePassword>,
    ) -> Result<Self, ArchiveError> {
        if !output.can_seek() {
            return Err(ArchiveError::SevenZipNotSeekable);
        }
        let mut archive = ArchiveWriter::new(SeekableOutput(output.clone())).map_err(seven_zip_error)?;
        let compression = Lzma2Options::from_level(level.unwrap_or(DEFAULT_LEVEL));
        archive.set_content_methods(vec![compression.clone().into()]);
        // The names, sizes and times stay readable, with or without a
        // password, as in a password-protected ZIP.
        archive.set_encrypt_header(false);
        let encryption = match password {
            Some(password) => {
                let mut salt = [0u8; 16];
                crate::random::fill_random(&mut salt)?;
                Some((Password::new(&password.text()), salt))
            }
            None => None,
        };
        Ok(Self {
            archive,
            compression,
            encryption,
        })
    }

    /// Encrypts the next file's stream under a new initialization vector,
    /// when the archive has a password.
    fn encrypt_next_file(&mut self) -> Result<(), ArchiveError> {
        let Some((password, salt)) = &self.encryption else {
            return Ok(());
        };
        let mut iv = [0u8; 16];
        crate::random::fill_random(&mut iv)?;
        let aes = AesEncoderOptions {
            password: password.clone(),
            iv,
            salt: *salt,
            num_cycles_power: KEY_ROUNDS_POWER,
        };
        // 7z lists coders from the last applied: the data is compressed,
        // then encrypted.
        self.archive
            .set_content_methods(vec![aes.into(), self.compression.clone().into()]);
        Ok(())
    }

    /// Adds the folder `name` (`Photos/`), modified at `modified` seconds
    /// since the Unix epoch, with the `rwx` bits `mode`.
    pub(in crate::archive) fn add_folder(
        &mut self,
        name: &str,
        (modified, mode): (u64, u32),
    ) -> Result<(), ArchiveError> {
        let mut entry = ArchiveEntry::new_directory(name.trim_end_matches('/'));
        // sevenz-rust2 0.20.2 writes the anti-item flag inverted: an entry
        // without data that is *not* an anti-item is marked as one, and
        // 7-Zip and Windows then skip it, losing empty folders. Setting
        // the flag on every such entry keeps the record out of the header,
        // so the folder is a plain folder to every reader.
        entry.is_anti_item = true;
        describe(
            &mut entry,
            modified,
            FILE_ATTRIBUTE_DIRECTORY | unix_mode(0o040_000 | mode),
        );
        self.archive
            .push_archive_entry::<&[u8]>(entry, None)
            .map_err(seven_zip_error)?;
        Ok(())
    }

    /// Adds the file `name` with `content`, reporting how much of it is
    /// read to `progress`; stops when `cancel` is.
    pub(in crate::archive) fn add_file(
        &mut self,
        name: &str,
        (modified, mode): (u64, u32),
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        cancel.check()?;
        self.encrypt_next_file()?;
        let mut entry = ArchiveEntry::new_file(name);
        describe(&mut entry, modified, unix_mode(0o100_000 | mode));
        let reader = WatchedReader {
            content,
            cancel,
            progress,
            read: 0,
        };
        let pushed = self.archive.push_archive_entry(entry, Some(reader));
        // A cancellation surfaces as the reader's error; report it as one.
        cancel.check()?;
        pushed.map_err(seven_zip_error)?;
        Ok(())
    }

    /// Adds `files` as one solid block, as an encrypted archive packs
    /// them: each file's content is opened only when the block reaches
    /// it. `progress` hears the index in `files` of the file being read
    /// and how much of it is read; the first failure to open or read a
    /// file, or a cancellation, stops the block and is returned.
    pub(in crate::archive) fn add_solid(
        &mut self,
        files: Vec<SolidFile<'_>>,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(usize, u64),
    ) -> Result<(), ArchiveError> {
        if files.is_empty() {
            return Ok(());
        }
        cancel.check()?;
        self.encrypt_next_file()?;
        let shared = SolidShared {
            cancel,
            progress: RefCell::new(progress),
            failure: RefCell::new(None),
        };
        let mut entries = Vec::with_capacity(files.len());
        let mut readers = Vec::with_capacity(files.len());
        for (index, file) in files.into_iter().enumerate() {
            let mut entry = ArchiveEntry::new_file(file.name);
            describe(&mut entry, file.modified, unix_mode(0o100_000 | file.mode));
            entries.push(entry);
            readers.push(SourceReader::new(LazyReader {
                open: Some(file.open),
                content: None,
                index,
                read: 0,
                shared: &shared,
            }));
        }
        let pushed = self.archive.push_archive_entries(entries, readers).map(drop);
        if let Some(failure) = shared.failure.into_inner() {
            return Err(failure);
        }
        cancel.check()?;
        pushed.map_err(seven_zip_error)
    }

    /// Writes the headers and goes back to write the start header.
    pub(in crate::archive) fn finish(self) -> Result<(), ArchiveError> {
        let mut output = self.archive.finish()?;
        output.flush()?;
        Ok(())
    }
}

/// Gives `entry` its time and attributes.
fn describe(entry: &mut ArchiveEntry, modified: u64, attributes: u32) {
    let ticks = modified.saturating_mul(NT_TICKS_PER_SECOND);
    entry.last_modified_date = NtTime::new(u64::from(NtTime::UNIX_EPOCH).saturating_add(ticks));
    entry.has_last_modified_date = true;
    entry.windows_attributes = attributes;
    entry.has_windows_attributes = true;
}

/// The attribute bits that carry the Unix `mode` (type and permissions).
fn unix_mode(mode: u32) -> u32 {
    FILE_ATTRIBUTE_UNIX_EXTENSION | ((mode & 0xffff) << 16)
}

/// A crate error as the archive error it stands for.
fn seven_zip_error(error: sevenz_rust2::Error) -> ArchiveError {
    match error {
        sevenz_rust2::Error::Io(error, _) => error.into(),
        other => io::Error::other(other.to_string()).into(),
    }
}

/// One file of a solid block ([`SevenZipWriter::add_solid`]).
pub(in crate::archive) struct SolidFile<'a> {
    /// Its name: `Photos/a.jpg`.
    pub(in crate::archive) name: &'a str,
    /// Seconds since the Unix epoch.
    pub(in crate::archive) modified: u64,
    /// Its `rwx` bits.
    pub(in crate::archive) mode: u32,
    /// Opens its content, when the block reaches it.
    pub(in crate::archive) open: OpenFile<'a>,
}

/// What the files of one solid block share while it is written.
struct SolidShared<'a, 'p> {
    cancel: &'a Cancellation,
    progress: RefCell<&'p mut dyn FnMut(usize, u64)>,
    /// The failure that stopped the block, reported in place of the
    /// crate's wrapping of it.
    failure: RefCell<Option<ArchiveError>>,
}

/// Opens a file of a solid block for reading.
pub(in crate::archive) type OpenFile<'a> = Box<dyn FnOnce() -> Result<Box<dyn Read>, ArchiveError> + 'a>;

/// A file of a solid block, opened on its first read.
struct LazyReader<'a, 's, 'p> {
    open: Option<OpenFile<'a>>,
    content: Option<Box<dyn Read>>,
    index: usize,
    read: u64,
    shared: &'s SolidShared<'s, 'p>,
}

impl LazyReader<'_, '_, '_> {
    /// Keeps `failure` to report and turns it into the error the crate
    /// passes on.
    fn fail(&self, failure: ArchiveError) -> io::Error {
        let error = io::Error::other(failure.to_string());
        self.shared.failure.borrow_mut().get_or_insert(failure);
        error
    }
}

impl Read for LazyReader<'_, '_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Err(cancelled) = self.shared.cancel.check() {
            return Err(self.fail(cancelled.into()));
        }
        if let Some(open) = self.open.take() {
            match open() {
                Ok(content) => self.content = Some(content),
                Err(failure) => return Err(self.fail(failure)),
            }
            (self.shared.progress.borrow_mut())(self.index, 0);
        }
        let Some(content) = &mut self.content else {
            return Ok(0);
        };
        let count = match content.read(buffer) {
            Ok(count) => count,
            Err(error) => return Err(self.fail(error.into())),
        };
        self.read += count as u64;
        (self.shared.progress.borrow_mut())(self.index, self.read);
        if count == 0 {
            // Closed as soon as it is read, so a block of many files never
            // holds them all open.
            self.content = None;
        }
        Ok(count)
    }
}

/// A file's content as the 7z writer reads it: each read checks for a
/// cancellation and reports how much is read.
struct WatchedReader<'a> {
    content: &'a mut dyn Read,
    cancel: &'a Cancellation,
    progress: &'a mut dyn FnMut(u64),
    read: u64,
}

impl Read for WatchedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.cancel.check().map_err(io::Error::other)?;
        let count = self.content.read(buffer)?;
        self.read += count as u64;
        (self.progress)(self.read);
        Ok(count)
    }
}

/// A GIO output stream that can seek, as [`ArchiveWriter`] needs.
struct SeekableOutput(gio::FileOutputStream);

impl Write for SeekableOutput {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self
            .0
            .write(buffer, gio::Cancellable::NONE)
            .map_err(io::Error::other)?;
        usize::try_from(written).map_err(io::Error::other)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush(gio::Cancellable::NONE).map_err(io::Error::other)
    }
}

impl Seek for SeekableOutput {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let (offset, from) = match position {
            SeekFrom::Start(offset) => (
                i64::try_from(offset).map_err(io::Error::other)?,
                glib::SeekType::Set,
            ),
            SeekFrom::Current(offset) => (offset, glib::SeekType::Cur),
            SeekFrom::End(offset) => (offset, glib::SeekType::End),
        };
        self.0
            .seek(offset, from, gio::Cancellable::NONE)
            .map_err(io::Error::other)?;
        u64::try_from(self.0.tell()).map_err(io::Error::other)
    }
}
