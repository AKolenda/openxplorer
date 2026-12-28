// SPDX-License-Identifier: AGPL-3.0-only
//! Pictures inside an archive opened like a folder (ARC-026), shown as
//! those of any folder: their thumbnails, and their previews in the
//! Details pane, the Preview pane and the quick preview.
//!
//! The one picture is unpacked into memory under the archive reader's
//! rules ([`ArchiveBrowser::read_member`](ox_core::archive::ArchiveBrowser::read_member))
//! and decoded out of the app by [`picture_guard`], as any picture is.
//! Nothing is written to the disk, the shared thumbnail cache included. An
//! encrypted picture keeps its icon: a preview never asks for a password.

use gtk::gio;
use ox_core::archive::ArchiveError;
use ox_core::location::ArchiveLocation;
use ox_core::transfer::Cancellation;

use crate::picture_guard::{self, Decoded, Limits, Refusal};

/// The largest picture unpacked to be shown, as the Details pane's limit
/// for a picture of a folder.
const MAX_PICTURE_BYTES: u64 = 64 * 1024 * 1024;

/// The picture at `location` in an archive, decoded to fit `width` ×
/// `height`; with `local_only` (network previews off), only from an archive
/// on no network file system. Blocks.
pub(crate) fn decode_archive_picture(
    location: &ArchiveLocation,
    local_only: bool,
    (width, height): (i32, i32),
    cancellable: &gio::Cancellable,
) -> Result<Decoded, Refusal> {
    let on_this_computer = || {
        ox_core::network::local_path(&location.archive_uri)
            .is_some_and(|path| !crate::thumbnails::is_on_network_filesystem(&path))
    };
    if local_only && !on_this_computer() {
        return Err(Refusal::Unreadable);
    }
    let bytes = super::archive_browser()
        .read_member(
            &location.archive_uri,
            &location.member,
            MAX_PICTURE_BYTES,
            &Cancellation::of(cancellable),
        )
        .map_err(|error| match error {
            ArchiveError::Cancelled => Refusal::Cancelled,
            _ => Refusal::Unreadable,
        })?;
    picture_guard::decode_bytes_to_fit(bytes, width, height, Limits::DISPLAY, Some(cancellable))
}
