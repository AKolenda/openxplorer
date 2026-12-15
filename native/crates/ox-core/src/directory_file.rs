// SPDX-License-Identifier: AGPL-3.0-only
//! A folder's `.directory` file, where KDE's Dolphin keeps the folder's
//! own settings, its icon among them (`[Desktop Entry]`, `Icon=`, an icon
//! theme's name such as `folder-print` or a picture's absolute path).
//!
//! With "Keep custom folder icons in the folder" on, the app shows the
//! icon a folder's `.directory` names and writes the icon chosen in its
//! Properties there too, so the icon travels with the folder and Dolphin
//! shows the same one. The file keeps everything else it holds (Dolphin
//! stores the folder's view there as well): only the `Icon` key of the
//! `[Desktop Entry]` group changes, and a file with nothing left once the
//! icon is taken away is removed.
//!
//! The file is opened by name inside the folder, never through a
//! symbolic link (`O_NOFOLLOW`) and never blocking on a FIFO
//! (`O_NONBLOCK`), and must be a regular file of at most [`MAX_BYTES`].
//! A change is written to a new file beside it, then renamed over it.

use std::io::{self, Read, Write};
use std::path::Path;

use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Mode, OFlags, CWD};

/// The name of the file in the folder.
pub const FILE_NAME: &str = ".directory";
/// The largest `.directory` read; Dolphin's are a few hundred bytes.
pub const MAX_BYTES: u64 = 64 * 1024;
/// The group the icon belongs to.
const GROUP: &str = "Desktop Entry";
/// The key of the icon.
const ICON_KEY: &str = "Icon";
/// The prefix of the new file a change is written to.
const TEMPORARY_PREFIX: &str = ".directory.openxplorer-";

/// What a `.directory` was when it was read, to tell whether it changed
/// since: its inode, size and modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    inode: u64,
    size: u64,
    modified: (i128, i128),
}

/// The icon a folder's `.directory` names, as read by [`read_icon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadIcon {
    /// The folder has no `.directory`, or one that cannot be read.
    Missing,
    /// The file is the one stamped `Stamp` the caller already knows.
    Unchanged,
    /// The file as it is now, and the icon it names, if any.
    Read(Stamp, Option<String>),
}

/// The value of `Icon` in the `[Desktop Entry]` group of `text`, the
/// contents of a `.directory`, with its escapes undone; `None` when it
/// has none or an empty one. The last one wins, as in `KConfig`.
pub fn icon_of(text: &str) -> Option<String> {
    let mut group = None;
    let mut icon = None;
    for line in text.lines() {
        match parse_line(line) {
            Line::Group(name) => group = Some(name),
            Line::Entry(key, value) if group == Some(GROUP) && key == ICON_KEY => {
                icon = Some(unescape(value));
            }
            _ => {}
        }
    }
    icon.filter(|icon| !icon.is_empty())
}

/// `text`, the contents of a `.directory` (empty for none), with the icon
/// set to `icon`, or taken away for `None`. Every other line stays as it
/// was. `None` back means nothing would be left in the file but blank
/// lines and empty groups, so it should go.
pub fn with_icon(text: &str, icon: Option<&str>) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut in_group = false;
    // Whether the lines read are those of the first `[Desktop Entry]`
    // group, and where the icon goes: after its last line not blank.
    let mut in_first_group = false;
    let mut insert_at = None;
    let mut written = false;
    for line in text.lines() {
        match parse_line(line) {
            Line::Group(name) => {
                in_group = name == GROUP;
                in_first_group = in_group && insert_at.is_none();
                lines.push(line.to_owned());
                if in_first_group {
                    insert_at = Some(lines.len());
                }
                continue;
            }
            Line::Entry(ICON_KEY, _) if in_group => {
                // The first `Icon` line takes the new value; any other is
                // dropped, so the file names one icon.
                if let Some(icon) = icon.filter(|_| !written) {
                    lines.push(format!("{ICON_KEY}={}", escape(icon)));
                    written = true;
                }
                continue;
            }
            _ => lines.push(line.to_owned()),
        }
        if in_first_group && !line.trim().is_empty() {
            insert_at = Some(lines.len());
        }
    }
    if let Some(icon) = icon.filter(|_| !written) {
        let entry = format!("{ICON_KEY}={}", escape(icon));
        if let Some(at) = insert_at {
            lines.insert(at, entry);
        } else {
            // A new group, first in the file, as Dolphin writes it.
            let mut head = vec![format!("[{GROUP}]"), entry];
            if !lines.is_empty() {
                head.push(String::new());
            }
            head.append(&mut lines);
            lines = head;
        }
    }
    let lines = without_empty_group(&lines);
    let has_content = lines.iter().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !is_group(trimmed)
    });
    has_content.then(|| {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    })
}

/// `lines` without a `[Desktop Entry]` header that heads no lines any
/// more, as after its icon was taken away, nor the blank lines below it.
fn without_empty_group(lines: &[String]) -> Vec<String> {
    let mut kept = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        let line = &lines[index];
        if matches!(parse_line(line), Line::Group(GROUP)) {
            let end = lines[index + 1..]
                .iter()
                .position(|line| is_group(line))
                .map_or(lines.len(), |offset| index + 1 + offset);
            if lines[index + 1..end].iter().all(|line| line.trim().is_empty()) {
                index = end;
                continue;
            }
        }
        kept.push(line.clone());
        index += 1;
    }
    kept
}

/// One line of a `.directory`.
enum Line<'a> {
    /// `[name]`.
    Group(&'a str),
    /// `key=value`, both without the spaces around `=`.
    Entry(&'a str, &'a str),
    /// A blank line, a comment or anything else.
    Other,
}

fn parse_line(line: &str) -> Line<'_> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') || trimmed.is_empty() {
        return Line::Other;
    }
    if let Some(name) = trimmed.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return Line::Group(name);
    }
    match trimmed.split_once('=') {
        Some((key, value)) => Line::Entry(key.trim_end(), value.trim_start()),
        None => Line::Other,
    }
}

fn is_group(line: &str) -> bool {
    matches!(parse_line(line), Line::Group(_))
}

/// `value` with the escapes of the desktop entry format undone: `\s`,
/// `\n`, `\t`, `\r` and `\\`. Any other escape is kept as written.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        match chars.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') | None => text.push('\\'),
            Some(other) => {
                text.push('\\');
                text.push(other);
            }
        }
    }
    text
}

/// `value` escaped for the desktop entry format, so that a backslash, a
/// line break or a leading or trailing space reads back as written.
fn escape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let last = value.chars().count().saturating_sub(1);
    for (index, character) in value.chars().enumerate() {
        match character {
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\t' => text.push_str("\\t"),
            '\r' => text.push_str("\\r"),
            ' ' if index == 0 || index == last => text.push_str("\\s"),
            other => text.push(other),
        }
    }
    text
}

/// Opens the folder at `folder` to work inside it; with `NOFOLLOW`, a
/// folder that is a symbolic link is refused.
fn open_folder(folder: &Path, flags: OFlags) -> io::Result<OwnedFd> {
    Ok(fs::openat(
        CWD,
        folder,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | flags,
        Mode::empty(),
    )?)
}

/// Opens `.directory` in `folder` for reading, never through a link nor
/// blocking on a FIFO, and checks that it is a regular file of at most
/// [`MAX_BYTES`]; `None` when it is not there.
fn open_existing(folder: &OwnedFd) -> io::Result<Option<(std::fs::File, Stamp)>> {
    let opened = fs::openat(
        folder,
        FILE_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    );
    let file = match opened {
        Ok(file) => file,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let status = fs::fstat(&file)?;
    if fs::FileType::from_raw_mode(status.st_mode) != fs::FileType::RegularFile {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a regular file"));
    }
    let size = u64::try_from(status.st_size).unwrap_or(u64::MAX);
    if size > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
    }
    let stamp = Stamp {
        inode: status.st_ino,
        size,
        modified: (i128::from(status.st_mtime), i128::from(status.st_mtime_nsec)),
    };
    Ok(Some((std::fs::File::from(file), stamp)))
}

/// Reads all of `file`, at most [`MAX_BYTES`], as text.
fn read_text(file: std::fs::File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The icon the `.directory` of the folder at `folder` names. With the
/// `known` stamp of an earlier read, a file that has not changed since is
/// not read again ([`ReadIcon::Unchanged`]). A file that cannot be read,
/// a link or one too large counts as [`ReadIcon::Missing`].
pub fn read_icon(folder: &Path, known: Option<Stamp>) -> ReadIcon {
    let Ok(Some((file, stamp))) =
        open_folder(folder, OFlags::empty()).and_then(|folder| open_existing(&folder))
    else {
        return ReadIcon::Missing;
    };
    if known == Some(stamp) {
        return ReadIcon::Unchanged;
    }
    match read_text(file) {
        Ok(text) => ReadIcon::Read(stamp, icon_of(&text)),
        Err(_) => ReadIcon::Missing,
    }
}

/// Sets the icon in the `.directory` of the folder at `folder` to `icon`,
/// or takes it away for `None`, keeping everything else the file holds.
/// The change is written to a new file in the folder, then renamed over
/// the old one; a file left empty is removed, and with no file and no
/// icon nothing is written.
///
/// # Errors
///
/// When the folder cannot be written or is a link, or its `.directory`
/// is a link, not a regular file, too large or not text: it is then left
/// as it was.
pub fn write_icon(folder: &Path, icon: Option<&str>) -> io::Result<()> {
    // Never written through a link, the folder's included.
    let folder = open_folder(folder, OFlags::NOFOLLOW)?;
    let existing = open_existing(&folder)?;
    let (text, mode) = match existing {
        Some((file, _)) => {
            let mode = fs::fstat(&file)?.st_mode & 0o7777;
            (read_text(file)?, Some(mode))
        }
        None if icon.is_none() => return Ok(()),
        None => (String::new(), None),
    };
    let Some(new_text) = with_icon(&text, icon) else {
        return match fs::unlinkat(&folder, FILE_NAME, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        };
    };
    if new_text == text {
        return Ok(());
    }
    let temporary = format!("{TEMPORARY_PREFIX}{}", crate::random::random_hex(8)?);
    let created = fs::openat(
        &folder,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )?;
    let written = (|| -> io::Result<()> {
        if let Some(mode) = mode {
            fs::fchmod(&created, Mode::from_raw_mode(mode))?;
        }
        let mut file = std::fs::File::from(created);
        file.write_all(new_text.as_bytes())?;
        file.sync_all()?;
        fs::renameat(&folder, temporary.as_str(), &folder, FILE_NAME)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::unlinkat(&folder, temporary.as_str(), AtFlags::empty());
    }
    written
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const DOLPHIN: &str = "[Dolphin]\nTimestamp=2026,3,1,10,0,0.5\nVersion=4\nViewMode=1\n\n\
                           [Settings]\nHiddenFilesShown=true\n";

    #[test]
    fn the_icon_is_read_from_the_desktop_entry_group() {
        let text = "[Dolphin]\nIcon=not-this\n\n[Desktop Entry]\nIcon = folder-print\nName=Prints\n";
        assert_eq!(icon_of(text).as_deref(), Some("folder-print"));
        assert_eq!(
            icon_of("[Desktop Entry]\nIcon=/srv/demo/Pictures/star\\s1.png\n").as_deref(),
            Some("/srv/demo/Pictures/star 1.png")
        );
        assert_eq!(icon_of("[Desktop Entry]\nIcon=\n"), None);
        assert_eq!(icon_of("[Desktop Entry]\nIcon[de]=ordner\n"), None);
        assert_eq!(icon_of(DOLPHIN), None);
        assert_eq!(icon_of("# Icon=folder\n[Desktop Entry]\n#Icon=folder\n"), None);
    }

    #[test]
    fn setting_the_icon_keeps_every_other_key_and_group() {
        let text = format!("{DOLPHIN}\n[Desktop Entry]\nName=Prints\nIcon=folder\n# kept\n");
        let changed = with_icon(&text, Some("folder-print")).expect("content");
        assert_eq!(
            changed,
            format!("{DOLPHIN}\n[Desktop Entry]\nName=Prints\nIcon=folder-print\n# kept\n")
        );
        assert_eq!(icon_of(&changed).as_deref(), Some("folder-print"));
    }

    #[test]
    fn an_icon_joins_an_existing_desktop_entry_group_before_the_next() {
        let text = "[Desktop Entry]\nName=Prints\n\n[Dolphin]\nViewMode=1\n";
        assert_eq!(
            with_icon(text, Some("folder-print")).as_deref(),
            Some("[Desktop Entry]\nName=Prints\nIcon=folder-print\n\n[Dolphin]\nViewMode=1\n")
        );
    }

    #[test]
    fn a_file_without_the_group_gets_it_first() {
        assert_eq!(
            with_icon(DOLPHIN, Some("/srv/demo/Pictures/star.png")).as_deref(),
            Some(format!("[Desktop Entry]\nIcon=/srv/demo/Pictures/star.png\n\n{DOLPHIN}").as_str())
        );
        assert_eq!(
            with_icon("", Some("folder-music")).as_deref(),
            Some("[Desktop Entry]\nIcon=folder-music\n")
        );
    }

    #[test]
    fn removing_the_icon_keeps_the_rest_and_empties_to_nothing() {
        let text = format!("[Desktop Entry]\nIcon=folder-print\n\n{DOLPHIN}");
        assert_eq!(with_icon(&text, None), Some(DOLPHIN.to_owned()));
        let named = "[Desktop Entry]\nIcon=folder-print\nIcon[de]=ordner\n";
        assert_eq!(
            with_icon(named, None).as_deref(),
            Some("[Desktop Entry]\nIcon[de]=ordner\n")
        );
        assert_eq!(with_icon("[Desktop Entry]\nIcon=folder-print\n", None), None);
        assert_eq!(
            with_icon("\n[Desktop Entry]\nIcon=folder\nIcon=again\n\n", None),
            None
        );
    }

    #[test]
    fn escapes_read_back_as_written() {
        let icon = " /srv/demo/odd\\name\tnew\nline ";
        let text = with_icon("", Some(icon)).expect("content");
        assert_eq!(text.lines().count(), 2, "one line per entry: {text:?}");
        assert_eq!(icon_of(&text).as_deref(), Some(icon));
    }

    fn folder() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("Prints");
        std::fs::create_dir(&path).expect("a folder");
        (dir, path)
    }

    #[test]
    fn writing_and_removing_keeps_dolphins_settings() {
        let (_dir, folder) = folder();
        let file = folder.join(FILE_NAME);
        std::fs::write(&file, DOLPHIN).expect("a .directory");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("mode");

        write_icon(&folder, Some("folder-print")).expect("written");
        let ReadIcon::Read(stamp, icon) = read_icon(&folder, None) else {
            panic!("read");
        };
        assert_eq!(icon.as_deref(), Some("folder-print"));
        assert_eq!(read_icon(&folder, Some(stamp)), ReadIcon::Unchanged);
        let mode = std::fs::metadata(&file).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o640, "the file keeps its mode");

        write_icon(&folder, None).expect("removed");
        assert_eq!(std::fs::read_to_string(&file).expect("kept"), DOLPHIN);
        let names: Vec<_> = std::fs::read_dir(&folder).expect("list").collect();
        assert_eq!(names.len(), 1, "no temporary file is left");
    }

    #[test]
    fn removing_the_only_icon_removes_the_file() {
        let (_dir, folder) = folder();
        write_icon(&folder, Some("folder-music")).expect("written");
        assert!(folder.join(FILE_NAME).exists());
        write_icon(&folder, None).expect("removed");
        assert!(!folder.join(FILE_NAME).exists());
        assert_eq!(read_icon(&folder, None), ReadIcon::Missing);
        write_icon(&folder, None).expect("nothing to remove");
        assert!(!folder.join(FILE_NAME).exists(), "no file is made for no icon");
    }

    #[test]
    fn a_linked_directory_file_is_neither_read_nor_written_through() {
        let (dir, folder) = folder();
        let elsewhere = dir.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, "[Desktop Entry]\nIcon=folder\n").expect("a target");
        std::os::unix::fs::symlink(&elsewhere, folder.join(FILE_NAME)).expect("a link");

        assert_eq!(read_icon(&folder, None), ReadIcon::Missing);
        assert!(write_icon(&folder, Some("folder-print")).is_err());
        assert!(write_icon(&folder, None).is_err());
        assert_eq!(
            std::fs::read_to_string(&elsewhere).expect("kept"),
            "[Desktop Entry]\nIcon=folder\n"
        );
        assert!(folder.join(FILE_NAME).is_symlink(), "the link stays");
    }

    #[test]
    fn a_linked_folder_is_not_written_through() {
        let (dir, folder) = folder();
        let link = dir.path().join("Link");
        std::os::unix::fs::symlink(&folder, &link).expect("a link");
        assert!(write_icon(&link, Some("folder-print")).is_err());
        assert!(!folder.join(FILE_NAME).exists());
    }

    #[test]
    fn a_folder_that_cannot_be_written_fails_without_changes() {
        let (_dir, folder) = folder();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).expect("read-only");
        let result = write_icon(&folder, Some("folder-print"));
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("writable");
        // Root may write anyway; everyone else is refused.
        if rustix::process::geteuid().is_root() {
            return;
        }
        assert!(result.is_err());
        assert!(!folder.join(FILE_NAME).exists());
    }
}
