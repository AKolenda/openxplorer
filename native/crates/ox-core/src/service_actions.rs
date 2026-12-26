// SPDX-License-Identifier: AGPL-3.0-only
//! Opt-in KDE `ServiceMenus` and Nautilus scripts. Definitions are data until
//! explicitly enabled. File names become argv values, never shell source.
//! Reference: <https://develop.kde.org/docs/apps/dolphin/service-menus/>
mod command;
pub use command::Command;
use gio::prelude::*;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 64 * 1024;
const GROUP: &str = "Desktop Entry";

/// One installed action. Its identity changes whenever its definition changes.
#[derive(Debug, Clone)]
pub struct ServiceAction {
    /// Persistent opt-in key; the file and its content digest, not its label.
    pub id: String,
    /// Name in the item menu, including the installer's submenu prefix.
    pub name: String,
    /// Leaf label shown inside the submenu tree.
    pub label: String,
    /// Submenu path segments, from the root to the action's group.
    pub menu_path: Vec<String>,
    /// Whether the root submenu is offered directly in the item menu.
    pub top_level: bool,
    /// The installed definition the user can inspect before enabling.
    pub path: PathBuf,
    exec: Option<String>,
    mime_types: Vec<String>,
    protocols: Vec<String>,
    minimum: usize,
    maximum: usize,
}

impl ServiceAction {
    /// Whether every selected item's MIME type and URI matches this action.
    pub fn accepts(&self, selection: &[(String, String)]) -> bool {
        let count = selection.len();
        count >= self.minimum
            && count <= self.maximum
            && selection.iter().all(|(uri, mime)| {
                let scheme = gio::File::for_uri(uri)
                    .uri_scheme()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                (self.protocols.is_empty() || self.protocols.contains(&scheme))
                    && (self.mime_types.is_empty()
                        || self.mime_types.iter().any(|wanted| {
                            wanted == "all/all"
                                || wanted == mime
                                || (wanted == "all/allfiles" && mime != "inode/directory")
                                || wanted
                                    .strip_suffix('*')
                                    .is_some_and(|prefix| mime.starts_with(prefix))
                                || gio::content_type_is_a(mime, wanted)
                        }))
            })
    }

    /// Expands safe standalone field codes, returning argv and script environment.
    ///
    /// # Errors
    /// Unsupported field codes, embedded substitutions or non-local script inputs.
    pub fn command(&self, uris: &[String], folder: &str) -> Result<Command, String> {
        command::build(self, uris, folder)
    }
}

/// Reads installed definitions on a worker. No directory is created or executed.
pub async fn discover() -> Vec<ServiceAction> {
    let home = glib::user_data_dir();
    let mut data = vec![home.clone()];
    data.extend(glib::system_data_dirs());
    gio::spawn_blocking(move || discover_in(&data, &home.join("nautilus/scripts")))
        .await
        .unwrap_or_default()
}

/// Which items an action added in `OpenXplorer` is offered for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliesTo {
    /// Files and folders.
    Everything,
    /// Files only.
    Files,
    /// Folders only.
    Folders,
}

impl AppliesTo {
    /// The service menu's `MimeType` for these items.
    fn mime_types(self) -> &'static str {
        match self {
            AppliesTo::Everything => "all/all;",
            AppliesTo::Files => "all/allfiles;",
            AppliesTo::Folders => "inode/directory;",
        }
    }
}

/// Saves a new action named `name` that runs `command` as a KDE service
/// menu in the user's own `kio/servicemenus` folder, and returns it as
/// discovery finds it. The command is checked as
/// installed ones are; nothing is overwritten, and it still has to be
/// enabled.
///
/// # Errors
/// An empty name, a command the service menus refuse, a program that is
/// not installed, or a folder or file that cannot be written.
pub async fn create(name: &str, command: &str, applies_to: AppliesTo) -> Result<ServiceAction, String> {
    let folder = glib::user_data_dir().join("kio/servicemenus");
    let (name, command) = (name.to_owned(), command.to_owned());
    gio::spawn_blocking(move || create_in(&folder, &name, &command, applies_to))
        .await
        .unwrap_or_else(|_| Err(crate::i18n::gettext("The action could not be saved.")))
}

fn create_in(
    folder: &Path,
    name: &str,
    command: &str,
    applies_to: AppliesTo,
) -> Result<ServiceAction, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['\n', '\r']) {
        return Err(crate::i18n::gettext("Type a name for the action."));
    }
    let command = command.trim();
    let words = command::validate(command)?;
    // An absolute path, or a name found on PATH saved as its absolute path:
    // a relative one would be checked here but run from the folder browsed.
    let program = PathBuf::from(&words[0]);
    let resolved = if program.is_absolute() {
        Some(program.clone())
    } else if program.components().count() == 1 {
        glib::find_program_in_path(&program)
    } else {
        None
    };
    let resolved = resolved.filter(|path| {
        path.is_absolute()
            && fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    });
    let Some(resolved) = resolved else {
        return Err(crate::i18n::format_message(
            "The program {program} is not installed.",
            &[("program", &program.display().to_string())],
        ));
    };
    let exec: Option<Vec<String>> = std::iter::once(resolved.as_os_str())
        .chain(words[1..].iter().map(std::ffi::OsString::as_os_str))
        .map(exec_word)
        .collect();
    let Some(exec) = exec else {
        return Err(crate::i18n::gettext("The action could not be saved."));
    };
    let exec = exec.join(" ");
    // The full path can bring characters the check refuses, such as `%`.
    command::validate(&exec)?;
    let key = glib::KeyFile::new();
    key.set_string(GROUP, "Type", "Service");
    key.set_string(GROUP, "MimeType", applies_to.mime_types());
    key.set_string(GROUP, "Actions", "run;");
    key.set_string("Desktop Action run", "Name", name);
    key.set_string("Desktop Action run", "Exec", &exec);
    let data = key.to_data();
    if data.len() > usize::try_from(MAX_BYTES).unwrap_or(usize::MAX) {
        return Err(crate::i18n::gettext("The action could not be saved."));
    }
    let failed = |error: std::io::Error| {
        crate::i18n::format_message(
            "The action could not be saved: {error}",
            &[("error", &error.to_string())],
        )
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(folder)
        .map_err(failed)?;
    let stem = file_stem(name);
    for number in 1..=99 {
        let path = folder.join(if number == 1 {
            format!("openxplorer-{stem}.desktop")
        } else {
            format!("openxplorer-{stem}-{number}.desktop")
        });
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(failed(error)),
        };
        if let Err(error) = file.write_all(data.as_bytes()) {
            let _ = fs::remove_file(&path);
            return Err(failed(error));
        }
        drop(file);
        let action = desktop_actions(&path).into_iter().next();
        if action.is_none() {
            let _ = fs::remove_file(&path);
        }
        return action.ok_or_else(|| crate::i18n::gettext("The action could not be saved."));
    }
    Err(crate::i18n::gettext("The action could not be saved."))
}

/// `word` as an `Exec` argument: field codes and plain words as they are,
/// as the desktop entry specification wants field codes, anything else
/// quoted.
fn exec_word(word: &std::ffi::OsStr) -> Option<String> {
    let text = word.to_str()?;
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "%_-./=:,+@".contains(c));
    if plain {
        Some(text.to_owned())
    } else {
        glib::shell_quote(word).into_string().ok()
    }
}

/// A file name part for `name`: its letters and digits in lower case,
/// with dashes between words.
fn file_stem(name: &str) -> String {
    let mut stem = String::new();
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            stem.push(character);
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem: String = stem.trim_end_matches('-').chars().take(40).collect();
    if stem.is_empty() {
        "action".to_owned()
    } else {
        stem
    }
}

fn discover_in(data: &[PathBuf], scripts: &Path) -> Vec<ServiceAction> {
    let mut actions = Vec::new();
    let mut remaining = MAX_FILES;
    for root in data {
        for relative in ["kio/servicemenus", "kservices5/ServiceMenus"] {
            for path in files(&root.join(relative), 0, &mut remaining) {
                if path.extension().is_some_and(|extension| extension == "desktop") {
                    actions.extend(desktop_actions(&path));
                }
            }
        }
    }
    for path in files(scripts, 3, &mut remaining) {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
            if let Some(id) = definition(&path).and_then(|bytes| identity(&path, &bytes)) {
                let name = path.strip_prefix(scripts).unwrap_or(&path).display().to_string();
                actions.push(ServiceAction {
                    id,
                    name: name.clone(),
                    label: name,
                    menu_path: Vec::new(),
                    top_level: false,
                    path,
                    exec: None,
                    mime_types: Vec::new(),
                    protocols: vec!["file".into()],
                    minimum: 1,
                    maximum: MAX_FILES,
                });
            }
        }
    }
    actions.truncate(MAX_FILES);
    actions
}

fn files(folder: &Path, depth: usize, remaining: &mut usize) -> Vec<PathBuf> {
    let mut result = Vec::new();
    if !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return result;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return result;
    };
    for entry in entries.flatten() {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() && depth > 0 {
            result.extend(files(&path, depth - 1, remaining));
        }
        if metadata.is_file() && metadata.len() <= MAX_BYTES && metadata.permissions().mode() & 0o022 == 0 {
            result.push(path);
        }
    }
    result.sort();
    result
}

fn definition(path: &Path) -> Option<Vec<u8>> {
    let flags = i32::try_from(rustix::fs::OFlags::NOFOLLOW.bits()).ok()?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES || metadata.permissions().mode() & 0o022 != 0 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= usize::try_from(MAX_BYTES).ok()?).then_some(bytes)
}

fn identity(path: &Path, bytes: &[u8]) -> Option<String> {
    let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes)?;
    Some(format!("{}#{digest}", path.display()))
}

fn list(key: &glib::KeyFile, field: &str) -> Vec<String> {
    key.string(GROUP, field)
        .map(|value| {
            value
                .split(';')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the file at `path` as a service menu, then builds each action's
/// command for `uris`, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_service_menu(path: &Path, uris: &[String]) {
    for action in desktop_actions(path) {
        let selection: Vec<(String, String)> = uris
            .iter()
            .map(|uri| (uri.clone(), "text/plain".to_owned()))
            .collect();
        let _ = action.accepts(&selection);
        let _ = action.command(uris, "/home/alex/Documents");
    }
}

fn desktop_actions(path: &Path) -> Vec<ServiceAction> {
    let Some(bytes) = definition(path) else {
        return Vec::new();
    };
    let Ok(data) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    let Some(id) = identity(path, &bytes) else {
        return Vec::new();
    };
    let key = glib::KeyFile::new();
    if key.load_from_data(data, glib::KeyFileFlags::NONE).is_err()
        || key.boolean(GROUP, "Hidden").unwrap_or(false)
    {
        return Vec::new();
    }
    if !key.string(GROUP, "Type").is_ok_and(|kind| kind == "Service") {
        return Vec::new();
    }
    if let Ok(program) = key.string(GROUP, "TryExec") {
        if glib::find_program_in_path(program.as_str()).is_none() {
            return Vec::new();
        }
    }
    // Terminal activation and KDE's dynamic visibility code need KDE itself.
    if key.boolean(GROUP, "Terminal").unwrap_or(false)
        || key.has_key(GROUP, "X-KDE-ShowIfRunning").unwrap_or(false)
    {
        return Vec::new();
    }
    let mime_types = list(&key, "MimeType");
    if mime_types.is_empty() {
        return Vec::new();
    }
    let protocols = list(&key, "X-KDE-Protocols");
    let minimum = key
        .uint64(GROUP, "X-KDE-MinNumberOfUrls")
        .ok()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(1);
    let maximum = key
        .uint64(GROUP, "X-KDE-MaxNumberOfUrls")
        .ok()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(MAX_FILES);
    let prefix = key
        .locale_string(GROUP, "X-KDE-Submenu", None)
        .unwrap_or_default();
    let root_path = split_menu_path(&prefix);
    let top_level = key
        .string(GROUP, "X-KDE-Priority")
        .is_ok_and(|priority| priority == "TopLevel");
    list(&key, "Actions")
        .into_iter()
        .filter_map(|action| {
            let group = format!("Desktop Action {action}");
            let label = key.locale_string(&group, "Name", None).ok()?.to_string();
            let exec = key.string(&group, "Exec").ok()?.to_string();
            let words = command::validate(&exec).ok()?;
            let maximum = if words.iter().any(|word| word == "%f" || word == "%u") {
                maximum.min(1)
            } else {
                maximum
            };
            let mut menu_path = root_path.clone();
            if let Ok(submenu) = key.locale_string(&group, "X-OpenXplorer-Submenu", None) {
                menu_path.extend(split_menu_path(&submenu));
            }
            let name = if menu_path.is_empty() {
                label.clone()
            } else {
                format!("{} / {label}", menu_path.join(" / "))
            };
            Some(ServiceAction {
                id: format!("{id}:{action}"),
                name,
                label,
                menu_path,
                top_level,
                path: path.into(),
                exec: Some(exec),
                mime_types: mime_types.clone(),
                protocols: protocols.clone(),
                minimum,
                maximum,
            })
        })
        .collect()
}

fn split_menu_path(path: &str) -> Vec<String> {
    path.split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    /// parity: CMD-024
    #[test]
    fn installed_actions_are_filtered_and_changed_definitions_lose_their_opt_in_identity() {
        let temp = tempfile::tempdir().unwrap();
        let services = temp.path().join("kio/servicemenus");
        fs::create_dir_all(&services).unwrap();
        let path = services.join("test.desktop");
        let definition = "[Desktop Entry]\nType=Service\nMimeType=text/plain;\nActions=view;\n[Desktop Action view]\nName=View safely\nExec=/usr/bin/cat %F\n";
        fs::write(&path, definition).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let actions = discover_in(&[temp.path().into()], &temp.path().join("scripts"));
        assert_eq!(actions.len(), 1);
        assert!(actions[0].accepts(&[("file:///tmp/notes".into(), "text/plain".into())]));
        assert!(!actions[0].accepts(&[("file:///tmp/folder".into(), "inode/directory".into())]));
        let argv = actions[0]
            .command(&["file:///tmp/%24%28touch%20oops%29".into()], "file:///tmp")
            .unwrap()
            .argv;
        assert_eq!(argv[1], "/tmp/$(touch oops)");
        fs::write(path, definition.replace("View safely", "Changed")).unwrap();
        assert_ne!(
            actions[0].id,
            discover_in(&[temp.path().into()], &temp.path().join("scripts"))[0].id
        );
    }
    /// parity: CMD-024
    #[test]
    fn an_added_action_is_saved_as_a_service_menu_and_found_again() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("kio/servicemenus");
        let action = create_in(&folder, " Count lines ", "wc -l %F", AppliesTo::Files).unwrap();
        assert_eq!(action.name, "Count lines");
        assert_eq!(action.path, folder.join("openxplorer-count-lines.desktop"));
        let mode = fs::metadata(&action.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o022, 0, "only the user can change it");
        assert!(action.accepts(&[("file:///tmp/notes".into(), "text/plain".into())]));
        assert!(!action.accepts(&[("file:///tmp/folder".into(), "inode/directory".into())]));
        let found = discover_in(&[temp.path().into()], &temp.path().join("scripts"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, action.id);
        let argv = found[0]
            .command(
                &["file:///tmp/a%20b".into(), "file:///tmp/%24%28c%29".into()],
                "file:///tmp",
            )
            .unwrap()
            .argv;
        assert_eq!(argv[1..], ["-l", "/tmp/a b", "/tmp/$(c)"]);
        assert!(
            Path::new(&argv[0]).is_absolute(),
            "the program is saved by its full path"
        );
        let saved = fs::read_to_string(&action.path).unwrap();
        assert!(saved.contains(" -l %F\n"), "field codes are not quoted: {saved}");

        let second = create_in(&folder, "Count lines", "wc -l %F", AppliesTo::Folders).unwrap();
        assert_eq!(second.path, folder.join("openxplorer-count-lines-2.desktop"));
        assert!(second.accepts(&[("file:///tmp/folder".into(), "inode/directory".into())]));
        assert!(!second.accepts(&[("file:///tmp/notes".into(), "text/plain".into())]));
        let found = discover_in(&[temp.path().into()], &temp.path().join("scripts"));
        assert!(
            found.iter().any(|found| found.id == action.id),
            "the first is kept"
        );
        assert!(found.iter().any(|found| found.id == second.id));
    }

    #[test]
    fn an_added_action_refuses_what_installed_ones_refuse() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("kio/servicemenus");
        assert!(create_in(&folder, "", "wc %F", AppliesTo::Everything).is_err());
        assert!(create_in(&folder, "Shell", "sh -c 'wc %f'", AppliesTo::Everything).is_err());
        assert!(create_in(&folder, "Embedded", "wc --files=%f", AppliesTo::Everything).is_err());
        assert!(create_in(&folder, "Relative", "bin/wc %F", AppliesTo::Everything).is_err());
        assert!(create_in(
            &folder,
            "Missing",
            "no-such-program-here %F",
            AppliesTo::Everything
        )
        .is_err());
        assert!(!folder.exists() || fs::read_dir(&folder).unwrap().next().is_none());
    }

    #[test]
    fn nautilus_scripts_receive_separate_paths_and_expected_environment() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("Inspect files");
        fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let actions = discover_in(&[], temp.path());
        assert_eq!(actions.len(), 1);
        let command = actions[0]
            .command(
                &[
                    "file:///tmp/one%20file".into(),
                    "file:///tmp/%24%28example%29".into(),
                ],
                "file:///tmp",
            )
            .unwrap();
        assert_eq!(command.argv[1..], ["/tmp/one file", "/tmp/$(example)"]);
        assert!(command.environment.contains(&(
            "NAUTILUS_SCRIPT_SELECTED_FILE_PATHS".into(),
            "/tmp/one file\n/tmp/$(example)\n".into()
        )));
        assert!(actions[0]
            .command(&["smb://server/share/file".into()], "file:///tmp")
            .is_err());
    }
}
