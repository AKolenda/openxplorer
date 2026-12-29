// SPDX-License-Identifier: AGPL-3.0-only
//! Location parsing, validation and presentation.
//!
//! Ports `v2.0.0:desktop/core.py` (`split_location`, `is_device_location`,
//! `_normalise_device_location`, `validate_name`, `normalise_location`,
//! `require_share`, `new_copy_name`, `safe_label`, `is_smb_server`,
//! `require_item_uri`) and the display helpers from `v2.0.0:desktop/ui/app.js`
//! (`displayUri`, `baseName`, `parentUri`, `locationParts`, `deviceParts`,
//! `deviceRoot`, `breadcrumbSegments`, `networkLocation`, `sameLocation`,
//! `writableLocation`, `readonlyLocation`, `titleFor`).
//!
//! Folder locations are always absolute URIs: `file://`, `smb://`, another
//! network protocol (`sftp://`, ...), an online-account drive
//! (`google-drive://`, `onedrive://`) or a connected device (`mtp://`,
//! `gphoto2://`, `afc://`). Their canonical form is byte-for-byte what the
//! Python app produces, because both apps share
//! `~/.config/winspace/settings.json` and compare URIs as strings.
//!
//! Besides folders, the window can show the places in [`VirtualPlace`]:
//!
//! | Place | URI | Title |
//! |---|---|---|
//! | Home page | [`HOME_URI`] (`ox:home`) | Home |
//! | Gallery | [`GALLERY_URI`] (`ox:gallery`) | Gallery |
//! | This PC | [`PC_URI`] (`ox:pc`) | This PC |
//! | Settings page | [`SETTINGS_URI`] (`ox:settings`) | Settings |
//! | Network | [`NETWORK_URI`] (`network:///`) | Network |
//! | Trash | [`TRASH_URI`] (`trash:///`) | Recycle Bin |
//! | Recently used files | [`RECENT_URI`] (`recent:///`) | Recent |
//! | Recently visited folders | [`RECENT_LOCATIONS_URI`] (`ox:recent-locations`) | Recent locations |
//!
//! The web UI's spellings `home:`, `pc:`, `network:` and `settings:` are
//! accepted as input by [`normalise_navigation`] and [`VirtualPlace::from_uri`].
//! Use [`normalise_location`] for anything stored in settings (it rejects
//! virtual places, like the Python function) and [`normalise_navigation`]
//! for tab history, the address bar and command-line arguments.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `text` | Python's and JavaScript's escaping, stripping and path rules |
//! | `parts` | Splitting a location like `urlsplit` |
//! | `device_uri` | GIO's device URIs with bracketed bus identifiers |
//! | `normalise` | One canonical URI for a typed or stored address |
//! | `virtual_place` | The app's pages and GIO's virtual folders |
//! | `archive_location` | Folders and files inside a ZIP (`ox-zip:`) |
//! | `names` | File names, "Keep both" names and sidebar labels |
//! | `display` | Titles, address bar text, breadcrumbs and Up |
//! | `classify` | Writable, snapshot and network folders, SMB share roots |
//! | `cloud_names` | The names of Google Drive folders, whose addresses hold IDs |
//! | `typed` | Quotes and environment variables in typed addresses |

mod archive_location;
mod classify;
mod cloud_names;
mod device_uri;
mod display;
mod drive_letters;
mod names;
mod normalise;
mod parts;
mod text;
mod typed;
mod virtual_place;

pub(crate) use text::{
    decode_uri_component, has_control_character, python_strip, quote_component, quote_path,
    unquote_without_controls,
};

pub use archive_location::{is_archive_location, ArchiveLocation, ARCHIVE_SCHEME};
pub use classify::{is_network_filesystem, is_smb_share_root, smb_share_of};
pub use cloud_names::{names_items_by_id, remember_cloud_name, unnamed_cloud_folders};
pub use display::{crumb_divider, device_root, parent_location, same_location, DeviceLabel, LocationContext};
pub use drive_letters::{mapped_drive_location, without_drive_letter};
pub use names::{
    ends_like_windows_drops, fitted_name, has_windows_forbidden_character, is_reserved_device_name,
    kept_both_name, name_with_copy_marker, new_copy_name, safe_label, validate_name, ItemKind,
    MAX_LABEL_CHARS, WINDOWS_FORBIDDEN_CHARACTERS,
};
pub use normalise::{
    field_text, file_uri, is_smb_server, normalise, normalise_item, normalise_kept, normalise_location,
    normalise_shown, require_item_uri, require_share, typed_local_path, without_user,
};
pub use parts::{
    canonical_remote_scheme, split_location, LocationKind, LocationParts, CLOUD_SCHEMES, REMOTE_SCHEMES,
};
pub use text::{breaks_a_line, unquote_lossy, without_line_breaks};
pub use typed::{environment_variable, typed_address};
pub use virtual_place::{
    is_virtual_location, normalise_navigation, settings_page_keys, settings_page_uri, VirtualPlace,
    GALLERY_URI, HOME_URI, NETWORK_URI, PC_URI, RECENT_LOCATIONS_URI, RECENT_URI, SETTINGS_URI, TRASH_URI,
};

/// A user-facing validation error. Its `Display` text is the message,
/// shown as-is; errors that wrap it keep that text.
///
/// Where the Rust port refuses what a `raise` in `v2.0.0:desktop/core.py` refuses,
/// the message is the Python app's, word for word; `location_python.rs`
/// checks every one of them. Where Python's standard library refused an
/// address in its own words, the message is in the app's wording instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct LocationError {
    /// The text shown to the user.
    message: String,
}

impl LocationError {
    /// An error with the given user-facing message. Only this crate
    /// creates location errors, so every message is one of its own.
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// A `?` or `#` in a URL. `urlsplit` would cut the path there, so the
    /// user must escape them or type a plain path, which may hold both.
    pub(crate) fn query_or_fragment() -> Self {
        Self::new(crate::i18n::gettext(
            "In a URL, encode “?” as %3F and “#” as %23, or enter a normal file/UNC path.",
        ))
    }
}

/// One breadcrumb button in the address bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    /// The decoded text on the button.
    pub label: String,
    /// The location the button opens.
    pub uri: String,
}

impl Crumb {
    /// A crumb labelled `label` that opens `uri`.
    pub fn new(label: impl Into<String>, uri: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            uri: uri.into(),
        }
    }
}

/// The URI scheme, lower-cased (`file`, `smb`, `mtp`, ...), or `None` for
/// a plain path. Follows Python's `urlsplit` rule: the text before the
/// first `:` must be a letter followed by letters, digits, `+`, `-` or `.`.
pub fn scheme(uri: &str) -> Option<String> {
    parts::split_scheme(uri).map(|(scheme, _)| scheme)
}

/// What kind of place `uri` names, by its scheme; [`LocationKind::Other`]
/// for plain paths and schemes the app does not browse as folders.
pub fn location_kind(uri: &str) -> LocationKind {
    scheme(uri).map_or(LocationKind::Other, |scheme| LocationKind::from_scheme(&scheme))
}

/// True for `smb:` locations: a server, a share or a folder inside one.
/// The web UI's `uri.startsWith('smb:')`, which the Python app's canonical,
/// lower-case schemes make the same test.
pub fn is_smb_location(uri: &str) -> bool {
    location_kind(uri) == LocationKind::Smb
}

/// True for the network protocols besides SMB: SFTP, FTP, FTPS, WebDAV
/// and NFS (NET-029).
pub fn is_remote_location(uri: &str) -> bool {
    location_kind(uri) == LocationKind::Remote
}

/// True for Google Drive and `OneDrive` locations (DEV-013).
pub fn is_cloud_location(uri: &str) -> bool {
    location_kind(uri) == LocationKind::Cloud
}

/// True for any server location: SMB, another network protocol or an
/// online-account drive. Such locations are listed under Network, get the
/// network icon, are mounted before they are read and have no Recycle
/// Bin.
pub fn is_server_location(uri: &str) -> bool {
    matches!(
        location_kind(uri),
        LocationKind::Smb | LocationKind::Remote | LocationKind::Cloud
    )
}

/// True for phones, cameras and iOS devices (`mtp:`, `gphoto2:`, `afc:`).
/// Unparseable input is not a device location.
pub fn is_device_location(uri: &str) -> bool {
    split_location(uri).is_ok_and(|parts| parts.is_device())
}
