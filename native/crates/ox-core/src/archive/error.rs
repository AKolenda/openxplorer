// SPDX-License-Identifier: AGPL-3.0-only
//! Why an archive could not be listed, previewed, checked or extracted.
//!
//! Every message is the Python app's, word for word: the `ValueError`,
//! `FileExistsError`, `OSError` and `RuntimeError` texts of
//! `v2.0.0:desktop/archives.py`, `v2.0.0:desktop/zip_extraction.py` and the archive
//! branches of `dispatch` in `v2.0.0:desktop/winspace.py`.

use crate::location::LocationError;
use crate::transfer::{Cancellation, StagedName, TransferError};

use super::zip::ZipFormatError;

/// An archive failure. `Display` is the user-facing message.
///
/// Most refusals end with "Nothing was extracted." or "Use an archive
/// manager.": the archive is never changed and a refused extraction leaves
/// nothing behind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveError {
    /// The user cancelled.
    #[error("{}", crate::i18n::gettext("Operation cancelled."))]
    Cancelled,
    /// The archive is damaged or uses a ZIP feature the reader does not
    /// support, said in Windows' words.
    #[error("{}", .0.user_message())]
    Format(#[from] ZipFormatError),
    /// Reading the archive or writing the destination failed, or the write
    /// guard refused a protected location. [`TransferError::NotMounted`]
    /// asks the caller to mount the location and try again, as the Python
    /// app's `mount_retry` does.
    #[error(transparent)]
    Backend(TransferError),
    /// A location or folder name that is not valid.
    #[error(transparent)]
    Location(#[from] LocationError),

    /// A TAR archive whose headers or compressed data are damaged, or a
    /// compressed file that holds no TAR.
    #[error(
        "{}",
        crate::i18n::gettext("This archive is damaged or is not a TAR archive. Use an archive manager.")
    )]
    DamagedArchive,

    /// A 7z archive whose headers or data are damaged or cut short, or a
    /// file named `.7z` that holds no 7z archive.
    #[error(
        "{}",
        crate::i18n::gettext("This 7z archive is damaged or incomplete. Use an archive manager.")
    )]
    DamagedSevenZip,

    /// ARC-016: a 7z archive encrypts its headers, so not even its names
    /// can be read without the password, which the built-in reader does
    /// not ask for there; a 7z whose files alone are encrypted is read
    /// with the password.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This 7z archive is encrypted, which isn't supported. To open it, use a different archive app."
        )
    )]
    SevenZipEncryption,

    /// ARC-016: a 7z archive uses a compression method other than LZMA,
    /// LZMA2, the filters 7-Zip pairs with them or `BZip2`.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This 7z archive uses a compression method that isn't supported. To open it, use a different archive app."
        )
    )]
    SevenZipMethod,

    /// A 7z archive was replaced or changed between reading its headers
    /// and decoding its data.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This 7z archive changed while it was read. Nothing was extracted. Open it again."
        )
    )]
    SevenZipChanged,

    /// The compressed stream requests more decoder memory than the
    /// built-in reader allows, before any dictionary is allocated.
    #[error(
        "{}",
        crate::i18n::gettext("This archive requires too much decoder memory. Use an archive manager.")
    )]
    DecoderMemoryLimit,

    /// A RAR archive the program reading it could not read: damaged, cut
    /// short, encrypted, split into volumes or of a kind it lacks.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This RAR archive is damaged, encrypted or uses a feature that isn't supported. To open it, use a different archive app."
        )
    )]
    DamagedRar,

    /// ARC-016: a RAR member is encrypted, which the reader cannot
    /// decrypt.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This RAR archive is encrypted, which isn't supported. To open it, use a different archive app."
        )
    )]
    RarEncryption,

    /// Neither program that reads RAR is installed.
    #[error(
        "{}",
        crate::i18n::gettext("Install libarchive-tools (bsdtar) or unar to open RAR archives.")
    )]
    RarToolMissing,

    /// Only `unar` is installed, which reads only RAR archives with a
    /// local path.
    #[error(
        "{}",
        crate::i18n::gettext(
            "To open RAR archives on a network location, install libarchive-tools (bsdtar), or copy the archive to this computer."
        )
    )]
    RarNotLocal,

    /// An ISO 9660 image whose descriptors or folders are damaged or cut
    /// short, or a file named `.iso` that holds no ISO 9660 image.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This disc image is damaged or has no ISO 9660 file system. To open it, mount it instead."
        )
    )]
    DamagedIso,

    // Reading: v2.0.0:desktop/archives.py and v2.0.0:desktop/native_opening.py.
    /// ARC-005: the central directory is over 32 MiB.
    #[error(
        "{}",
        crate::i18n::gettext("ZIP directory is too large for the built-in viewer. Use an archive manager.")
    )]
    DirectoryTooLarge,
    /// ARC-005: the archive has more than 100,000 members.
    #[error(
        "{}",
        crate::i18n::gettext("The archive has more than 100,000 members. Use an archive manager.")
    )]
    TooManyMembers,
    /// ARC-005: a TAR's member names add up to more than 32 MiB, the size
    /// of the largest ZIP directory the viewer reads.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The archive's file names are too long for the built-in viewer. Use an archive manager."
        )
    )]
    TarNamesTooLarge,
    /// ARC-007: the share cannot seek, which reading a ZIP needs.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This share does not support seekable ZIP reading. Mount it locally or use an archive manager."
        )
    )]
    NotSeekable,
    /// ARC-023: the destination cannot seek, which writing a 7z needs.
    #[error(
        "{}",
        crate::i18n::gettext(
            "A 7z archive cannot be written here. Create it in a local folder, then copy it here."
        )
    )]
    SevenZipNotSeekable,

    // Browsing and previewing: v2.0.0:desktop/archives.py.
    /// The folder to list is not a safe member path.
    #[error("{}", crate::i18n::gettext("Invalid archive folder."))]
    InvalidFolder,
    /// The member to open is a folder or not a safe member path.
    #[error("{}", crate::i18n::gettext("Choose a regular archive member."))]
    NotARegularMember,
    /// ARC-006: only documents, images and media are opened from a ZIP.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This file type cannot be previewed safely. Use an archive manager to extract it intentionally."
        )
    )]
    UnsafePreviewType,
    /// The member to open is missing, or several members have its name.
    #[error(
        "{}",
        crate::i18n::gettext("This archive member is missing or duplicated. Use an archive manager.")
    )]
    MissingOrDuplicatedMember,
    /// The member to open is a link or special file, has an altered name,
    /// is over 256 MiB or compressed more than 1,000 times.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This archive member is a link, too large, or exceeds the decompression safety limit."
        )
    )]
    MemberNotPreviewable,
    /// The member yielded more than 256 MiB while being opened.
    #[error("{}", crate::i18n::gettext("Decompression safety limit reached."))]
    PreviewLimitReached,

    // Checking members before extraction: v2.0.0:desktop/zip_extraction.py.
    /// ARC-014: a member name is empty, over 4,096 characters, or hides a
    /// NUL or a different Unicode name.
    #[error(
        "{}",
        crate::i18n::gettext("The archive contains an invalid or overlong member name.")
    )]
    InvalidMemberName,
    /// ARC-014: a member path is absolute or has backslashes or control
    /// characters.
    #[error(
        "{}",
        crate::i18n::gettext("The archive contains an unsafe member path. Nothing was extracted.")
    )]
    UnsafeMemberPath,
    /// ARC-017: a member is more than 128 folders deep.
    #[error(
        "{}",
        crate::i18n::gettext("The archive's nesting exceeds the 128-level safety limit.")
    )]
    NestingTooDeep,
    /// ARC-014: a path segment is empty, `.`, `..`, has a colon, ends in a
    /// space or dot, or is over 255 bytes.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The archive contains a path unsafe for local/SMB extraction. Nothing was extracted."
        )
    )]
    PathUnsafeForShares,
    /// ARC-014: a path segment is a Windows device name such as `CON`.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The archive contains a reserved device filename. Use an archive manager to inspect it."
        )
    )]
    ReservedDeviceName,
    /// ARC-016: a member is a symbolic link, FIFO, device or socket.
    #[error("{}", crate::i18n::gettext("The archive contains a symbolic link or special file. Nothing was extracted. Use an archive manager."))]
    LinkOrSpecialFile,
    /// ARC-016: a TAR's symbolic link, named here, is absolute or leads
    /// out of the folder the archive is extracted into.
    #[error(
        "{}",
        crate::i18n::format_message(
            "“{name}” is a link to a place outside the extracted folder. Nothing was extracted.",
            &[("name", .0)]
        )
    )]
    UnsafeLink(String),
    /// ARC-012, ARC-016: a TAR's symbolic link, named here, in an archive
    /// extracted into a folder that already exists, whose items could
    /// change where the link leads; links are only extracted into a new
    /// folder.
    #[error(
        "{}",
        crate::i18n::format_message(
            "“{name}” is a link, and links are only extracted into a new folder. Nothing was extracted.",
            &[("name", .0)]
        )
    )]
    LinkIntoExistingFolder(String),
    /// A member to open or extract is encrypted and no password was
    /// given: the window asks for it and tries again.
    #[error(
        "{}",
        crate::i18n::gettext("This archive is password protected. Enter its password to open it.")
    )]
    PasswordRequired,
    /// The password given does not decrypt an encrypted member.
    #[error("{}", crate::i18n::gettext("The password is incorrect. Try again."))]
    WrongPassword,
    /// ARC-016: a member is encrypted with the PKWARE strong encryption
    /// or an AES variant the built-in reader does not know; `WinZip` AES
    /// itself is decrypted with the password.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This ZIP uses an encryption method that isn't supported. To open it, use a different archive app."
        )
    )]
    UnsupportedEncryption,
    /// ARC-016: a member uses a method other than stored, deflate, bzip2
    /// or LZMA.
    #[error(
        "{}",
        crate::i18n::gettext("This ZIP compression method needs an external archive manager.")
    )]
    UnsupportedCompression,
    /// ARC-016: a folder entry carries data.
    #[error(
        "{}",
        crate::i18n::gettext("The archive contains inconsistent size metadata.")
    )]
    InconsistentSizes,
    /// ARC-017: a member is over the per-file size or compression ratio
    /// limit.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The archive exceeds the per-file decompression safety limit. Use an archive manager."
        )
    )]
    MemberTooLarge,
    /// ARC-017: the archive has more entries than the extractor accepts.
    #[error(
        "{}",
        crate::i18n::gettext("The archive has too many entries for the built-in extractor.")
    )]
    TooManyEntries,
    /// ARC-015: two members have the same name.
    #[error(
        "{}",
        crate::i18n::gettext("The archive contains duplicate filenames. Nothing was extracted.")
    )]
    DuplicateNames,
    /// ARC-015: a path is both a file and a folder, or two paths differ only
    /// in case or Unicode normalisation.
    #[error(
        "{}",
        crate::i18n::gettext("The archive has conflicting or case-ambiguous paths. Nothing was extracted.")
    )]
    AmbiguousPaths,
    /// ARC-017: the members and their implied folders are too many paths.
    #[error(
        "{}",
        crate::i18n::gettext("The archive has too many paths for the built-in extractor.")
    )]
    TooManyPaths,
    /// ARC-017: the members add up to more than the total size limit.
    #[error(
        "{}",
        crate::i18n::gettext("The archive exceeds the 20 GiB extraction limit. Use an archive manager.")
    )]
    ArchiveTooLarge,

    // Extracting: v2.0.0:desktop/zip_extraction.py and v2.0.0:desktop/winspace.py.
    /// The destination is an SMB server's list of shares.
    #[error(
        "{}",
        crate::i18n::gettext("Open a network share before choosing it as an extraction destination.")
    )]
    ServerListingDestination,
    /// ARC-012: the destination is a link or not a folder.
    #[error(
        "{}",
        crate::i18n::gettext("Choose a real destination folder, not a link or server listing.")
    )]
    NotARealFolder,
    /// ARC-012: the new folder's name is taken, by anything.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The destination already exists. Choose a new folder name; existing files are never overwritten."
        )
    )]
    DestinationExists,
    /// ARC-017: a member yielded more than it declared or the limits allow.
    #[error(
        "{}",
        crate::i18n::gettext("The archive exceeded its declared size or the extraction safety limit.")
    )]
    SizeLimitExceeded,
    /// ARC-013: the destination accepted only part of a block.
    #[error(
        "{}",
        crate::i18n::gettext("The destination did not accept all extracted bytes.")
    )]
    IncompleteWrite,
    /// ARC-017: a member yielded less than it declared.
    #[error(
        "{}",
        crate::i18n::gettext("This archive member has a truncated size. Extraction stopped.")
    )]
    TruncatedMember,
    // Compressing: new in the native app (ARC-023).
    /// Compress was given nothing it can put in a ZIP.
    #[error("{}", crate::i18n::gettext("Select files or folders to compress."))]
    NothingToCompress,
    /// A password was given for a TAR, a format without encryption.
    #[error(
        "{}",
        crate::i18n::gettext("TAR archives can't be password protected. Choose ZIP or 7z instead.")
    )]
    PasswordNotSupported,
    /// ARC-023: the selection holds more than 1,000,000 items, or a file
    /// grew past 4 GiB after the compression planned it smaller.
    #[error(
        "{}",
        crate::i18n::gettext(
            "OpenXplorer cannot compress more than 1,000,000 items or a file that grows while it is compressed. Use an archive manager."
        )
    )]
    TooLargeToCompress,
    /// ARC-023: two selected items have the same name, which one ZIP folder
    /// cannot hold.
    #[error(
        "{}",
        crate::i18n::gettext("Two selected items have the same name. Compress them from one folder.")
    )]
    DuplicateSelectedNames,
    /// ARC-023: an item already has the new ZIP's name; it is never
    /// replaced.
    #[error(
        "{}",
        crate::i18n::gettext("An item with this name already exists. Nothing was replaced.")
    )]
    ArchiveExists,
    /// ARC-023: a source became a link or special file, or held more or
    /// fewer bytes when written into a `.tar.xz` than when measured.
    #[error(
        "{}",
        crate::i18n::gettext("An item changed while it was compressed. Nothing was created.")
    )]
    SourceChanged,

    /// ARC-013: the extraction failed and its staging folder could not be
    /// removed either.
    #[error(
        "{}",
        crate::i18n::format_message(
            "{cause}\nIncomplete extraction remains at {staging_uri}. Inspect it before removing it. {cleanup}",
            &[
                ("cause", &cause.to_string()),
                ("staging_uri", staging_uri),
                ("cleanup", &cleanup.to_string()),
            ]
        )
    )]
    StagingLeftBehind {
        /// Why the extraction stopped.
        cause: Box<ArchiveError>,
        /// Where the staging folder is.
        staging_uri: String,
        /// Why it could not be removed.
        cleanup: TransferError,
    },
    /// ARC-023: the compression failed and its staging file could not be
    /// removed either.
    #[error(
        "{}",
        crate::i18n::format_message(
            "{cause}\nThe incomplete archive remains at {staging_uri}. Inspect it before removing it. {cleanup}",
            &[
                ("cause", &cause.to_string()),
                ("staging_uri", staging_uri),
                ("cleanup", &cleanup.to_string()),
            ]
        )
    )]
    ArchiveLeftBehind {
        /// Why the compression stopped.
        cause: Box<ArchiveError>,
        /// Where the incomplete archive is: under its final name, or its
        /// staging name on a share or device.
        staging_uri: String,
        /// Why it could not be removed.
        cleanup: TransferError,
    },

    // Editing an archive in place: new in the native app (ARC-030).
    /// ARC-030: the archive is not a ZIP, TAR or 7z file on this PC, a
    /// format the editor writes, or is a link to one.
    #[error(
        "{}",
        crate::i18n::gettext(
            "OpenXplorer can change only ZIP, TAR and 7z archives stored on this PC. Extract this archive to change its contents."
        )
    )]
    EditNotSupported,
    /// ARC-030: the archive's file or its folder may not be written.
    #[error(
        "{}",
        crate::i18n::gettext("This archive is read-only, so OpenXplorer cannot change it.")
    )]
    ArchiveReadOnly,
    /// ARC-030: the archive holds encrypted items, which it cannot be
    /// rewritten without.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This archive is password-protected, so OpenXplorer cannot change it. Use an archive manager."
        )
    )]
    EditEncrypted,
    /// ARC-030: the archive holds hard links, special files or items with
    /// altered names, which a rewritten archive could not keep.
    #[error(
        "{}",
        crate::i18n::gettext(
            "This archive holds items that OpenXplorer cannot keep when it changes the archive. Use an archive manager."
        )
    )]
    EditWouldLoseItems,
    /// ARC-030: another program changed, moved or replaced the archive
    /// while it was being rewritten; the edit was not saved.
    #[error(
        "{}",
        crate::i18n::gettext(
            "Another program changed the archive while OpenXplorer was updating it. Your change was not saved."
        )
    )]
    ArchiveChangedDuringEdit,
    /// ARC-030: an item inside the archive already has the name.
    #[error(
        "{}",
        crate::i18n::format_message(
            "This archive already holds an item named {name}. Nothing was changed.",
            &[("name", name)]
        )
    )]
    MemberExists {
        /// The name that is taken.
        name: String,
    },
    /// ARC-030: an item the edit names is no longer in the archive.
    #[error(
        "{}",
        crate::i18n::gettext("An item is no longer in this archive. Refresh the folder and try again.")
    )]
    MemberMissing,
}

impl ArchiveError {
    /// True for a user cancellation.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, ArchiveError::Cancelled)
    }

    /// True when the archive or destination is on a share or device that
    /// must be mounted first; mount it and try again.
    pub fn is_not_mounted(&self) -> bool {
        matches!(self, ArchiveError::Backend(TransferError::NotMounted(_)))
    }

    /// This error, or [`ArchiveError::Cancelled`] once `cancel` was
    /// cancelled: GIO aborts the call in progress with an error of its own
    /// then, which is not what went wrong.
    pub(crate) fn unless_cancelled(self, cancel: &Cancellation) -> Self {
        if cancel.is_cancelled() {
            ArchiveError::Cancelled
        } else {
            self
        }
    }

    /// This error naming the new folder or archive rather than the
    /// private staging `name` it was built under.
    pub(crate) fn naming(self, name: &StagedName) -> Self {
        match self {
            ArchiveError::Backend(error) => ArchiveError::Backend(name.apply(error)),
            other => other,
        }
    }
}

/// A backend failure. The user's cancellation stays a cancellation.
impl From<TransferError> for ArchiveError {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Cancelled => ArchiveError::Cancelled,
            other => ArchiveError::Backend(other),
        }
    }
}

/// A read or write failure with the system's message, sorted like the
/// transfer engine's (missing, name taken, other).
impl From<std::io::Error> for ArchiveError {
    fn from(error: std::io::Error) -> Self {
        ArchiveError::Backend(error.into())
    }
}

/// A GIO failure, keeping "not mounted" so the caller can mount and retry.
impl From<glib::Error> for ArchiveError {
    fn from(error: glib::Error) -> Self {
        ArchiveError::Backend(error.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_left_behind_staging_folder_is_reported_with_its_location() {
        let error = ArchiveError::StagingLeftBehind {
            cause: Box::new(ArchiveError::IncompleteWrite),
            staging_uri: "file:///tmp/.openxplorer-extract-1.part".to_owned(),
            cleanup: TransferError::failed("Permission denied"),
        };

        assert_eq!(
            error.to_string(),
            "The destination did not accept all extracted bytes.\nIncomplete extraction remains at \
             file:///tmp/.openxplorer-extract-1.part. Inspect it before removing it. Permission denied"
        );
    }

    #[test]
    fn backend_errors_keep_cancellation_and_not_mounted() {
        assert!(ArchiveError::from(TransferError::Cancelled).is_cancelled());
        let unmounted = glib::Error::new(gio::IOErrorEnum::NotMounted, "Not mounted");
        assert!(ArchiveError::from(unmounted).is_not_mounted());
    }

    #[test]
    fn a_failure_after_cancelling_is_the_cancellation() {
        let cancel = Cancellation::new();
        assert_eq!(
            ArchiveError::NotSeekable.unless_cancelled(&cancel),
            ArchiveError::NotSeekable
        );

        cancel.cancel();

        assert!(ArchiveError::NotSeekable.unless_cancelled(&cancel).is_cancelled());
    }
}
