// SPDX-License-Identifier: AGPL-3.0-only
//! Builds an [`Entry`] from a queried `GFileInfo`.
//!
//! Ports `entry_from_info` in `v2.0.0:desktop/gio_backend.py`, extended with the
//! Trash, access and icon attributes in [`super::ATTRIBUTES`]. It never
//! queries, stats or mounts anything itself: only the attributes the
//! backend already reported are read.

use gio::prelude::*;

use super::attributes::{optional_boolean, path_attribute, signed_time_attribute, string_attribute};
use super::classify::{classify_entry, Classification, FolderType, ItemMetadata};
use super::type_label::{shortcut_label, type_label};
use super::{Entry, EntryKind, EntryMeta};
use crate::location::{
    has_control_character, is_virtual_location, normalise_item, remember_cloud_name, scheme,
};

#[cfg(test)]
thread_local! {
    /// How many rows [`entry_from_info`] built on this thread, for tests.
    pub(crate) static ROWS_BUILT_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Builds an entry for `file` from its queried `info`.
///
/// Reads only the attributes in [`super::ATTRIBUTES`] that the backend
/// reported. When the backend reports no name at all, the file's base name
/// is used, as `gfile.get_basename()` is in Python.
pub fn entry_from_info(file: &gio::File, info: &gio::FileInfo) -> Entry {
    #[cfg(test)]
    ROWS_BUILT_HERE.with(|built| built.set(built.get() + 1));
    let uri = file.uri();
    let base_name = || file.basename().map(|name| name.to_string_lossy().into_owned());
    let entry = build_entry(&uri, info, base_name);
    // Google Drive names items by ID in their addresses; titles and
    // breadcrumbs show the names its listings gave (DEV-013).
    remember_cloud_name(&entry.uri, &entry.name);
    entry
}

/// Reads the colour tags of `entry`, the item `file`, while colour tags
/// are on and it is on this computer; otherwise no attribute is read. Only
/// for the threads that list rows off the window's main thread: a
/// folder's reader and a search's walk. [`entry_from_info`] reads none,
/// as some of its callers run on the main thread.
pub(crate) fn read_colour_tags(entry: &mut Entry, file: &gio::File) {
    if crate::tags::enabled() && entry.uri.starts_with("file:") {
        entry.meta.colour_tags = file.path().and_then(|path| crate::tags::load_path(&path));
    }
}

/// The body of [`entry_from_info`], shared with the test fixtures' entries
/// for a URI given as text; `fallback_name` is only called when the backend
/// reported no name.
pub(super) fn build_entry(
    uri: &str,
    info: &gio::FileInfo,
    fallback_name: impl FnOnce() -> Option<String>,
) -> Entry {
    let kind = file_kind(info);
    let name = display_name(uri, info, fallback_name);
    let content_type = string_attribute(info, "standard::content-type")
        .map(|sniffed| typed_by_name_when_empty(sniffed, &name))
        .or_else(|| network_file_type(uri, info, kind, &name));
    let classification = classify_info(uri, info, kind, content_type.as_deref());
    let is_symlink = info.boolean("standard::is-symlink");
    let type_label = if is_shortcut(uri, &name, is_symlink, &classification) {
        shortcut_label()
    } else if is_symlink && content_type.as_deref() == Some("inode/symlink") {
        // A link read without following it (Properties) is typed by its
        // name's extension, as Windows types a symbolic link.
        let (guessed, _) = gio::content_type_guess(Some(name.as_str()), None::<&[u8]>);
        type_label(classification.folder_type, Some(guessed.as_str()), &name)
    } else {
        type_label(classification.folder_type, content_type.as_deref(), &name)
    };
    let is_dir = classification.is_dir();
    // A folder's own size is not the size of its contents, so none is shown.
    let size = if is_dir { None } else { reported_size(info) };
    let is_hidden = info.boolean("standard::is-hidden") || is_administrative_share(&classification, &name);
    Entry {
        uri: uri.to_owned(),
        name,
        kind,
        is_dir,
        is_virtual: classification.is_virtual,
        can_operate: classification.can_operate,
        target_uri: classification.target_uri,
        size,
        type_label,
        content_type,
        modified: signed_time_attribute(info, "time::modified"),
        is_hidden,
        is_symlink,
        trash_orig_path: path_attribute(info, "trash::orig-path"),
        trash_deletion_date: deletion_date(info),
        can_rename: optional_boolean(info, "access::can-rename"),
        can_trash: optional_boolean(info, "access::can-trash"),
        can_delete: optional_boolean(info, "access::can-delete"),
        can_write: optional_boolean(info, "access::can-write"),
        serialized_icon: serialized_icon(info),
        meta: Box::new(EntryMeta {
            recent_target: recent_target(uri, info),
            trash_file: trash_file(uri, info),
            web_target: web_target(uri, info, kind),
            ..EntryMeta::from_info(info)
        }),
    }
}

/// Whether the item is a share whose name ends in `$` in an SMB server's
/// listing, which Windows hides: "Shared resource names that end in a $
/// character do not appear when you browse the local computer from a
/// remote computer." Such shares are hidden items, so "Show hidden files"
/// shows them, and typing `\\server\share$` still opens one.
fn is_administrative_share(classification: &Classification, name: &str) -> bool {
    classification.folder_type == Some(FolderType::NetworkShare) && name.ends_with('$')
}

/// The type of a file of a server or a device whose backend reported no
/// `standard::content-type`, as `GVfs`'s SMB backend leaves it whenever the
/// name alone does not settle it (a PNG, whose extension two types share):
/// its `standard::fast-content-type` when reported, else its name's best
/// guess, which is what that backend's fast type is. A name that says
/// nothing (`application/octet-stream`) leaves it untyped, and so does a
/// file of this computer, whose backend reads its contents.
fn network_file_type(uri: &str, info: &gio::FileInfo, kind: EntryKind, name: &str) -> Option<String> {
    use crate::location::{location_kind, LocationKind};

    let on_network = matches!(
        location_kind(uri),
        LocationKind::Smb | LocationKind::Remote | LocationKind::Cloud | LocationKind::Device
    );
    if !on_network || kind != EntryKind::File {
        return None;
    }
    let guessed = string_attribute(info, "standard::fast-content-type")
        .unwrap_or_else(|| gio::content_type_guess(Some(name), None).0.to_string());
    (guessed != "application/octet-stream").then_some(guessed)
}

/// Whether the item named `name` at `uri` is a shortcut to a file or a
/// folder ([`super::is_shortcut`]), typed "Shortcut" as in Windows
/// Explorer.
fn is_shortcut(uri: &str, name: &str, is_symlink: bool, classification: &Classification) -> bool {
    let is_file_or_folder = matches!(classification.folder_type, None | Some(FolderType::FileFolder));
    is_file_or_folder && super::is_shortcut(uri, name, is_symlink, classification.is_virtual)
}

/// The file the Recently used files row at `uri` stands for, when `info`
/// names one: a local `file:` address kept as GIO gave it, so a name that
/// is not UTF-8 keeps its bytes, or another address that normalises to a
/// real location.
fn recent_target(uri: &str, info: &gio::FileInfo) -> Option<String> {
    if scheme(uri).as_deref() != Some("recent") {
        return None;
    }
    let target = string_attribute(info, "standard::target-uri")?;
    if scheme(&target).as_deref() == Some("file") {
        return is_local_file_uri(&target).then_some(target);
    }
    let target = normalise_item(&target).ok()?;
    (!is_virtual_location(&target)).then_some(target)
}

/// For an item in the Recycle Bin, the local file that holds it in the
/// trash folder, which `GVfs` names in `standard::target-uri`; only a
/// `file:` address with a local path is kept.
fn trash_file(uri: &str, info: &gio::FileInfo) -> Option<String> {
    if scheme(uri).as_deref() != Some("trash") {
        return None;
    }
    let target = string_attribute(info, "standard::target-uri")?;
    (scheme(&target).as_deref() == Some("file") && is_local_file_uri(&target)).then_some(target)
}

/// The web page a Google Drive document opens at: the `https:`
/// `standard::target-uri` of a shortcut on an online-account drive, as
/// `GVfs` lists Docs, Sheets and Slides files (DEV-013). Nothing else is
/// sent to the browser.
fn web_target(uri: &str, info: &gio::FileInfo, kind: EntryKind) -> Option<String> {
    if kind != EntryKind::Shortcut || !crate::location::is_cloud_location(uri) {
        return None;
    }
    let target = string_attribute(info, "standard::target-uri")?;
    let is_web_page = scheme(&target).as_deref() == Some("https") && !has_control_character(&target);
    is_web_page.then_some(target)
}

/// Whether `target` is a `file:` address with no host that GIO maps to a
/// local path; GIO reads only the text.
fn is_local_file_uri(target: &str) -> bool {
    let after_scheme = &target["file:".len()..];
    after_scheme.starts_with("///") && gio::File::for_uri(target).path().is_some()
}

/// GIO sniffs every empty file as `application/x-zerosize`, for which no
/// application is registered, so a new, empty "New Text Document.txt"
/// could not be opened. Windows types an empty file by its extension, as
/// Nautilus does, so opening, Open with and Properties' "Opens with" use
/// the type its name gives (the Type column already did).
pub(super) fn typed_by_name_when_empty(sniffed: String, name: &str) -> String {
    if sniffed != super::type_label::EMPTY_FILE_TYPE {
        return sniffed;
    }
    let (guessed, uncertain) = gio::content_type_guess(Some(name), None::<&[u8]>);
    if uncertain {
        sniffed
    } else {
        guessed.to_string()
    }
}

/// Classifies the item at `uri` from its kind, content type and the
/// backend's target and virtual flag.
fn classify_info(
    uri: &str,
    info: &gio::FileInfo,
    kind: EntryKind,
    content_type: Option<&str>,
) -> Classification {
    let backend_target = string_attribute(info, "standard::target-uri");
    classify_entry(&ItemMetadata {
        kind,
        uri,
        content_type,
        target_uri: backend_target.as_deref(),
        has_virtual_flag: info.boolean("standard::is-virtual"),
    })
}

/// `standard::type`, or [`EntryKind::Unknown`] when the backend did not
/// report it.
fn file_kind(info: &gio::FileInfo) -> EntryKind {
    if info.has_attribute("standard::type") {
        EntryKind::from(info.file_type())
    } else {
        EntryKind::Unknown
    }
}

/// `display-name`, then `name`, then `fallback_name`, then the URI itself,
/// as in the Python backend. Empty values are skipped.
fn display_name(uri: &str, info: &gio::FileInfo, fallback_name: impl FnOnce() -> Option<String>) -> String {
    if let Some(name) = string_attribute(info, "standard::display-name") {
        return name;
    }
    if info.has_attribute("standard::name") {
        let name = info.name();
        if !name.as_os_str().is_empty() {
            return name.to_string_lossy().into_owned();
        }
    }
    fallback_name()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| uri.to_owned())
}

/// `standard::size`; `None` when the backend reports none, which is unknown
/// rather than zero bytes.
fn reported_size(info: &gio::FileInfo) -> Option<u64> {
    if !info.has_attribute("standard::size") {
        return None;
    }
    Some(info.attribute_uint64("standard::size"))
}

/// `trash::deletion-date` as seconds since the Unix epoch. GIO stores it
/// as local time without a zone, the way the `.trashinfo` file does.
fn deletion_date(info: &gio::FileInfo) -> Option<i64> {
    if !info.has_attribute("trash::deletion-date") {
        return None;
    }
    Some(info.deletion_date()?.to_unix())
}

/// `standard::icon` in a thread-safe form; see [`Entry::icon`].
///
/// The variant is laid out in memory here, where the row is built (on the
/// listing's reader thread), so that comparing two rows' icons, as a reload
/// does for every row, is a comparison of bytes: otherwise the first
/// comparison laid it out on the main loop, about a microsecond a row.
fn serialized_icon(info: &gio::FileInfo) -> Option<glib::Variant> {
    if !info.has_attribute("standard::icon") {
        return None;
    }
    let icon = info.icon()?.serialize()?;
    let _ = icon.data();
    Some(icon)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::entry::test_support::{
        entry_for_uri, file_info, smb_share_info, with_target, FOLDER_MIME_TYPE,
    };
    use crate::format::date_text;

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_mountable_network_share_has_directory_icon_flag_and_unknown_size`
    ///
    /// parity: VIEW-002, NET-003
    #[test]
    fn mountable_network_share_has_directory_flag_and_unknown_size() {
        let info = with_target(smb_share_info(), "smb://nas/work");
        let share = entry_for_uri("smb://nas/work", &info);
        assert!(share.is_dir);
        assert_eq!(share.kind, EntryKind::Mountable);
        assert_eq!(share.type_label, "Network share");
        assert_eq!(share.size, None);
        assert_eq!(share.modified, None);
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_gvfs_mountable_browse_uri_and_target_remain_distinct`
    ///
    /// parity: NET-003
    #[test]
    fn gvfs_mountable_browse_uri_and_target_remain_distinct() {
        // GVfs smburi.c names a server-browser child `._share`; its
        // standard::target-uri points to the actual share mount.
        let info = with_target(smb_share_info(), "smb://nas/work");
        let share = entry_for_uri("smb://nas/._work", &info);
        assert_eq!(share.uri, "smb://nas/._work");
        assert_eq!(share.target_uri.as_deref(), Some("smb://nas/work"));
        assert_eq!(share.navigation_uri(), "smb://nas/work");
        assert!(share.is_dir);
        assert!(!share.can_operate);
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_real_directory_metadata`
    ///
    /// parity: VIEW-002
    #[test]
    fn real_directory_shows_no_size_but_keeps_its_date() {
        let info = file_info(gio::FileType::Directory, "Design", Some(FOLDER_MIME_TYPE));
        info.set_attribute_uint64("standard::size", 8192);
        info.set_attribute_uint64("time::modified", 12345);
        let folder = entry_for_uri("smb://nas/work/Design", &info);
        assert!(folder.is_dir);
        assert_eq!(folder.size, None);
        assert_eq!(folder.modified, Some(12345));
        assert_eq!(folder.type_label, "File folder");
    }

    /// A file dated 1 January 1970 or earlier shows its date, as Windows
    /// does (its file times count from 1601): GIO keeps the signed seconds,
    /// and 0 is a real time. Only a time the backend does not report is
    /// unknown. (The Python app sent 0 for a missing time in its own data,
    /// which the search cache still reads as unknown.)
    ///
    /// parity: VIEW-001, VIEW-002
    #[test]
    fn times_at_and_before_1970_are_dates() {
        let info = file_info(gio::FileType::Regular, "old.txt", Some("text/plain"));
        info.set_attribute_uint64("time::modified", 0);
        let epoch = entry_for_uri("file:///tmp/old.txt", &info);
        assert_eq!(epoch.modified, Some(0));
        assert_ne!(date_text(epoch.modified), "—");
        // 1 March 1960, 12:00 UTC, as GIO stores the signed seconds.
        let sixties: i64 = -310_651_200;
        info.set_attribute_uint64("time::modified", u64::from_ne_bytes(sixties.to_ne_bytes()));
        let older = entry_for_uri("file:///tmp/old.txt", &info);
        assert_eq!(older.modified, Some(sixties));
        assert!(
            date_text(older.modified).contains("1960"),
            "{}",
            date_text(older.modified)
        );
        info.remove_attribute("time::modified");
        let unknown = entry_for_uri("file:///tmp/old.txt", &info);
        assert_eq!(unknown.modified, None);
        assert_eq!(date_text(unknown.modified), "—");
    }

    /// `GVfs`'s SMB backend names a file's content type only when its
    /// name settles it, reporting `standard::fast-content-type` alone for
    /// a PNG (whose extension two types share): a file of a server or a
    /// device without a content type is typed by its name, as its fast type
    /// is, so its preview qualifies when network previews are on. A name
    /// that says nothing leaves it untyped, and a file of this computer, a
    /// folder, keep what the backend reported.
    ///
    /// parity: VIEW-058
    #[test]
    fn a_network_file_without_a_content_type_is_typed_by_its_name() {
        for uri in [
            "smb://fileserver.example/team/Photos/Garden.png",
            "sftp://demo@server.example/home/demo/Garden.png",
            "mtp://Example_Phone/DCIM/Garden.png",
        ] {
            let info = file_info(gio::FileType::Regular, "Garden.png", None);
            info.set_attribute_string("standard::fast-content-type", "image/png");
            let file = entry_for_uri(uri, &info);
            assert_eq!(file.content_type.as_deref(), Some("image/png"), "{uri}");
        }
        let guessed = file_info(gio::FileType::Regular, "Garden.png", None);
        let file = entry_for_uri("smb://fileserver.example/team/Photos/Garden.png", &guessed);
        assert_eq!(file.content_type.as_deref(), Some("image/png"), "by its name");

        let unknown = file_info(gio::FileType::Regular, "notes", None);
        let file = entry_for_uri("smb://fileserver.example/team/notes", &unknown);
        assert_eq!(file.content_type, None, "a name that says nothing");
        let local = file_info(gio::FileType::Regular, "Garden.png", None);
        let file = entry_for_uri("file:///home/demo/Pictures/Garden.png", &local);
        assert_eq!(file.content_type, None, "a file of this computer");
        let folder = file_info(gio::FileType::Directory, "Photos.png", None);
        let folder = entry_for_uri("smb://fileserver.example/team/Photos.png", &folder);
        assert_eq!(folder.content_type, None, "a folder");
    }

    /// The listing query itself asks for `standard::fast-content-type`, so
    /// a network file that the backend reports only a fast type for is
    /// typed by it: an item queried with the listing's attributes carries
    /// the fast type, and with no content type it types the file.
    ///
    /// parity: VIEW-058
    #[test]
    fn the_listing_query_asks_for_the_fast_content_type() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join("Garden.png");
        std::fs::write(&path, b"not really a picture").expect("the file is written");

        let info = gio::File::for_path(&path)
            .query_info(
                super::super::ATTRIBUTES,
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
            .expect("the file is queried");

        assert_eq!(
            info.attribute_string("standard::fast-content-type").as_deref(),
            Some("image/png"),
            "the listing's attributes include the fast type"
        );
        info.remove_attribute("standard::content-type");
        let file = entry_for_uri("smb://fileserver.example/team/Photos/Garden.png", &info);
        assert_eq!(file.content_type.as_deref(), Some("image/png"));
    }

    /// A symbolic link named with no known type's extension is the app's
    /// shortcut, and its Type is "Shortcut", as Windows Explorer's is,
    /// whether it points to a file or a folder; one named for a type is
    /// typed by it, as Windows types a symbolic link.
    ///
    /// parity: VIEW-002
    #[test]
    fn a_symbolic_link_with_no_known_extension_is_typed_shortcut() {
        let file_link = file_info(
            gio::FileType::Regular,
            "Report.txt - Shortcut",
            Some("text/plain"),
        );
        file_link.set_is_symlink(true);
        let folder_link = file_info(
            gio::FileType::Directory,
            "Reports - Shortcut",
            Some(FOLDER_MIME_TYPE),
        );
        folder_link.set_is_symlink(true);
        let plain = file_info(gio::FileType::Regular, "Report.txt", Some("text/plain"));
        let named_link = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        named_link.set_is_symlink(true);
        let unfollowed_link = file_info(gio::FileType::SymbolicLink, "notes.txt", Some("inode/symlink"));
        unfollowed_link.set_is_symlink(true);

        let file = entry_for_uri("file:///tmp/Report.txt%20-%20Shortcut", &file_link);
        let folder = entry_for_uri("file:///tmp/Reports%20-%20Shortcut", &folder_link);
        let original = entry_for_uri("file:///tmp/Report.txt", &plain);
        let named = entry_for_uri("file:///tmp/notes.txt", &named_link);
        let unfollowed = entry_for_uri("file:///tmp/notes.txt", &unfollowed_link);

        assert_eq!(file.type_label, "Shortcut");
        assert!(file.is_symlink);
        assert_eq!(folder.type_label, "Shortcut");
        assert!(folder.is_dir, "a link to a folder still opens as one");
        assert_eq!(original.type_label, "Text Document");
        assert_eq!(
            named.type_label, "Text Document",
            "a link named for a type is typed by it, as Windows types a symbolic link"
        );
        assert!(!named.is_shortcut());
        assert_eq!(
            unfollowed.type_label, "Text Document",
            "read without following it, as Properties reads it"
        );
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_real_zero_byte_file_remains_zero_bytes`
    ///
    /// parity: VIEW-002
    #[test]
    fn real_zero_byte_file_remains_zero_bytes() {
        let info = file_info(gio::FileType::Regular, "README", Some("text/plain"));
        info.set_size(0);
        let file = entry_for_uri("smb://nas/work/README", &info);
        assert!(!file.is_dir);
        assert_eq!(file.size, Some(0));
        assert_eq!(file.type_label, "Text Document");
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_missing_file_size_does_not_claim_zero`
    ///
    /// parity: VIEW-002
    #[test]
    fn missing_file_size_does_not_claim_zero() {
        let info = file_info(gio::FileType::Regular, "README", Some("text/plain"));
        assert_eq!(entry_for_uri("smb://nas/work/README", &info).size, None);
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_server_shortcut_resolves_to_target_server`
    ///
    /// parity: NET-003
    #[test]
    fn server_shortcut_resolves_to_target_server() {
        let shortcut = file_info(gio::FileType::Shortcut, "alpha", Some(FOLDER_MIME_TYPE));
        let info = with_target(shortcut, "smb://ALPHA/");
        let server = entry_for_uri("smb://group/alpha", &info);
        assert!(server.is_dir);
        assert_eq!(server.target_uri.as_deref(), Some("smb://alpha/"));
        assert!(!server.can_operate);
    }

    /// Ported from `v2.0.0:desktop/tests/test_gio_serialization.py::GioSerializationTests::test_serialization_requests_no_extra_filesystem_queries`
    ///
    /// parity: VIEW-002
    #[test]
    fn serialization_needs_only_the_uri_and_type() {
        // Only a URI and hand-filled metadata: no query, stat or mount.
        let share = entry_for_uri("smb://nas/work", &smb_share_info());
        assert!(share.is_dir);
        assert_eq!(share.name, "work");
        assert_eq!(share.can_rename, None);
        assert_eq!(share.serialized_icon, None);
    }

    /// A share whose name ends in `$` is a hidden item in a server's
    /// listing, as Windows hides it; a folder named so on a share is not.
    ///
    /// parity: NET-037
    #[test]
    fn a_share_ending_in_a_dollar_sign_is_hidden() {
        let backup = file_info(gio::FileType::Mountable, "Backup$", Some(FOLDER_MIME_TYPE));
        let hidden = entry_for_uri("smb://nas/Backup%24", &backup);
        assert_eq!(hidden.name, "Backup$");
        assert!(hidden.is_hidden);
        assert!(!entry_for_uri("smb://nas/work", &smb_share_info()).is_hidden);

        let folder = file_info(gio::FileType::Directory, "Cash$", Some(FOLDER_MIME_TYPE));
        assert!(!entry_for_uri("smb://nas/work/Cash%24", &folder).is_hidden);
    }

    /// parity: NET-003
    #[test]
    fn share_without_any_metadata_is_still_a_share() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Mountable);
        let share = entry_for_uri("smb://nas/work", &info);
        assert!(share.is_dir);
        assert_eq!(share.name, "work");
        assert_eq!(share.type_label, "Network share");
    }

    #[test]
    fn entry_from_info_uses_the_file_uri() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Directory);
        let file = gio::File::for_path("/tmp/ox-entry-test");
        let entry = entry_from_info(&file, &info);
        assert_eq!(entry.uri, "file:///tmp/ox-entry-test");
        assert!(entry.is_dir);
        assert_eq!(entry.navigation_uri(), "file:///tmp/ox-entry-test");
    }

    /// parity: VIEW-002
    #[test]
    fn name_falls_back_to_the_file_base_name() {
        let bare = gio::FileInfo::new();
        let file = gio::File::for_path("/tmp/Plan 1.txt");
        assert_eq!(entry_from_info(&file, &bare).name, "Plan 1.txt");
    }

    /// parity: VIEW-002
    #[test]
    fn name_falls_back_from_display_name_to_name_to_uri() {
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_name("raw-name.txt");
        assert_eq!(
            entry_for_uri("file:///tmp/raw-name.txt", &info).name,
            "raw-name.txt"
        );
        let bare = gio::FileInfo::new();
        assert_eq!(
            entry_for_uri("file:///tmp/Read%20me.txt", &bare).name,
            "Read me.txt"
        );
        assert_eq!(entry_for_uri("smb://nas/", &bare).name, "smb://nas/");
    }

    /// A Recently used files row keeps the file it stands for, which `GVfs`
    /// names only in `standard::target-uri` (the row's own name is a
    /// hash of it). Only a real location is kept, and only for `recent:`
    /// rows; opening the row and the commands on it act on that file.
    ///
    /// parity: CMD-037
    #[test]
    fn a_recent_row_keeps_the_file_it_stands_for() {
        let row_uri = "recent:///2c26b46b68ffc68ff99b453c1d304134";
        let regular = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        let row = entry_for_uri(row_uri, &with_target(regular, "file:///srv/notes.txt"));
        assert_eq!(row.meta.recent_target.as_deref(), Some("file:///srv/notes.txt"));
        assert_eq!(row.navigation_uri(), row_uri);
        assert_eq!(
            row.opened_uri(),
            "file:///srv/notes.txt",
            "opening opens the file"
        );
        assert_eq!(
            row.item_uri(),
            "file:///srv/notes.txt",
            "commands act on the file"
        );
        let item = row.as_item();
        assert_eq!(item.uri, "file:///srv/notes.txt", "described as the file");
        assert_eq!(item.meta.recent_target, None);
        assert_eq!(item.name, row.name);

        let shortcut = file_info(gio::FileType::Shortcut, "plan.txt", Some("text/plain"));
        let shortcut_row = entry_for_uri(
            row_uri,
            &with_target(shortcut, "smb://studio-nas/projects/plan.txt"),
        );
        assert_eq!(
            shortcut_row.meta.recent_target.as_deref(),
            Some("smb://studio-nas/projects/plan.txt")
        );
        assert_eq!(shortcut_row.opened_uri(), "smb://studio-nas/projects/plan.txt");

        let not_utf8 = file_info(gio::FileType::Regular, "bad", None);
        let not_utf8_row = entry_for_uri(row_uri, &with_target(not_utf8, "file:///tmp/bad%FF"));
        assert_eq!(
            not_utf8_row.meta.recent_target.as_deref(),
            Some("file:///tmp/bad%FF"),
            "a file: target is kept as GIO gave it, a name that is not UTF-8 included"
        );
        let remote_file = file_info(gio::FileType::Regular, "x", None);
        let remote_row = entry_for_uri(row_uri, &with_target(remote_file, "file://nas/srv/x"));
        assert_eq!(
            remote_row.meta.recent_target, None,
            "a file: address names no local file"
        );

        let script = file_info(gio::FileType::Regular, "x", None);
        let unsafe_row = entry_for_uri(row_uri, &with_target(script, "javascript:alert(1)"));
        assert_eq!(unsafe_row.meta.recent_target, None, "not a location");
        assert_eq!(
            unsafe_row.opened_uri(),
            row_uri,
            "a row that names no file stays itself"
        );
        assert_eq!(unsafe_row.item_uri(), row_uri);

        let elsewhere = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        let plain = entry_for_uri(
            "file:///srv/notes.txt",
            &with_target(elsewhere, "file:///srv/other.txt"),
        );
        assert_eq!(plain.meta.recent_target, None, "only Recent rows");
        assert_eq!(plain.item_uri(), "file:///srv/notes.txt");
        assert_eq!(plain.as_item().uri, plain.uri, "anything else stays itself");
    }

    #[test]
    fn trash_items_keep_their_origin_and_deletion_date() {
        let info = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        info.set_attribute_byte_string("trash::orig-path", "/home/demo/notes.txt");
        info.set_attribute_string("trash::deletion-date", "2026-09-26T10:11:12");
        let item = entry_for_uri("trash:///notes.txt", &info);
        assert_eq!(item.trash_orig_path, Some(PathBuf::from("/home/demo/notes.txt")));
        let local_zone = glib::TimeZone::local();
        let expected = glib::DateTime::from_iso8601("2026-09-26T10:11:12", Some(&local_zone))
            .expect("valid ISO 8601 date")
            .to_unix();
        assert_eq!(item.trash_deletion_date, Some(expected));
        assert_eq!(item.meta.trash_date.as_deref(), Some("2026-09-26T10:11:12"));
    }

    /// A recycled item keeps the file that holds it in the trash, which
    /// `GVfs` names in `standard::target-uri`; no other item does.
    #[test]
    fn a_recycled_item_keeps_its_file_in_the_trash() {
        let bin_file = "file:///home/demo/.local/share/Trash/files/notes.txt";
        let info = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        let item = entry_for_uri("trash:///notes.txt", &with_target(info, bin_file));
        assert_eq!(item.meta.trash_file.as_deref(), Some(bin_file));
        let info = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        let remote = entry_for_uri("trash:///notes.txt", &with_target(info, "smb://nas/notes.txt"));
        assert_eq!(remote.meta.trash_file, None, "only a local file");
        let info = file_info(gio::FileType::Regular, "notes.txt", Some("text/plain"));
        let plain = entry_for_uri("file:///srv/notes.txt", &with_target(info, bin_file));
        assert_eq!(plain.meta.trash_file, None, "only a recycled item");
    }

    #[test]
    fn trash_origin_is_kept_byte_for_byte() {
        let info = file_info(gio::FileType::Regular, "a\\b.txt", Some("text/plain"));
        info.set_attribute_byte_string("trash::orig-path", "/home/José/a\\b.txt");
        let item = entry_for_uri("trash:///a%5Cb.txt", &info);
        assert_eq!(item.trash_orig_path, Some(PathBuf::from("/home/José/a\\b.txt")));
    }

    #[test]
    fn access_flags_distinguish_false_from_unknown() {
        let info = file_info(gio::FileType::Regular, "a.txt", Some("text/plain"));
        info.set_attribute_boolean("access::can-rename", false);
        info.set_attribute_boolean("access::can-trash", true);
        let file = entry_for_uri("file:///tmp/a.txt", &info);
        assert_eq!(file.can_rename, Some(false));
        assert_eq!(file.can_trash, Some(true));
        assert_eq!(file.can_delete, None);
        assert_eq!(file.can_write, None);
    }

    #[test]
    fn icon_survives_the_thread_safe_form() {
        let info = file_info(gio::FileType::Regular, "a.txt", Some("text/plain"));
        info.set_icon(&gio::ThemedIcon::new("text-plain"));
        let file = entry_for_uri("file:///tmp/a.txt", &info);
        let icon = file.icon().expect("the themed icon deserializes");
        let themed = icon
            .downcast::<gio::ThemedIcon>()
            .expect("a themed icon stays themed");
        assert!(themed.names().iter().any(|name| name == "text-plain"));
    }
}
