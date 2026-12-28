// SPDX-License-Identifier: AGPL-3.0-only
//! The installed applications Open with lists for an item, and launching
//! the chosen one.
//!
//! Ports `list_applications` and `prepare_launch` of
//! `v2.0.0:desktop/file_services.py` and `launch_selected` of
//! `v2.0.0:desktop/winspace.py` (OPEN-011, OPEN-012, OPEN-015). The list is one
//! entry per visible name ([`unique_applications`]), never the app itself,
//! a hidden launcher or one that takes neither files nor URIs; on a share
//! without a local mount only applications that read URIs are available.
//! The chosen application must still be in that list when it launches,
//! and nothing changes a default unless the user pressed "Always", which
//! never applies to folders.

use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{inspect, Entry, EntryError, EntryKind};
use ox_core::integration::{unique_applications, APP_ID, FOLDER_CONTENT_TYPE, UNKNOWN_CONTENT_TYPE};
use ox_core::location::{normalise_item, LocationError};
use ox_core::network::local_path;
use ox_core::transfer::Cancellation;

use super::tools::installed_application;

/// Why Open with could not list or launch. `Display` is the message the
/// window shows.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpenWithError {
    /// The item could not be queried.
    #[error(transparent)]
    Entry(#[from] EntryError),
    /// The location is not one the app opens.
    #[error(transparent)]
    Location(#[from] LocationError),
    /// A symbolic link has no content type of its own.
    #[error(
        "{}",
        ox_core::i18n::gettext("Open the link target first to choose an application.")
    )]
    Symlink,
    /// The application is not offered for this item any more.
    #[error(
        "{}",
        ox_core::i18n::gettext("That installed application is unavailable for this file/location.")
    )]
    Unavailable,
    /// The application was uninstalled since the list was made.
    #[error("{}", ox_core::i18n::gettext("That application is no longer installed."))]
    NotInstalled,
    /// The application did not start.
    #[error(
        "{}",
        ox_core::i18n::gettext("The selected application could not be started.")
    )]
    NotStarted,
    /// The default application could not be changed.
    #[error("{}", ox_core::i18n::gettext("The default app could not be changed."))]
    DefaultNotChanged,
    /// The worker thread stopped without an answer.
    #[error(
        "{}",
        ox_core::i18n::gettext("The list of installed applications could not be read.")
    )]
    Interrupted,
}

/// An application's `icon`, read with the application list on a worker
/// thread ([`ox_core::integration::ApplicationInfo::icon`]), drawn at
/// `size` pixels as Dolphin's Open With and GNOME's app chooser show it;
/// `None` without an icon or when it cannot be read back, so the caller
/// keeps its glyph.
pub(crate) fn application_image(icon: Option<&str>, size: i32) -> Option<gtk::Image> {
    let icon = gio::Icon::for_string(icon?).ok()?;
    let image = gtk::Image::from_gicon(&icon);
    image.set_pixel_size(size);
    image.add_css_class("app-icon");
    Some(image)
}

/// Which applications the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApplicationScope {
    /// The applications registered for the item's content type.
    Recommended,
    /// Every installed application ("More apps").
    AllInstalled,
}

/// One application Open with offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApplicationChoice {
    /// Its desktop ID.
    pub(crate) id: String,
    /// Its name.
    pub(crate) name: String,
    /// It is the default for the item's content type.
    pub(crate) is_default: bool,
    /// It is registered for the item's content type.
    pub(crate) is_recommended: bool,
    /// It can open the item: the item has a local path, or the
    /// application reads URIs.
    pub(crate) is_available: bool,
    /// Its icon ([`ox_core::integration::ApplicationInfo::icon`]).
    pub(crate) icon: Option<String>,
}

impl ApplicationChoice {
    /// The line under its name: why it cannot be chosen. The dialog's
    /// sections ("Current default", "Suggested apps", "More apps") say
    /// why the others are offered.
    pub(crate) fn note(&self) -> Option<&'static str> {
        (!self.is_available).then(|| ox_core::i18n::gettext_static("Requires a local mount"))
    }
}

/// A program picked with "Choose an app on your PC".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProgramFile {
    /// An installed application's launcher: its desktop ID.
    Installed(String),
    /// An executable: the command line that runs it, the path quoted.
    Command(String),
}

/// The desktop ID of a launcher inside an XDG `applications` folder: its
/// path below that folder with `/` as `-`, so `applications/vendor/viewer.desktop`
/// is `vendor-viewer.desktop`, as GIO names it.
fn desktop_id(path: &std::path::Path) -> Option<String> {
    let real_path = std::fs::canonicalize(path).ok();
    let data_folders = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
    data_folders
        .map(|folder| folder.join("applications"))
        .find_map(|folder| {
            let relative = path
                .strip_prefix(&folder)
                .ok()
                .map(std::path::Path::to_path_buf)
                .or_else(|| {
                    let folder = std::fs::canonicalize(&folder).ok()?;
                    let relative = real_path.as_deref()?.strip_prefix(folder).ok()?;
                    Some(relative.to_path_buf())
                })?;
            let parts: Option<Vec<&str>> = relative.iter().map(std::ffi::OsStr::to_str).collect();
            Some(parts?.join("-"))
        })
}

/// What the program file at `path` is: an installed launcher (`.desktop`)
/// or an executable file.
///
/// # Errors
///
/// The message to show for a launcher that is not installed, or a file
/// that is neither.
pub(crate) fn program_file(path: &std::path::Path) -> Result<ProgramFile, String> {
    use std::os::unix::fs::PermissionsExt;

    let is_launcher = path.extension().is_some_and(|extension| extension == "desktop");
    if is_launcher {
        let file_name = path.file_name().and_then(|name| name.to_str()).map(str::to_owned);
        return desktop_id(path)
            .or(file_name)
            .filter(|id| installed_application(id).is_some())
            .map(ProgramFile::Installed)
            .ok_or_else(|| ox_core::i18n::gettext("That app launcher is not installed."));
    }
    let is_executable = std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0);
    if !is_executable {
        return Err(ox_core::i18n::gettext(
            "Choose a program file or an app launcher (.desktop).",
        ));
    }
    let command = glib::shell_quote(path);
    Ok(ProgramFile::Command(command.to_string_lossy().into_owned()))
}

/// The applications for one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApplicationList {
    /// Default first, then recommended, then by name.
    pub(crate) choices: Vec<ApplicationChoice>,
    /// The item's content type; `inode/directory` for a folder.
    pub(crate) content_type: String,
    /// The item is a folder.
    pub(crate) is_folder: bool,
    /// What "Always" makes the chosen application the default of: what
    /// the file's extension names ([`default_target`]).
    pub(crate) default_target: Option<DefaultTarget>,
}

impl ApplicationList {
    /// The application chosen when the list appears: the default when it
    /// can open the item. As in Windows, no other app is chosen for the
    /// user.
    pub(crate) fn preselected(&self) -> Option<&ApplicationChoice> {
        self.choices
            .iter()
            .find(|choice| choice.is_default && choice.is_available)
    }
}

/// Lists the applications for `uri` on a worker thread.
///
/// # Errors
///
/// As [`list_applications`].
pub(crate) async fn list_applications_in_background(
    uri: String,
    scope: ApplicationScope,
) -> Result<ApplicationList, OpenWithError> {
    let cancel = Cancellation::new();
    let listed = gio::spawn_blocking(move || list_applications(&uri, scope, &cancel)).await;
    listed.map_err(|_| OpenWithError::Interrupted)?
}

/// The applications for `uri` (`list_applications`). Runs GIO
/// synchronously.
///
/// # Errors
///
/// [`OpenWithError::Symlink`] for a symbolic link, and the errors of
/// querying the item.
pub(crate) fn list_applications(
    uri: &str,
    scope: ApplicationScope,
    cancel: &Cancellation,
) -> Result<ApplicationList, OpenWithError> {
    let entry = inspect(uri, Some(cancel.cancellable()))?;
    if entry.kind == EntryKind::Symlink {
        return Err(OpenWithError::Symlink);
    }
    let content_type = content_type_of(&entry);
    let default_id: Option<String> = gio::AppInfo::default_for_type(&content_type, false)
        .and_then(|app| app.id())
        .map(Into::into);
    let recommended = gio::AppInfo::all_for_type(&content_type);
    let recommended_ids: Vec<String> = recommended
        .iter()
        .filter_map(|app| app.id().map(Into::into))
        .collect();
    let shows_everything = scope == ApplicationScope::AllInstalled || entry.is_dir;
    let candidates = if shows_everything {
        gio::AppInfo::all()
    } else {
        recommended
    };
    let facts = ChoiceFacts {
        default_id: default_id.as_deref(),
        recommended_ids: &recommended_ids,
        has_local_path: local_path(&entry.uri).is_some(),
    };
    Ok(ApplicationList {
        choices: facts.choices(candidates),
        default_target: if entry.is_dir {
            None
        } else {
            default_target(&entry.name, &content_type)
        },
        content_type,
        is_folder: entry.is_dir,
    })
}

/// The applications a menu offers for the item at `uri` in Open with
/// (OPEN-013): up to `limit` of those registered for its type that can
/// open it, as Open with orders them, its default first, as Windows 11's
/// Open with submenu lists it. Reads the desktop's application database,
/// not the item.
pub(crate) fn menu_applications(
    uri: &str,
    content_type: Option<&str>,
    is_folder: bool,
    limit: usize,
) -> Vec<ApplicationChoice> {
    let content_type = match (is_folder, content_type) {
        (true, _) => FOLDER_CONTENT_TYPE,
        (false, known) => known.unwrap_or(UNKNOWN_CONTENT_TYPE),
    };
    let default = gio::AppInfo::default_for_type(content_type, false);
    let default_id: Option<String> = default
        .as_ref()
        .and_then(gio::prelude::AppInfoExt::id)
        .map(Into::into);
    let mut recommended = gio::AppInfo::recommended_for_type(content_type);
    let recommended_ids: Vec<String> = recommended
        .iter()
        .filter_map(|app| app.id().map(Into::into))
        .collect();
    // A default the user chose for the type need not be registered for it.
    if let Some(default) = default.filter(|_| {
        default_id
            .as_ref()
            .is_some_and(|id| !recommended_ids.contains(id))
    }) {
        recommended.push(default);
    }
    let facts = ChoiceFacts {
        default_id: default_id.as_deref(),
        recommended_ids: &recommended_ids,
        has_local_path: local_path(uri).is_some(),
    };
    let mut choices = facts.choices(recommended);
    choices.retain(|choice| choice.is_available);
    choices.truncate(limit);
    choices
}

/// The content type Open with lists applications for: `inode/directory`
/// for a folder, `application/octet-stream` when GIO could not tell.
fn content_type_of(entry: &Entry) -> String {
    if entry.is_dir {
        return FOLDER_CONTENT_TYPE.to_owned();
    }
    let content_type = entry.content_type.as_deref();
    content_type.unwrap_or(UNKNOWN_CONTENT_TYPE).to_owned()
}

/// What "Always" changes the default of for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DefaultTarget {
    /// The content type GIO knows the file's extension by.
    Type(String),
    /// An extension GIO does not know, lowercase.
    Extension(String),
}

/// The longest extension "Always" registers as a type of its own.
const MAX_EXTENSION: usize = 32;

/// What "Always" changes the default of for the file named `name`, of
/// `content_type`: what its extension names, as Windows changes the
/// default of one extension.
///
/// GIO keeps defaults by content type, not by extension. For an extension
/// GIO knows, from the name alone, that is its type, whatever the file
/// holds, so a `.jpg` sets the default of JPEG images. An extension GIO
/// does not know would leave the file `application/octet-stream`, the
/// type of every unknown file, or the type its contents suggest, such as
/// `text/plain`; it becomes a type of its own instead
/// ([`DefaultTarget::Extension`]). An extension GIO knows for several
/// types, such as `.ts`, keeps them, and the type GIO found for the file,
/// `content_type`, gets the default. A file without an extension has none,
/// as Windows offers it only Just once, and so has one that is not plain
/// ASCII letters, digits, `-`, `_` or `+`, which is never written into the
/// MIME database.
pub(crate) fn default_target(name: &str, content_type: &str) -> Option<DefaultTarget> {
    let dot = name.rfind('.').filter(|&dot| dot > 0 && dot + 1 < name.len())?;
    let extension = &name[dot + 1..];
    if !is_plain_extension(extension) {
        return None;
    }
    let (named, uncertain) = gio::content_type_guess(Some(name), None);
    if named == UNKNOWN_CONTENT_TYPE {
        return Some(DefaultTarget::Extension(extension.to_ascii_lowercase()));
    }
    if !uncertain {
        return Some(DefaultTarget::Type(named.to_string()));
    }
    // The extension names several types: the one GIO found for this file.
    (content_type != UNKNOWN_CONTENT_TYPE).then(|| DefaultTarget::Type(content_type.to_owned()))
}

/// Whether `extension` may name a type of its own: plain ASCII letters,
/// digits, `-`, `_` or `+`, and not too long.
fn is_plain_extension(extension: &str) -> bool {
    !extension.is_empty()
        && extension.len() <= MAX_EXTENSION
        && extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '+'))
}

/// The content type an extension GIO does not know is registered as:
/// `application/x-extension-xyz`, as GIO itself names one.
fn extension_type(extension: &str) -> String {
    format!("application/x-extension-{extension}")
}

/// Registers the extension `extension` as a type of its own, for this
/// user only: a package in `$XDG_DATA_HOME/mime/packages` and
/// `update-mime-database`, as shared-mime-info has users add types. Run
/// only when the user pressed Always or Set default. Returns the type.
fn register_extension(extension: &str) -> Result<String, OpenWithError> {
    let extension = extension.to_ascii_lowercase();
    if !is_plain_extension(&extension) {
        return Err(OpenWithError::DefaultNotChanged);
    }
    let content_type = extension_type(&extension);
    let mime = glib::user_data_dir().join("mime");
    let packages = mime.join("packages");
    let failed = |_| OpenWithError::DefaultNotChanged;
    std::fs::create_dir_all(&packages).map_err(failed)?;
    let upper = extension.to_ascii_uppercase();
    let package = [
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        format!("<!-- Added by OpenXplorer when Always was chosen for .{extension} files. -->"),
        r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">"#.to_owned(),
        format!(r#"  <mime-type type="{content_type}">"#),
        format!("    <comment>{upper} File</comment>"),
        format!(r#"    <glob pattern="*.{extension}"/>"#),
        "  </mime-type>".to_owned(),
        "</mime-info>".to_owned(),
        String::new(),
    ]
    .join("\n");
    let path = packages.join(format!("openxplorer-extension-{extension}.xml"));
    let written = path.with_extension("xml.new");
    std::fs::write(&written, package).map_err(failed)?;
    std::fs::rename(&written, &path).map_err(failed)?;
    let updated = std::process::Command::new("update-mime-database")
        .arg(&mime)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(failed)?;
    if !updated.success() {
        return Err(OpenWithError::DefaultNotChanged);
    }
    Ok(content_type)
}

/// Makes `app` the default of what `target` names, registering an
/// unknown extension first.
fn set_default(app: &gio::AppInfo, target: &DefaultTarget) -> Result<(), OpenWithError> {
    let content_type = match target {
        DefaultTarget::Type(content_type) => content_type.clone(),
        DefaultTarget::Extension(extension) => register_extension(extension)?,
    };
    app.set_as_default_for_type(&content_type)
        .map_err(|_| OpenWithError::DefaultNotChanged)
}

/// What decides how an application is offered for one item.
struct ChoiceFacts<'a> {
    default_id: Option<&'a str>,
    recommended_ids: &'a [String],
    has_local_path: bool,
}

impl ChoiceFacts<'_> {
    /// The choices among `candidates`, one per visible name: the default
    /// first, then the recommended ones, then by name.
    fn choices(&self, candidates: Vec<gio::AppInfo>) -> Vec<ApplicationChoice> {
        let unique = unique_applications(candidates, self.default_id);
        let mut choices: Vec<ApplicationChoice> = unique.iter().filter_map(|app| self.choice(app)).collect();
        choices.sort_by_key(|choice| {
            let name = choice.name.to_lowercase();
            (!choice.is_default, !choice.is_recommended, name)
        });
        choices
    }

    /// The choice for `app`, or `None` for one Open with never offers:
    /// the app itself, a hidden launcher, or one that takes neither files
    /// nor URIs.
    fn choice(&self, app: &gio::AppInfo) -> Option<ApplicationChoice> {
        let id = app.id()?.to_string();
        let offered = id != APP_ID && app.should_show() && (app.supports_files() || app.supports_uris());
        if !offered {
            return None;
        }
        Some(ApplicationChoice {
            is_default: self.default_id == Some(id.as_str()),
            is_recommended: self.recommended_ids.contains(&id),
            is_available: self.has_local_path || app.supports_uris(),
            name: app.display_name().to_string(),
            icon: ox_core::integration::ApplicationInfo::icon(app),
            id,
        })
    }
}

/// What to hand the chosen application (`prepare_launch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedLaunch {
    /// The item's local path, also for a mounted share, else its URI.
    pub(crate) target: LaunchTarget,
    /// The item's content type, for "Always".
    pub(crate) content_type: String,
    /// The item is a folder, whose default is never changed.
    pub(crate) is_folder: bool,
    /// What "Always" makes the application the default of.
    pub(crate) default_target: Option<DefaultTarget>,
}

/// The file the application receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchTarget {
    /// A local path.
    Path(PathBuf),
    /// A URI, for an application that reads URIs.
    Uri(String),
}

impl LaunchTarget {
    /// The target as a GIO file.
    pub(crate) fn to_file(&self) -> gio::File {
        match self {
            // The default VFS can translate a GVfs FUSE path back to smb://.
            Self::Path(path) => gio::Vfs::local().file_for_path(path),
            Self::Uri(uri) => gio::File::for_uri(uri),
        }
    }
}

/// Checks on a worker thread that `app_id` may still open `uri`, and what
/// to hand it (`prepare_launch`).
///
/// # Errors
///
/// [`OpenWithError::Unavailable`] when the application is not offered
/// for the item or cannot open it, and the errors of listing.
pub(crate) async fn prepare_launch(uri: String, app_id: String) -> Result<PreparedLaunch, OpenWithError> {
    let prepared = gio::spawn_blocking(move || {
        let cancel = Cancellation::new();
        let list = list_applications(&uri, ApplicationScope::AllInstalled, &cancel)?;
        let offered = list
            .choices
            .iter()
            .any(|choice| choice.id == app_id && choice.is_available);
        if !offered {
            return Err(OpenWithError::Unavailable);
        }
        let uri = normalise_item(&uri)?;
        let target = local_path(&uri).map_or(LaunchTarget::Uri(uri), LaunchTarget::Path);
        Ok(PreparedLaunch {
            target,
            content_type: list.content_type,
            is_folder: list.is_folder,
            default_target: list.default_target,
        })
    });
    prepared.await.map_err(|_| OpenWithError::Interrupted)?
}

/// The item at `uri` as a custom command gets it (OPEN-014): read again,
/// never a symbolic link, by its local path when it has one.
///
/// # Errors
///
/// As [`prepare_launch`], without the application checks.
pub(crate) async fn prepare_target(uri: String) -> Result<PreparedLaunch, OpenWithError> {
    let prepared = gio::spawn_blocking(move || {
        let cancel = Cancellation::new();
        let entry = inspect(&uri, Some(cancel.cancellable()))?;
        if entry.kind == EntryKind::Symlink {
            return Err(OpenWithError::Symlink);
        }
        let uri = normalise_item(&uri)?;
        let target = local_path(&uri).map_or(LaunchTarget::Uri(uri), LaunchTarget::Path);
        Ok(PreparedLaunch {
            target,
            content_type: content_type_of(&entry),
            is_folder: entry.is_dir,
            default_target: None,
        })
    });
    prepared.await.map_err(|_| OpenWithError::Interrupted)?
}

/// Whether the user pressed "Just once" or "Always".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultChoice {
    /// Leave the defaults alone: "Just once", and a double-click.
    Keep,
    /// "Always": make the application the default for the item's content
    /// type.
    MakeDefault,
}

/// Launches `app_id` on `prepared` with `launch_context`, which gives it
/// startup notification and focus (INT-023), and returns the warning to
/// show, if any (`launch_selected`). As in Windows 11, an application that
/// opened needs no message: it shows itself.
///
/// # Errors
///
/// [`OpenWithError::NotInstalled`] or [`OpenWithError::NotStarted`].
pub(crate) fn launch(
    app_id: &str,
    prepared: &PreparedLaunch,
    default: DefaultChoice,
    launch_context: &gio::AppLaunchContext,
) -> Result<Option<&'static str>, OpenWithError> {
    let app = installed_application(app_id).ok_or(OpenWithError::NotInstalled)?;
    app.launch(&[prepared.target.to_file()], Some(launch_context))
        .map_err(|_| OpenWithError::NotStarted)?;
    Ok(default_after_launch(&app, prepared, default))
}

/// Makes `app_id` the default of the type of the file `prepared`, without
/// opening it (Properties' Change...), and returns its name. What the
/// file's extension names gets the new default ([`default_target`]),
/// never a folder.
///
/// # Errors
///
/// [`OpenWithError::NotInstalled`], or
/// [`OpenWithError::DefaultNotChanged`] when the type may not get a new
/// default or the desktop refused it.
pub(crate) fn make_default(app_id: &str, prepared: &PreparedLaunch) -> Result<String, OpenWithError> {
    let app = installed_application(app_id).ok_or(OpenWithError::NotInstalled)?;
    let target = prepared
        .default_target
        .as_ref()
        .filter(|_| !prepared.is_folder)
        .ok_or(OpenWithError::DefaultNotChanged)?;
    set_default(&app, target)?;
    Ok(app.display_name().to_string())
}

/// Makes `app` the default when asked, and returns the warning when the
/// default asked for was not changed. Windows 11 says nothing when Open
/// with opens the item or Always changes the default, so neither does
/// this.
fn default_after_launch(
    app: &gio::AppInfo,
    prepared: &PreparedLaunch,
    default: DefaultChoice,
) -> Option<&'static str> {
    if default == DefaultChoice::Keep {
        return None;
    }
    // Safety rule "Open with never changes the file-manager default": a
    // folder's handler is changed only in Settings > Default apps. Always
    // was asked for and not done, so this one says so.
    if prepared.is_folder {
        return Some(ox_core::i18n::gettext_static(
            "Opened the folder. Its default file-manager association was not changed.",
        ));
    }
    // A file without an extension has nothing to give a default
    // (default_target); the dialog does not offer Always for it.
    let target = prepared.default_target.as_ref()?;
    set_default(app, target).err().map(|_| {
        ox_core::i18n::gettext_static("Opened the file, but the default application could not be changed.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(name: &str, is_default: bool, is_recommended: bool, is_available: bool) -> ApplicationChoice {
        ApplicationChoice {
            id: format!("{name}.desktop"),
            name: name.to_owned(),
            is_default,
            is_recommended,
            is_available,
            icon: None,
        }
    }

    /// Ported from the row labels of `openWithDialog` in
    /// `v2.0.0:desktop/ui/app.js`: an application that cannot open the
    /// item says why; the dialog's sections say why the others are offered.
    ///
    /// parity: OPEN-011
    #[test]
    fn an_application_that_cannot_open_the_item_says_why() {
        assert_eq!(choice("Viewer", true, true, true).note(), None);
        assert_eq!(
            choice("Player", false, true, false).note(),
            Some("Requires a local mount")
        );
        assert_eq!(choice("Editor", false, true, true).note(), None);
        assert_eq!(choice("Other", false, false, true).note(), None);
    }

    /// Choose an app on your PC takes an executable as a command line with
    /// its path quoted, and refuses other files and launchers that are not
    /// installed.
    ///
    /// parity: OPEN-014
    #[test]
    fn a_picked_program_file_is_a_command_or_an_installed_launcher() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().expect("a temporary folder");
        let program = folder.path().join("my viewer");
        std::fs::write(&program, "#!/bin/sh\n").expect("the folder is writable");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let expected = format!("'{}'", program.display());
        assert_eq!(program_file(&program), Ok(ProgramFile::Command(expected)));
        let document = folder.path().join("notes.txt");
        std::fs::write(&document, "text").expect("the folder is writable");
        assert!(program_file(&document).is_err(), "a document is not a program");
        let launcher = folder.path().join("org.openxplorer.NotInstalled.desktop");
        std::fs::write(&launcher, "[Desktop Entry]\n").expect("the folder is writable");
        assert!(program_file(&launcher).is_err(), "only installed launchers");
    }

    /// parity: OPEN-011
    #[test]
    fn the_default_is_chosen_first_when_it_can_open_the_item() {
        let list = |choices| ApplicationList {
            choices,
            content_type: "text/plain".to_owned(),
            is_folder: false,
            default_target: Some(DefaultTarget::Type("text/plain".to_owned())),
        };
        let with_default = list(vec![
            choice("Viewer", true, true, true),
            choice("Editor", false, true, true),
        ]);
        assert_eq!(
            with_default.preselected().map(|choice| choice.name.as_str()),
            Some("Viewer")
        );
        let default_needs_mount = list(vec![
            choice("Viewer", true, true, false),
            choice("Editor", false, true, true),
        ]);
        // As in Windows, nothing is chosen for the user but the default.
        assert_eq!(default_needs_mount.preselected(), None);
        let no_default = list(vec![choice("Editor", false, true, true)]);
        assert_eq!(no_default.preselected(), None);
        let nothing_opens = list(vec![choice("Viewer", true, true, false)]);
        assert_eq!(nothing_opens.preselected(), None);
    }

    /// A folder lists every installed application, and never offers the
    /// app itself.
    ///
    /// parity: OPEN-011
    #[test]
    fn a_folder_lists_installed_applications_but_never_openxplorer() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let uri = ox_core::location::file_uri(folder.path());
        let list = list_applications(&uri, ApplicationScope::Recommended, &Cancellation::new())
            .expect("a folder can be listed");
        assert!(list.is_folder);
        assert_eq!(list.content_type, FOLDER_CONTENT_TYPE);
        assert!(list.choices.iter().all(|choice| choice.id != APP_ID));
        assert!(
            list.choices.iter().all(|choice| choice.is_available),
            "a local folder has a path"
        );
    }

    /// "Always" changes nothing unless pressed, never a
    /// folder's handler, and makes the application the default for a
    /// file's content type. The last part writes `mimeapps.list`, so it
    /// runs only with a private configuration folder (native/tools/check.py).
    ///
    /// parity: OPEN-012
    #[test]
    fn always_use_this_app_sets_the_default_of_files_only() {
        let app =
            gio::AppInfo::create_from_commandline("true", Some("Test viewer"), gio::AppInfoCreateFlags::NONE)
                .expect("an application made from a command line");
        let prepared = |is_folder: bool| PreparedLaunch {
            target: LaunchTarget::Uri("file:///tmp/example".to_owned()),
            content_type: "application/x-openxplorer-test".to_owned(),
            is_folder,
            default_target: (!is_folder)
                .then(|| DefaultTarget::Type("application/x-openxplorer-test".to_owned())),
        };
        assert_eq!(
            default_after_launch(&app, &prepared(false), DefaultChoice::Keep),
            None
        );
        assert_eq!(
            default_after_launch(&app, &prepared(true), DefaultChoice::MakeDefault),
            Some("Opened the folder. Its default file-manager association was not changed.")
        );
        if !gtk::glib::user_config_dir().starts_with(std::env::temp_dir()) {
            return;
        }
        let message = default_after_launch(&app, &prepared(false), DefaultChoice::MakeDefault);
        assert_eq!(message, None, "a changed default needs no message");
        let default = gio::AppInfo::default_for_type("application/x-openxplorer-test", false);
        assert_eq!(default.and_then(|default| default.id()), app.id());
    }

    /// "Always" for an extension GIO does not know registers it as a type
    /// of its own, for this user only, then makes the app its default: the
    /// next file with that extension opens in it, and no other unknown
    /// file does. Nothing is written without Always, nor for a file
    /// without a target. Writes the user's MIME database, so it runs only
    /// with private XDG folders (native/tools/check.py).
    ///
    /// parity: OPEN-012
    #[gtk::test]
    fn always_registers_an_unknown_extension_as_a_type_of_its_own() {
        const EXTENSION: &str = "oxtestext";
        let data = glib::user_data_dir();
        let temp = std::env::temp_dir();
        assert!(
            data.starts_with(&temp) && glib::user_config_dir().starts_with(&temp),
            "private folders"
        );
        let app =
            gio::AppInfo::create_from_commandline("true", Some("Test viewer"), gio::AppInfoCreateFlags::NONE)
                .expect("an application made from a command line");
        let prepared = |default_target| PreparedLaunch {
            target: LaunchTarget::Uri("file:///tmp/scene.oxtestext".to_owned()),
            content_type: UNKNOWN_CONTENT_TYPE.to_owned(),
            is_folder: false,
            default_target,
        };
        let package = data.join(format!("mime/packages/openxplorer-extension-{EXTENSION}.xml"));
        let target = Some(DefaultTarget::Extension(EXTENSION.to_owned()));

        default_after_launch(&app, &prepared(target.clone()), DefaultChoice::Keep);
        default_after_launch(&app, &prepared(None), DefaultChoice::MakeDefault);
        assert!(!package.exists(), "nothing written without Always");

        let message = default_after_launch(&app, &prepared(target), DefaultChoice::MakeDefault);

        assert_eq!(message, None, "a changed default needs no message");
        let written = std::fs::read_to_string(&package).expect("the type is registered");
        assert!(written.contains("<glob pattern=\"*.oxtestext\"/>"), "{written}");
        let own_type = "application/x-extension-oxtestext";
        crate::test_support::harness::wait_until("GIO to know the extension", || {
            gio::content_type_guess(Some("Scene.OXTESTEXT"), None).0 == own_type
        });
        let default = gio::AppInfo::default_for_type(own_type, false).and_then(|default| default.id());
        assert_eq!(default, app.id());
        let unknown =
            gio::AppInfo::default_for_type(UNKNOWN_CONTENT_TYPE, false).and_then(|default| default.id());
        assert_ne!(unknown, app.id(), "other unknown files are left alone");

        gio::AppInfo::reset_type_associations(own_type);
        std::fs::remove_file(&package).expect("the test type is removed");
        let _ = std::process::Command::new("update-mime-database")
            .arg(data.join("mime"))
            .status();
    }

    /// A launcher in a folder inside an `applications` folder is chosen by
    /// its desktop ID, which names that folder.
    ///
    /// parity: OPEN-014
    #[gtk::test]
    fn a_picked_launcher_in_a_vendor_folder_is_found_by_its_desktop_id() {
        const ID: &str = "openxplorer-vendor-test-viewer.desktop";
        let data = gtk::glib::user_data_dir();
        assert!(data.starts_with(std::env::temp_dir()), "a private data folder");
        let folder = data.join("applications/openxplorer-vendor-test");
        std::fs::create_dir_all(&folder).expect("the data folder is writable");
        let launcher = folder.join("viewer.desktop");
        let entry = "[Desktop Entry]\nType=Application\nName=Vendor viewer\nExec=true %F\n";
        std::fs::write(&launcher, entry).expect("the data folder is writable");
        crate::test_support::harness::wait_until("GIO to list the viewer", || {
            installed_application(ID).is_some()
        });

        assert_eq!(program_file(&launcher), Ok(ProgramFile::Installed(ID.to_owned())));

        std::fs::remove_file(&launcher).expect("the test entry is removed");
    }

    /// The menu offers the installed applications of a file's type up to
    /// its limit, the file's default first, as Windows 11's Open with
    /// lists it.
    ///
    /// parity: OPEN-013
    #[gtk::test]
    fn the_menu_offers_other_applications_up_to_its_limit() {
        const MENU_TYPE: &str = "application/x-openxplorer-menu-test";
        let data = gtk::glib::user_data_dir();
        let config = gtk::glib::user_config_dir();
        let temp = std::env::temp_dir();
        assert!(
            data.starts_with(&temp) && config.starts_with(&temp),
            "private folders"
        );
        let folder = data.join("applications");
        std::fs::create_dir_all(&folder).expect("the data folder is writable");
        let names = [
            ("org.openxplorer.MenuA.desktop", "Menu viewer A"),
            ("org.openxplorer.MenuB.desktop", "Menu viewer B"),
            ("org.openxplorer.MenuC.desktop", "Menu viewer C"),
        ];
        for (id, name) in names {
            let entry = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=true %F\nMimeType={MENU_TYPE};\n"
            );
            std::fs::write(folder.join(id), entry).expect("the data folder is writable");
        }
        crate::test_support::harness::wait_until("GIO to list the viewers", || {
            names.iter().all(|(id, _)| installed_application(id).is_some())
        });
        // GIO lists an application for a type that shared-mime-info does
        // not know only once the user associates them.
        for (id, _) in names {
            let viewer = installed_application(id).expect("installed");
            viewer
                .add_supports_type(MENU_TYPE)
                .expect("the private config folder is writable");
        }
        let viewer_a = installed_application(names[0].0).expect("installed");
        viewer_a
            .set_as_default_for_type(MENU_TYPE)
            .expect("the private config folder is writable");
        let offered = |limit| -> Vec<String> {
            menu_applications("file:///tmp/example", Some(MENU_TYPE), false, limit)
                .into_iter()
                .map(|choice| choice.id)
                .collect()
        };

        // The default comes first, as in Windows 11's Open with.
        assert_eq!(offered(3), [names[0].0, names[1].0, names[2].0]);
        assert_eq!(offered(2), [names[0].0, names[1].0]);

        gio::AppInfo::reset_type_associations(MENU_TYPE);
        for (id, _) in names {
            std::fs::remove_file(folder.join(id)).expect("the test entry is removed");
        }
    }
}
