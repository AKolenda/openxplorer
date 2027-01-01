// SPDX-License-Identifier: AGPL-3.0-only
//! Editing POSIX permissions from Properties (PROP-007), as the
//! Permissions tab of Dolphin and Files does it: owner, group and others
//! each get "No Access", "Can Only View" or "Can View & Modify", a file can
//! be made executable, a folder can let only owners rename and delete its
//! content (the sticky bit), and a folder's change can reach everything
//! inside it.
//!
//! Permissions are set through GIO's `unix::mode` without following links;
//! links have no permissions of their own and are left alone, and the
//! simple choices keep the setuid and setgid bits. Dolphin's Advanced
//! Permissions set every bit, and the group (and, for the superuser, the
//! owner) is changed through `unix::gid` and `unix::uid`; [`accounts`]
//! lists the choices.

mod accounts;
pub mod hidden_list;

/// Reads `text` as `/etc/passwd` or `/etc/group`, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_accounts(text: &str) {
    accounts::fuzz_database(text);
}

pub use accounts::{current_user_is_superuser, group_choices, user_choices, Account};

use gio::prelude::*;

use crate::entry::EntryError;
use crate::location::normalise_item;
use crate::transfer::Cancellation;
use crate::versions::ProtectedLocations;

/// The permission bits of `unix::mode`.
const PERMISSION_BITS: u32 = 0o7777;
/// The sticky bit: only owners rename and delete a folder's content.
const STICKY: u32 = 0o1000;
/// The owner's read and execute bits, which listing a folder needs.
const OWNER_LISTS: u32 = 0o500;
/// The attributes a change reads of each item.
const MODE_ATTRIBUTES: &str =
    "standard::type,standard::name,unix::mode,unix::uid,unix::gid,unix::device,unix::is-mountpoint";

/// How many items a Read-only change that went on past failures names.
const NAMED_FAILURES: usize = 5;

/// Who a permission is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionClass {
    /// The item's owner.
    Owner,
    /// The item's group.
    Group,
    /// Everyone else.
    Others,
}

impl PermissionClass {
    /// Every class, in the order the tab lists them.
    pub const ALL: [Self; 3] = [Self::Owner, Self::Group, Self::Others];

    /// How far the class's `rwx` bits are shifted in a mode.
    const fn shift(self) -> u32 {
        match self {
            Self::Owner => 6,
            Self::Group => 3,
            Self::Others => 0,
        }
    }
}

/// What a class may do with an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Nothing.
    None,
    /// Read a file, or list and enter a folder.
    View,
    /// Read and change it.
    ViewAndModify,
}

impl Access {
    /// Every access, in the order the tab offers them.
    pub const ALL: [Self; 3] = [Self::None, Self::View, Self::ViewAndModify];

    /// The words the tab shows, as Dolphin names them.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => crate::i18n::gettext_static("No Access"),
            Self::View => crate::i18n::gettext_static("Can Only View"),
            Self::ViewAndModify => crate::i18n::gettext_static("Can View & Modify"),
        }
    }

    /// What `class` may do under `mode`: modify with write access, view
    /// with read access, else nothing.
    pub fn of(mode: u32, class: PermissionClass) -> Self {
        let bits = (mode >> class.shift()) & 0o7;
        match (bits & 0o4 != 0, bits & 0o2 != 0) {
            (true, true) => Self::ViewAndModify,
            (true, false) => Self::View,
            _ => Self::None,
        }
    }

    /// The `rw` bits this access gives.
    const fn read_write(self) -> u32 {
        match self {
            Self::None => 0,
            Self::View => 0o4,
            Self::ViewAndModify => 0o6,
        }
    }
}

/// The permissions the tab applies. Every part left `None` keeps what
/// each item has, as Dolphin's "Varying (No Change)" does for several
/// items, so a change reaches only the bits the user chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PermissionChange {
    /// The owner's access.
    pub owner: Option<Access>,
    /// The group's access.
    pub group: Option<Access>,
    /// Everyone else's access.
    pub others: Option<Access>,
    /// Whether a file may be run by those who may view it; ignored for
    /// folders.
    pub executable: Option<bool>,
    /// Whether only owners rename and delete a folder's content; ignored
    /// for files.
    pub owners_only_delete: Option<bool>,
}

impl PermissionChange {
    fn access(self, class: PermissionClass) -> Option<Access> {
        match class {
            PermissionClass::Owner => self.owner,
            PermissionClass::Group => self.group,
            PermissionClass::Others => self.others,
        }
    }

    /// Whether the change keeps every bit as it is.
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// `mode` with this change applied to a file or folder. A class given
    /// an access gets its `rw` bits, and on a folder `x` to be entered. A
    /// file's `x` follows `executable` for those who may view it, else
    /// stays as it was, cleared only for a class given no access. Setuid
    /// and setgid always stay.
    pub fn apply_to(self, mode: u32, is_folder: bool) -> u32 {
        let mut result = mode & 0o6000;
        for class in PermissionClass::ALL {
            let old = (mode >> class.shift()) & 0o7;
            let access = self.access(class);
            let read_write = access.map_or(old & 0o6, Access::read_write);
            let run = match (access, self.executable) {
                (Some(Access::None), _) => 0,
                (Some(_), _) if is_folder => 0o1,
                (_, Some(executable)) if !is_folder => u32::from(executable && read_write & 0o4 != 0),
                _ => old & 0o1,
            };
            result |= (read_write | run) << class.shift();
        }
        let sticky = match self.owners_only_delete {
            Some(sticky) if is_folder => sticky,
            _ => mode & STICKY != 0,
        };
        if sticky {
            result |= STICKY;
        }
        result
    }
}

/// How a request changes the permission bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeChange {
    /// The three accesses of the tab.
    Simple(PermissionChange),
    /// Dolphin's Advanced Permissions: exactly these `rwx`, setuid, setgid
    /// and sticky bits for the item. What is inside a folder gets the same
    /// `rwx` bits and keeps its own special bits, and a file inside gets
    /// `x` only where it had some before, as `chmod -R a=rwX` does.
    Advanced(u32),
    /// Explorer's Read-only attribute: files lose every write bit, or the
    /// owner gets write back; folders, inside a change or asked for,
    /// keep their bits, as "Only applies to files in folder" says.
    ReadOnlyFiles(bool),
    /// The bits the user changed in Properties' Edit... and Advanced:
    /// `set` turned on and `clear` turned off, on top of the mode the item
    /// has when the change is made, so a change made elsewhere since the
    /// dialog opened is kept. A recursive change gives what is inside a
    /// folder the folder's resulting bits, as [`Self::Advanced`] does.
    Bits {
        /// Bits to turn on.
        set: u32,
        /// Bits to turn off.
        clear: u32,
    },
}

impl ModeChange {
    /// The bits for the item itself.
    fn for_item(self, mode: u32, is_folder: bool) -> u32 {
        match self {
            Self::Simple(change) => change.apply_to(mode, is_folder),
            Self::Advanced(bits) => bits & PERMISSION_BITS,
            Self::ReadOnlyFiles(read_only) => read_only_mode(mode, is_folder, read_only, process_umask()),
            Self::Bits { set, clear } => ((mode | set) & !clear) & PERMISSION_BITS,
        }
    }

    /// The bits for an item inside the folder the change was asked for.
    fn for_content(self, mode: u32, is_folder: bool) -> u32 {
        match self {
            // A file inside keeps its own `x` bits, as `chmod -R u=rwX`
            // does, unless its class loses every access.
            Self::Simple(change) => PermissionChange {
                executable: None,
                ..change
            }
            .apply_to(mode, is_folder),
            Self::Advanced(bits) => {
                let special = mode & 0o7000;
                let access = bits & 0o777;
                if is_folder || mode & 0o111 != 0 {
                    special | access
                } else {
                    special | (access & !0o111)
                }
            }
            Self::ReadOnlyFiles(read_only) => read_only_mode(mode, is_folder, read_only, process_umask()),
            // `apply` turns a recursive change into the folder's resulting
            // bits before it reaches the content; this keeps what a
            // content item has, should one ever get here.
            Self::Bits { .. } => mode,
        }
    }
}

/// The process's file-creation mask, from `/proc/self/status` (reading it
/// with umask(2) would change it); `0o022` where it cannot be read.
pub(crate) fn process_umask() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let line = status.lines().find(|line| line.starts_with("Umask:"))?;
            u32::from_str_radix(line.trim_start_matches("Umask:").trim(), 8).ok()
        })
        .unwrap_or(0o022)
}

/// `mode` of a file made read-only, or writable by its owner again; a
/// folder's stays as it is.
/// Clearing it gives write back to each class that may read the file, as
/// far as the file-creation mask `umask` allows, so setting and clearing
/// it leaves a file as a new one would be.
fn read_only_mode(mode: u32, is_folder: bool, read_only: bool, umask: u32) -> u32 {
    if is_folder {
        mode
    } else if read_only {
        mode & !0o222
    } else {
        // Each class's read bit, moved onto its write bit.
        let readers_write = (mode & 0o444) >> 1;
        mode | (readers_write & !umask)
    }
}

/// Everything the Permissions tab applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionRequest {
    /// The new permission bits.
    pub mode: ModeChange,
    /// The new owner's user id; only the superuser may change it.
    pub owner: Option<u32>,
    /// The new group id: one of the user's groups.
    pub group: Option<u32>,
    /// Whether a folder's change reaches everything inside it.
    pub recursive: bool,
}

impl PermissionRequest {
    /// A request that only changes the bits, as `change` says.
    pub fn simple(change: PermissionChange, recursive: bool) -> Self {
        Self {
            mode: ModeChange::Simple(change),
            owner: None,
            group: None,
            recursive,
        }
    }
}

/// Applies `request` to the item at `uri`, and when it is recursive to
/// everything inside a folder, without following links. Blocking; see
/// [`apply_in_background`].
///
/// [`ModeChange::Bits`] is applied to the mode the item has now; a
/// recursive one then gives what is inside the item's resulting bits.
/// Snapshot collections and other file systems inside the folder are left
/// alone, as the folder count skips them (PROP-028): old versions, backups
/// and another drive are not part of what the user looks at.
/// [`ModeChange::ReadOnlyFiles`] goes on past an item it cannot change.
///
/// # Errors
///
/// The first item that could not be read or changed, or
/// [`EntryError::Cancelled`]; for Read-only, every item that could not be
/// changed, by name.
pub fn apply(uri: &str, request: &PermissionRequest, cancel: &Cancellation) -> Result<(), EntryError> {
    apply_within(uri, request, cancel, None).result
}

/// What applying a request did.
#[derive(Debug)]
pub struct Applied {
    /// Whether anything was written, also when it stopped at an item after
    /// others: Undo cannot take that back.
    pub has_changed: bool,
    /// As [`apply`] returns it.
    pub result: Result<(), EntryError>,
}

/// [`apply`], except that a recursive change also skips the
/// folders `protected` holds: configured and discovered snapshot and backup
/// collections, which are never changed in place (PROP-024).
///
/// # Errors
///
/// As [`apply`].
pub fn apply_outside(
    uri: &str,
    request: &PermissionRequest,
    cancel: &Cancellation,
    protected: &ProtectedLocations,
) -> Result<(), EntryError> {
    apply_within(uri, request, cancel, Some(protected)).result
}

fn apply_within(
    uri: &str,
    request: &PermissionRequest,
    cancel: &Cancellation,
    protected: Option<&ProtectedLocations>,
) -> Applied {
    let mut has_changed = false;
    let result = walk_item(uri, request, cancel, protected, &mut has_changed);
    Applied { has_changed, result }
}

/// [`apply_within`], noting in `has_changed` that something was written.
fn walk_item(
    uri: &str,
    request: &PermissionRequest,
    cancel: &Cancellation,
    protected: Option<&ProtectedLocations>,
    has_changed: &mut bool,
) -> Result<(), EntryError> {
    let file = gio::File::for_uri(&normalise_item(uri)?);
    let info = file.query_info(
        MODE_ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    let mut request = *request;
    if let (ModeChange::Bits { .. }, true) = (request.mode, info.has_attribute("unix::mode")) {
        let mode = info.attribute_uint32("unix::mode") & PERMISSION_BITS;
        let is_folder = info.file_type() == gio::FileType::Directory;
        request.mode = ModeChange::Advanced(request.mode.for_item(mode, is_folder));
    }
    let mut walk = Walk {
        request: &request,
        cancel,
        top: &file,
        device: optional_device(&info),
        keep_going: matches!(request.mode, ModeChange::ReadOnlyFiles(_)),
        protected,
        failures: Vec::new(),
        has_changed,
    };
    walk.apply_to_item(&file, &info, true)?;
    walk.into_result()
}

/// One application of a request: the item asked for and what is inside it.
struct Walk<'a> {
    request: &'a PermissionRequest,
    cancel: &'a Cancellation,
    /// The item asked for, which failures are named from.
    top: &'a gio::File,
    /// The file system of the item asked for.
    device: Option<u32>,
    /// Go on past items that cannot be changed (Read-only).
    keep_going: bool,
    /// The snapshot and backup collections a change leaves alone.
    protected: Option<&'a ProtectedLocations>,
    /// The items that could not be changed, by their path from `top`.
    failures: Vec<String>,
    /// Set once anything was written.
    has_changed: &'a mut bool,
}

/// The `unix::device` of `info`, where it is reported.
fn optional_device(info: &gio::FileInfo) -> Option<u32> {
    info.has_attribute("unix::device")
        .then(|| info.attribute_uint32("unix::device"))
}

impl Walk<'_> {
    /// `Ok` when every item changed, else the items that did not.
    fn into_result(self) -> Result<(), EntryError> {
        if self.failures.is_empty() {
            return Ok(());
        }
        let count = self.failures.len();
        let mut named = self.failures[..count.min(NAMED_FAILURES)].join(", ");
        if count > NAMED_FAILURES {
            named = crate::i18n::format_message(
                "{named} and {more} more",
                &[("named", &named), ("more", &(count - NAMED_FAILURES).to_string())],
            );
        }
        Err(EntryError::Failed(crate::i18n::format_message(
            "These items could not be changed: {named}",
            &[("named", &named)],
        )))
    }

    /// Whether the folder `child`, described by `info`, lies outside what a
    /// Read-only change reaches: a snapshot or backup collection, or
    /// another file system.
    fn is_excluded(&self, child: &gio::File, info: &gio::FileInfo) -> bool {
        if info.file_type() != gio::FileType::Directory {
            return false;
        }
        let name = info.name();
        let is_collection = name
            .to_str()
            .is_some_and(|name| crate::sizes::SNAPSHOT_COLLECTION_NAMES.contains(&name));
        let is_mount = info.boolean("unix::is-mountpoint");
        let other_device = self.device.is_some() && optional_device(info) != self.device;
        let is_protected = self
            .protected
            .is_some_and(|protected| protected.is_protected(child.uri().as_str()));
        is_collection || is_mount || other_device || is_protected
    }

    /// Records that `file` could not be changed.
    fn record(&mut self, file: &gio::File) {
        let name = self.top.relative_path(file).map_or_else(
            || file.parse_name().to_string(),
            |path| path.display().to_string(),
        );
        self.failures.push(name);
    }

    /// Changes `file` (the item asked for when `is_top`), then what is
    /// inside it when the request is recursive.
    fn apply_to_item(
        &mut self,
        file: &gio::File,
        info: &gio::FileInfo,
        is_top: bool,
    ) -> Result<(), EntryError> {
        let (request, cancel) = (self.request, self.cancel);
        if cancel.is_cancelled() {
            return Err(EntryError::Cancelled);
        }
        let kind = info.file_type();
        // Links have no permissions of their own; special files are skipped.
        if !matches!(kind, gio::FileType::Regular | gio::FileType::Directory)
            || !info.has_attribute("unix::mode")
        {
            return Ok(());
        }
        let is_folder = kind == gio::FileType::Directory;
        let not_kept = set_ownership(file, info, request, cancel, self.has_changed)?;
        let mode = info.attribute_uint32("unix::mode") & PERMISSION_BITS;
        let wanted = if is_top {
            request.mode.for_item(mode, is_folder)
        } else {
            request.mode.for_content(mode, is_folder)
        };
        let wanted = if is_folder { wanted } else { wanted & !not_kept };
        let set_mode = |has_changed: &mut bool| -> Result<(), EntryError> {
            if must_write_mode(mode, wanted, not_kept != 0) {
                file.set_attribute_uint32(
                    "unix::mode",
                    wanted,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    Some(cancel.cancellable()),
                )?;
                *has_changed = true;
            }
            Ok(())
        };
        if !(is_folder && request.recursive) {
            return set_mode(self.has_changed);
        }
        // A mode that stops the owner listing the folder comes after its
        // content, which could not be listed any more; any other comes
        // first, so a folder the owner could not list becomes listable.
        let locks_out = wanted & OWNER_LISTS != OWNER_LISTS;
        if !locks_out {
            set_mode(self.has_changed)?;
        }
        let children = file.enumerate_children(
            MODE_ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )?;
        loop {
            let child_info = match children.next_file(Some(cancel.cancellable())) {
                Ok(Some(child_info)) => child_info,
                Ok(None) => break,
                Err(error) if self.keep_going && !error.matches(gio::IOErrorEnum::Cancelled) => {
                    self.record(file);
                    break;
                }
                Err(error) => return Err(error.into()),
            };
            let child = file.child(child_info.name());
            if self.is_excluded(&child, &child_info) {
                continue;
            }
            match self.apply_to_item(&child, &child_info, false) {
                Err(EntryError::Cancelled) => return Err(EntryError::Cancelled),
                Err(_) if self.keep_going => self.record(&child),
                result => result?,
            }
        }
        if locks_out {
            set_mode(self.has_changed)?;
        }
        Ok(())
    }
}

/// The setuid and setgid bits, both of which the kernel takes away when a file
/// gets another owner or group.
const SETUID: u32 = 0o4000;
const SETGID: u32 = 0o2000;

/// Whether an item with the bits `mode` has to be given `wanted`: where they
/// differ, or where the new owner or group took bits the item keeps.
fn must_write_mode(mode: u32, wanted: u32, has_new_owner: bool) -> bool {
    wanted != mode || (has_new_owner && wanted & (SETUID | SETGID) != 0)
}

/// Sets the group and owner the request names, where they differ, noting
/// it in `has_changed`, and returns the special bits a file must not keep: one
/// that ran with its owner's rights must not run with the new owner's, and the
/// same for its group. The
/// group goes first: a user who may not change the owner may still change
/// the group.
fn set_ownership(
    file: &gio::File,
    info: &gio::FileInfo,
    request: &PermissionRequest,
    cancel: &Cancellation,
    has_changed: &mut bool,
) -> Result<u32, EntryError> {
    let mut not_kept = 0;
    for (attribute, wanted, special) in [
        ("unix::gid", request.group, SETGID),
        ("unix::uid", request.owner, SETUID),
    ] {
        let Some(wanted) = wanted else {
            continue;
        };
        if info.has_attribute(attribute) && info.attribute_uint32(attribute) == wanted {
            continue;
        }
        file.set_attribute_uint32(
            attribute,
            wanted,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )?;
        *has_changed = true;
        not_kept |= special;
    }
    Ok(not_kept)
}

/// [`apply_outside`] on a GIO worker thread, for the main loop to await, with
/// whether anything was written.
pub async fn apply_outside_in_background(
    uri: String,
    request: PermissionRequest,
    cancel: Cancellation,
    protected: ProtectedLocations,
) -> Applied {
    match gio::spawn_blocking(move || apply_within(&uri, &request, &cancel, Some(&protected))).await {
        Ok(applied) => applied,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::location::file_uri;

    fn mode_of(path: &std::path::Path) -> u32 {
        fs::symlink_metadata(path).expect("metadata").permissions().mode() & PERMISSION_BITS
    }

    /// parity: PROP-007
    #[test]
    fn a_change_sets_only_the_chosen_bits_and_those_who_may_view_may_run() {
        assert_eq!(Access::of(0o754, PermissionClass::Group), Access::View);
        assert_eq!(
            PermissionChange::default().apply_to(0o4754, false),
            0o4754,
            "no change"
        );
        let run = PermissionChange {
            executable: Some(true),
            ..PermissionChange::default()
        };
        assert_eq!(run.apply_to(0o754, false), 0o755, "viewers may run it too");
        let private = PermissionChange {
            group: Some(Access::None),
            others: Some(Access::None),
            ..PermissionChange::default()
        };
        assert_eq!(
            private.apply_to(0o4755, false),
            0o4700,
            "setuid and the owner's x stay"
        );
        assert_eq!(private.apply_to(0o644, false), 0o600);
        assert_eq!(
            private.apply_to(0o600, false),
            0o600,
            "a private file stays private"
        );
        let shared = PermissionChange {
            others: Some(Access::View),
            owners_only_delete: Some(true),
            ..PermissionChange::default()
        };
        assert_eq!(shared.apply_to(0o750, true), 0o1755, "a folder can be entered");
    }

    /// parity: PROP-007
    #[test]
    fn a_folder_change_reaches_its_content_but_never_a_link_target() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Shared");
        fs::create_dir(&folder).expect("folder");
        fs::write(folder.join("plan.txt"), b"plan").expect("file");
        fs::create_dir(folder.join("Sub")).expect("subfolder");
        fs::write(root.path().join("outside.txt"), b"x").expect("file");
        fs::set_permissions(root.path().join("outside.txt"), fs::Permissions::from_mode(0o600))
            .expect("mode");
        std::os::unix::fs::symlink(root.path().join("outside.txt"), folder.join("link")).expect("link");
        fs::write(folder.join("run.sh"), b"run").expect("file");
        fs::set_permissions(folder.join("run.sh"), fs::Permissions::from_mode(0o755)).expect("mode");
        let change = PermissionChange {
            owner: Some(Access::ViewAndModify),
            group: Some(Access::View),
            others: Some(Access::None),
            ..PermissionChange::default()
        };

        let request = PermissionRequest::simple(change, true);
        apply(&file_uri(&folder), &request, &Cancellation::new()).expect("applies");

        assert_eq!(mode_of(&folder), 0o750);
        assert_eq!(mode_of(&folder.join("Sub")), 0o750);
        assert_eq!(mode_of(&folder.join("plan.txt")), 0o640);
        assert_eq!(mode_of(&folder.join("run.sh")), 0o750, "a program stays runnable");
        assert_eq!(
            mode_of(&root.path().join("outside.txt")),
            0o600,
            "links are not followed"
        );
    }

    /// Taking the owner's access away from a folder and its content
    /// reaches every item inside, although the owner can no longer list
    /// the folder afterwards.
    ///
    /// parity: PROP-007
    #[test]
    fn no_access_for_the_owner_reaches_a_folders_content() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Locked");
        fs::create_dir_all(folder.join("Sub")).expect("folders");
        fs::write(folder.join("Sub/plan.txt"), b"plan").expect("file");
        let change = PermissionChange {
            owner: Some(Access::None),
            group: Some(Access::None),
            others: Some(Access::None),
            ..PermissionChange::default()
        };

        let applied = apply(
            &file_uri(&folder),
            &PermissionRequest::simple(change, true),
            &Cancellation::new(),
        );

        // Each folder is read, then opened again so what is inside it and
        // the temporary folder's removal can be reached.
        let mut modes = Vec::new();
        for path in [folder.clone(), folder.join("Sub")] {
            modes.push(mode_of(&path));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("mode");
        }
        modes.push(mode_of(&folder.join("Sub/plan.txt")));
        applied.expect("applies");
        assert_eq!(modes, [0, 0, 0], "the folder, its subfolder and the file inside");
    }

    /// Advanced Permissions set every bit of the folder, give its files
    /// `x` only where they had it, and the group changes with them.
    ///
    /// parity: PROP-007
    #[test]
    fn advanced_permissions_and_the_group_reach_a_folders_content() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Tools");
        fs::create_dir(&folder).expect("folder");
        fs::write(folder.join("notes.txt"), b"n").expect("file");
        fs::write(folder.join("run.sh"), b"r").expect("file");
        fs::set_permissions(folder.join("run.sh"), fs::Permissions::from_mode(0o700)).expect("mode");
        let group = rustix::process::getegid().as_raw();
        let request = PermissionRequest {
            mode: ModeChange::Advanced(0o2771),
            owner: None,
            group: Some(group),
            recursive: true,
        };

        apply(&file_uri(&folder), &request, &Cancellation::new()).expect("applies");

        assert_eq!(mode_of(&folder), 0o2771, "setgid and every rwx bit");
        assert_eq!(mode_of(&folder.join("notes.txt")), 0o660, "no x for a plain file");
        assert_eq!(mode_of(&folder.join("run.sh")), 0o771);
        assert_eq!(fs::metadata(&folder).expect("metadata").gid(), group);

        // Only the superuser may give an item away; for anyone else the
        // system's refusal is what the tab shows.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let give_away = PermissionRequest {
            mode: ModeChange::Simple(PermissionChange::default()),
            owner: Some(0),
            group: None,
            recursive: false,
        };
        let refusal = apply(&file_uri(&folder), &give_away, &Cancellation::new());
        assert!(
            matches!(refusal, Err(EntryError::PermissionDenied(_))),
            "{refusal:?}"
        );
    }

    /// Read-only on a folder leaves a backup collection inside it alone,
    /// whatever its name, as every other change does (PROP-024).
    ///
    /// parity: PROP-003, PROP-024
    #[test]
    fn read_only_leaves_a_backup_collection_inside_the_folder_alone() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Projects");
        fs::create_dir_all(folder.join("history/Monday")).expect("folders");
        fs::create_dir_all(root.path().join("Live")).expect("the live folder");
        for file in ["plan.txt", "history/Monday/plan.txt"] {
            fs::write(folder.join(file), b"p").expect("file");
            fs::set_permissions(folder.join(file), fs::Permissions::from_mode(0o644)).expect("mode");
        }
        let settings = tempfile::tempdir().expect("settings");
        let versions = crate::versions::PreviousVersions::new(settings.path());
        versions
            .configure(
                &file_uri(&root.path().join("Live")),
                &file_uri(&folder.join("history")),
                crate::versions::SnapshotLayout::Direct,
            )
            .expect("a backup collection");
        let request = PermissionRequest {
            mode: ModeChange::ReadOnlyFiles(true),
            owner: None,
            group: None,
            recursive: true,
        };

        apply_outside(
            &file_uri(&folder),
            &request,
            &Cancellation::new(),
            &versions.protected_locations(),
        )
        .expect("applies");

        assert_eq!(mode_of(&folder.join("plan.txt")), 0o444);
        assert_eq!(
            mode_of(&folder.join("history/Monday/plan.txt")),
            0o644,
            "the backup is unchanged"
        );
    }

    /// Read-only takes every write bit from a file, and from every file
    /// inside a folder while the folders keep theirs; clearing it gives
    /// the owner write again.
    ///
    /// parity: PROP-003
    #[test]
    fn read_only_reaches_files_only_and_clearing_it_gives_the_owner_write() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Album");
        fs::create_dir_all(folder.join("Sub")).expect("folders");
        fs::write(folder.join("Sub/photo.png"), b"p").expect("file");
        fs::set_permissions(folder.join("Sub/photo.png"), fs::Permissions::from_mode(0o664)).expect("mode");
        fs::set_permissions(folder.join("Sub"), fs::Permissions::from_mode(0o775)).expect("mode");
        let read_only = |value| PermissionRequest {
            mode: ModeChange::ReadOnlyFiles(value),
            owner: None,
            group: None,
            recursive: true,
        };

        apply(&file_uri(&folder), &read_only(true), &Cancellation::new()).expect("applies");
        assert_eq!(mode_of(&folder.join("Sub/photo.png")), 0o444);
        assert_eq!(
            mode_of(&folder.join("Sub")),
            0o775,
            "a folder keeps its write bits"
        );

        apply(&file_uri(&folder), &read_only(false), &Cancellation::new()).expect("applies");
        let readable_write = 0o222 & !process_umask();
        assert_eq!(
            mode_of(&folder.join("Sub/photo.png")),
            0o444 | readable_write,
            "every class that may read gets write back, as the umask allows"
        );
    }

    /// Clearing Read-only undoes setting it: each class that may read the
    /// file may write it again, unless the umask keeps that bit off.
    ///
    /// parity: PROP-003
    #[test]
    fn clearing_read_only_gives_write_back_to_each_class_that_can_read() {
        assert_eq!(read_only_mode(0o664, false, true, 0o002), 0o444);
        assert_eq!(read_only_mode(0o444, false, false, 0o002), 0o664);
        assert_eq!(read_only_mode(0o444, false, false, 0o022), 0o644);
        assert_eq!(read_only_mode(0o440, false, false, 0o002), 0o660);
        assert_eq!(read_only_mode(0o400, false, false, 0o077), 0o600);
        assert_eq!(
            read_only_mode(0o555, true, false, 0o002),
            0o555,
            "a folder keeps its bits"
        );
    }

    /// Edit and Advanced change only the bits the user changed, on the
    /// mode the item has when the change is made: a change made since the
    /// dialog opened stays.
    ///
    /// parity: PROP-007
    #[test]
    fn changed_bits_apply_on_top_of_the_mode_on_disk() {
        let root = tempfile::tempdir().expect("a folder");
        let file = root.path().join("plan.txt");
        fs::write(&file, b"p").expect("file");
        // Read-only was applied after the dialog read 0o644.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).expect("mode");
        let bits = |set, clear, recursive| PermissionRequest {
            mode: ModeChange::Bits { set, clear },
            owner: None,
            group: None,
            recursive,
        };

        apply(&file_uri(&file), &bits(0o020, 0o004, false), &Cancellation::new()).expect("applies");

        assert_eq!(mode_of(&file), 0o460, "the owner stays read-only");

        let folder = root.path().join("Shared");
        fs::create_dir(&folder).expect("folder");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("mode");
        fs::write(folder.join("notes.txt"), b"n").expect("file");
        fs::set_permissions(folder.join("notes.txt"), fs::Permissions::from_mode(0o600)).expect("mode");

        apply(&file_uri(&folder), &bits(0o020, 0, true), &Cancellation::new()).expect("applies");

        assert_eq!(mode_of(&folder), 0o775);
        assert_eq!(
            mode_of(&folder.join("notes.txt")),
            0o664,
            "what is inside gets the folder's bits, without x for a plain file"
        );
    }

    /// Any change to all that is inside a folder leaves old versions and
    /// backups as they were.
    ///
    /// parity: PROP-024
    #[test]
    fn a_change_to_everything_inside_leaves_snapshots_and_backups_alone() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Projects");
        for inside in ["plans", ".snapshots/1", "Backups/monday"] {
            fs::create_dir_all(folder.join(inside)).expect("folders");
            let file = folder.join(inside).join("plan.txt");
            fs::write(&file, b"plan").expect("a file");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("mode");
        }
        fs::create_dir_all(root.path().join("Live")).expect("the live folder");
        let settings = tempfile::tempdir().expect("settings");
        let versions = crate::versions::PreviousVersions::new(settings.path());
        versions
            .configure(
                &file_uri(&root.path().join("Live")),
                &file_uri(&folder.join("Backups")),
                crate::versions::SnapshotLayout::Direct,
            )
            .expect("a backup collection");
        let request = PermissionRequest {
            mode: ModeChange::Simple(PermissionChange {
                others: Some(Access::None),
                ..PermissionChange::default()
            }),
            owner: None,
            group: None,
            recursive: true,
        };

        apply_outside(
            &file_uri(&folder),
            &request,
            &Cancellation::new(),
            &versions.protected_locations(),
        )
        .expect("changed");

        let mode = |inside: &str| mode_of(&folder.join(inside).join("plan.txt"));
        assert_eq!(mode("plans"), 0o640);
        assert_eq!(mode(".snapshots/1"), 0o644, "an old version");
        assert_eq!(mode("Backups/monday"), 0o644, "a backup");
    }

    /// The kernel drops setuid and setgid with the old owner or group: a bit
    /// the item is to keep is written again, and the one that stood for what
    /// changed is not, so no program runs with a new owner's rights.
    #[test]
    fn a_program_keeps_only_the_special_bit_that_still_means_the_same() {
        assert!(must_write_mode(0o4755, 0o4755, true));
        assert!(!must_write_mode(0o755, 0o755, true));
        assert!(!must_write_mode(0o4755, 0o4755, false));

        // Any other group the user is in; with one group there is none.
        let groups = rustix::process::getgroups().expect("the groups");
        let own = rustix::process::getegid();
        let Some(other) = groups.into_iter().find(|group| *group != own) else {
            return;
        };
        let folder = tempfile::tempdir().expect("a folder");
        let program = folder.path().join("tool");
        fs::write(&program, b"a program").expect("a file");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o6755)).expect("mode");
        let request = PermissionRequest {
            mode: ModeChange::Simple(PermissionChange::default()),
            owner: None,
            group: Some(other.as_raw()),
            recursive: false,
        };
        apply(&file_uri(&program), &request, &Cancellation::new()).expect("changed");
        assert_eq!(mode_of(&program), 0o4755, "the owner's bit, not the group's");
    }

    /// Read-only reaches neither a snapshot collection nor another file
    /// system inside the folder, as the folder count skips them.
    ///
    /// parity: PROP-003, PROP-028
    #[test]
    fn read_only_skips_snapshot_collections() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Album");
        let snapshot = folder.join(".snapshot/daily");
        fs::create_dir_all(&snapshot).expect("folders");
        fs::write(snapshot.join("photo.png"), b"p").expect("file");
        fs::set_permissions(snapshot.join("photo.png"), fs::Permissions::from_mode(0o644)).expect("mode");
        let request = PermissionRequest {
            mode: ModeChange::ReadOnlyFiles(true),
            owner: None,
            group: None,
            recursive: true,
        };

        apply(&file_uri(&folder), &request, &Cancellation::new()).expect("applies");

        assert_eq!(mode_of(&snapshot.join("photo.png")), 0o644);
    }

    /// Read-only goes on past an item it cannot change and names it.
    ///
    /// parity: PROP-003
    #[test]
    fn read_only_goes_on_past_an_item_it_cannot_change_and_names_it() {
        // The superuser can change everything, so nothing fails for it.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Album");
        fs::create_dir_all(folder.join("Locked")).expect("folders");
        fs::write(folder.join("Locked/hidden.png"), b"h").expect("file");
        fs::write(folder.join("photo.png"), b"p").expect("file");
        fs::set_permissions(folder.join("photo.png"), fs::Permissions::from_mode(0o644)).expect("mode");
        fs::set_permissions(folder.join("Locked"), fs::Permissions::from_mode(0o000)).expect("mode");
        let request = PermissionRequest {
            mode: ModeChange::ReadOnlyFiles(true),
            owner: None,
            group: None,
            recursive: true,
        };

        let applied = apply(&file_uri(&folder), &request, &Cancellation::new());

        fs::set_permissions(folder.join("Locked"), fs::Permissions::from_mode(0o755)).expect("mode");
        assert_eq!(
            mode_of(&folder.join("photo.png")),
            0o444,
            "the rest still changed"
        );
        let Err(EntryError::Failed(message)) = applied else {
            panic!("a failure naming the item: {applied:?}");
        };
        assert!(message.contains("Locked"), "{message}");
    }

    /// Only what was written counts as a change, for a folder as for a file:
    /// not a request for an item that is gone, nor one that finds everything
    /// as it asks for, but one that stopped after some of the items.
    ///
    /// parity: PROP-007, OPS-029
    #[test]
    fn only_what_was_written_counts_as_a_change() {
        let root = tempfile::tempdir().expect("a folder");
        let folder = root.path().join("Shared");
        fs::create_dir(&folder).expect("folder");
        fs::write(folder.join("plan.txt"), b"plan").expect("file");
        let request = |mode: ModeChange| PermissionRequest {
            mode,
            owner: None,
            group: None,
            recursive: true,
        };
        let run = |name: &str, request: &PermissionRequest| {
            let uri = file_uri(&root.path().join(name));
            apply_within(&uri, request, &Cancellation::new(), None)
        };
        let read_only = request(ModeChange::ReadOnlyFiles(true));

        let gone = run("Gone", &read_only);
        assert!(gone.result.is_err() && !gone.has_changed, "{gone:?}");
        let written = run("Shared", &read_only);
        assert!(written.result.is_ok() && written.has_changed, "{written:?}");
        let again = run("Shared", &read_only);
        assert!(again.result.is_ok() && !again.has_changed, "{again:?}");

        // A folder nobody may list stops the change after the first folder.
        if !rustix::process::getuid().is_root() {
            let closed = folder.join("Closed");
            fs::create_dir(&closed).expect("folder");
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("mode");
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode");
            let shared = request(ModeChange::Simple(PermissionChange {
                others: Some(Access::View),
                ..PermissionChange::default()
            }));
            let stopped = run("Shared", &shared);
            assert!(stopped.result.is_err() && stopped.has_changed, "{stopped:?}");
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).expect("mode");
        }
    }
}
