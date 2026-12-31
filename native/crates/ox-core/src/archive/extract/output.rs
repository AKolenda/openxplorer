// SPDX-License-Identifier: AGPL-3.0-only
//! Where extracted files are written. Ports the `writer` of `ZipExtractor`
//! in `v2.0.0:desktop/zip_extraction.py` and its production value,
//! `exclusive_output` in `v2.0.0:desktop/gio_backend.py`.

use std::fs::{File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use gio::prelude::*;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::transfer::{Cancellation, Node, TransferError};

/// The mode `creat(2)` asks for a new file, before the umask.
const NEW_FILE_MODE: u32 = 0o666;

/// Creates the files of an extraction. Production uses
/// [`GioExtractionOutput`]; tests use local files and failing doubles.
pub trait ExtractionOutput: Send + Sync {
    /// Creates `file` as a new regular file that only the user can access
    /// while it is written, and opens it for writing.
    ///
    /// ARC-012 and ARC-018: it never replaces an existing item, and never
    /// applies the archive's permissions, owner or executable bits.
    ///
    /// # Errors
    ///
    /// The backend's error; [`TransferError::Exists`] when the name is
    /// taken.
    fn create(&self, file: &dyn Node, cancel: &Cancellation) -> Result<Box<dyn OutputFile>, TransferError>;

    /// Creates `link` as a new symbolic link to `target`, a relative path
    /// the extraction checked (ARC-016). It never replaces an existing
    /// item.
    ///
    /// # Errors
    ///
    /// The backend's error, for example where links cannot be stored;
    /// [`TransferError::Exists`] when the name is taken.
    fn create_link(&self, link: &dyn Node, target: &str, cancel: &Cancellation) -> Result<(), TransferError> {
        // `symlink(2)` through GIO, which fails on an existing name.
        gio::File::for_uri(&link.uri()).make_symbolic_link(target, Some(cancel.cancellable()))?;
        Ok(())
    }

    /// Creates an empty file called `name` in the local folder `folder`,
    /// which is open, to learn which names it keeps apart. It never replaces
    /// an existing item, and stays in that very folder, whatever another
    /// program puts under the folder's name meanwhile.
    ///
    /// # Errors
    ///
    /// The system's error, for a name that is taken [`Errno::EXIST`].
    fn create_probe(&self, folder: &File, name: &str) -> Result<(), Errno> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        rustix::fs::openat(folder, name, flags, Mode::RUSR | Mode::WUSR).map(drop)
    }
}

/// A file an extraction is writing.
pub trait OutputFile {
    /// Writes `block` and returns how many bytes the destination accepted.
    /// Accepting fewer than all stops the extraction (ARC-013).
    ///
    /// # Errors
    ///
    /// The backend's error, or [`TransferError::Cancelled`].
    fn write_block(&mut self, block: &[u8], cancel: &Cancellation) -> Result<usize, TransferError>;

    /// Flushes and closes the file after its last block, then gives it
    /// what a finished file has (ARC-018): on this computer the mode any
    /// app's new file gets, 0666 less the umask, and everywhere the
    /// `modified` time the archive records, in seconds since the Unix
    /// epoch, when it records one. A file dropped without closing is
    /// abandoned; the extraction then removes it with its staging folder.
    ///
    /// # Errors
    ///
    /// The backend's error, for example when a share cannot store the
    /// last buffered bytes, or a local file's mode or time cannot be set.
    fn close(self: Box<Self>, modified: Option<u64>) -> Result<(), TransferError>;
}

/// Writes extracted files: on local disks with system calls, on shares
/// and devices through GIO.
#[derive(Debug, Clone, Copy, Default)]
pub struct GioExtractionOutput;

impl ExtractionOutput for GioExtractionOutput {
    fn create(&self, file: &dyn Node, cancel: &Cancellation) -> Result<Box<dyn OutputFile>, TransferError> {
        if let Some(created) = LocalFile::create(file)? {
            return Ok(Box::new(created));
        }
        // `create` fails on an existing name, links included, and `PRIVATE`
        // makes a local file 0600 whatever mode the archive records, until
        // it is complete.
        let target = gio::File::for_uri(&file.uri());
        let stream = target.create(gio::FileCreateFlags::PRIVATE, Some(cancel.cancellable()))?;
        Ok(Box::new(GioOutputFile { stream, target }))
    }
}

/// A file being written through GIO. Dropping the stream closes it.
struct GioOutputFile {
    stream: gio::FileOutputStream,
    /// The file being written.
    target: gio::File,
}

/// A local file being written.
struct LocalFile(File);

impl LocalFile {
    /// Creates `file` when it is a real local file, which gets Unix modes
    /// (XFER-004): exclusively, so an existing name, links included, is
    /// refused, and owner-only whatever mode the archive records, until it
    /// is complete.
    fn create(file: &dyn Node) -> Result<Option<Self>, TransferError> {
        let Some(path) = file.path().filter(|_| file.uri().starts_with("file:")) else {
            return Ok(None);
        };
        let created = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        Ok(Some(Self(created)))
    }
}

impl OutputFile for LocalFile {
    fn write_block(&mut self, block: &[u8], cancel: &Cancellation) -> Result<usize, TransferError> {
        cancel.check()?;
        self.0.write_all(block)?;
        Ok(block.len())
    }

    fn close(self: Box<Self>, modified: Option<u64>) -> Result<(), TransferError> {
        let mode = NEW_FILE_MODE & !new_file_mask();
        self.0.set_permissions(Permissions::from_mode(mode))?;
        if let Some(seconds) = modified {
            let time = SystemTime::UNIX_EPOCH
                .checked_add(Duration::from_secs(seconds))
                .ok_or(Errno::INVAL)?;
            self.0.set_modified(time)?;
        }
        // A drive on the network may report a failed write only now.
        crate::gio_node::confirm_written(&self.0)?;
        Ok(())
    }
}

/// The process's file-creation mask, which the app never changes, read
/// once rather than for each file.
fn new_file_mask() -> u32 {
    static MASK: OnceLock<u32> = OnceLock::new();
    *MASK.get_or_init(crate::permissions::process_umask)
}

impl OutputFile for GioOutputFile {
    fn write_block(&mut self, block: &[u8], cancel: &Cancellation) -> Result<usize, TransferError> {
        cancel.check()?;
        let (written, failure) = self.stream.write_all(block, Some(cancel.cancellable()))?;
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(written),
        }
    }

    fn close(self: Box<Self>, modified: Option<u64>) -> Result<(), TransferError> {
        // Closed without the cancellable, as in the Python app, so the
        // handle is flushed and released however the extraction ends.
        self.stream.close(gio::Cancellable::NONE)?;
        // The file is still in the extraction's owner-only staging folder,
        // where no other account can swap its name for a link, and links
        // are not followed in any case.
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        if let Some(seconds) = modified {
            // Phones and many shares cannot set times; the file is kept
            // with the time they give it.
            let _ = self.target.set_attribute_uint64(
                gio::FILE_ATTRIBUTE_TIME_MODIFIED,
                seconds,
                flags,
                gio::Cancellable::NONE,
            );
        }
        Ok(())
    }
}
