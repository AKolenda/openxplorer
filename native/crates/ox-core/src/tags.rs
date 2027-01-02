// SPDX-License-Identifier: AGPL-3.0-only
//! Colour tags: seven colours an item can be marked with, kept in the
//! freedesktop `user.xdg.tags` extended attribute that KDE's Baloo and
//! Dolphin read and write, so tags set here show there and the other way
//! round.
//!
//! The attribute holds tags separated by commas, in UTF-8. A colour tag is
//! stored as its English name (`Red`, `Orange`, `Yellow`, `Green`, `Blue`,
//! `Purple`, `Gray`), read back ignoring case (`grey` is Gray too); every
//! other tag in the attribute is kept as it was when a colour is added or
//! taken off. An item whose last tag goes loses the attribute.
//!
//! Windows 11 File Explorer has no colour tags, so they are a setting of
//! their own, `colourTags`, which Pure Windows mode turns off. While it is
//! off, [`set_enabled`] is false and nothing here reads an attribute:
//! listings and searches do no extended-attribute I/O at all. Only items on
//! this computer (`file://`) carry tags; a file system that keeps no
//! extended attributes, such as FAT32, exFAT or most SMB mounts, reports
//! [`TagError::Unsupported`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The extended attribute the tags are kept in.
pub const TAGS_ATTRIBUTE: &str = "user.xdg.tags";

/// The largest attribute value read; anything longer is not tags this
/// module wrote, and is read as having no colour.
const MAX_ATTRIBUTE: usize = 64 * 1024;

/// Whether colour tags are on (Settings > "Colour tags"). Off until the
/// app says otherwise, so nothing reads attributes before the settings
/// are known.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Turns colour tags on or off for this process; returns whether they
/// were on before.
pub fn set_enabled(on: bool) -> bool {
    ENABLED.swap(on, Ordering::Relaxed)
}

/// Whether colour tags are on.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// One of the seven tag colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TagColour {
    /// `#e03e3e`.
    Red,
    /// `#e67e22`.
    Orange,
    /// `#d4a017`.
    Yellow,
    /// `#2ea043`.
    Green,
    /// `#0078d4`.
    Blue,
    /// `#8b5cf6`.
    Purple,
    /// `#767676`.
    Gray,
}

impl TagColour {
    /// Every colour, in the order menus and the navigation pane list them.
    pub const ALL: [TagColour; 7] = [
        TagColour::Red,
        TagColour::Orange,
        TagColour::Yellow,
        TagColour::Green,
        TagColour::Blue,
        TagColour::Purple,
        TagColour::Gray,
    ];

    /// The tag as the attribute stores it: its English name.
    pub fn stored_name(self) -> &'static str {
        match self {
            TagColour::Red => "Red",
            TagColour::Orange => "Orange",
            TagColour::Yellow => "Yellow",
            TagColour::Green => "Green",
            TagColour::Blue => "Blue",
            TagColour::Purple => "Purple",
            TagColour::Gray => "Gray",
        }
    }

    /// The colour's key: lower case, as `tag:red` types it and CSS
    /// classes and action targets carry it.
    pub fn key(self) -> &'static str {
        match self {
            TagColour::Red => "red",
            TagColour::Orange => "orange",
            TagColour::Yellow => "yellow",
            TagColour::Green => "green",
            TagColour::Blue => "blue",
            TagColour::Purple => "purple",
            TagColour::Gray => "gray",
        }
    }

    /// The colour's name in the user's language.
    pub fn label(self) -> &'static str {
        match self {
            TagColour::Red => crate::i18n::gettext_static("Red"),
            TagColour::Orange => crate::i18n::gettext_static("Orange"),
            TagColour::Yellow => crate::i18n::gettext_static("Yellow"),
            TagColour::Green => crate::i18n::gettext_static("Green"),
            TagColour::Blue => crate::i18n::gettext_static("Blue"),
            TagColour::Purple => crate::i18n::gettext_static("Purple"),
            TagColour::Gray => crate::i18n::gettext_static("Gray"),
        }
    }

    /// The colour, in CSS hex notation; the same in both themes.
    pub fn hex(self) -> &'static str {
        match self {
            TagColour::Red => "#e03e3e",
            TagColour::Orange => "#e67e22",
            TagColour::Yellow => "#d4a017",
            TagColour::Green => "#2ea043",
            TagColour::Blue => "#0078d4",
            TagColour::Purple => "#8b5cf6",
            TagColour::Gray => "#767676",
        }
    }

    /// The colour a tag or a `tag:` value names, ignoring case and blanks
    /// around it; `grey` is Gray, as Baloo users spell it too.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("grey") {
            return Some(TagColour::Gray);
        }
        TagColour::ALL
            .into_iter()
            .find(|colour| colour.key().eq_ignore_ascii_case(name))
    }

    /// The colour's bit in [`ColourTags`].
    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// The colours an item is tagged with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ColourTags(u8);

impl ColourTags {
    /// No colour.
    pub const NONE: ColourTags = ColourTags(0);

    /// Whether `colour` is among them.
    pub fn contains(self, colour: TagColour) -> bool {
        self.0 & colour.bit() != 0
    }

    /// These colours with `colour` added when `on`, or taken off.
    #[must_use]
    pub fn with(self, colour: TagColour, on: bool) -> Self {
        if on {
            Self(self.0 | colour.bit())
        } else {
            Self(self.0 & !colour.bit())
        }
    }

    /// Whether there is no colour.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The colours, in [`TagColour::ALL`]'s order.
    pub fn iter(self) -> impl Iterator<Item = TagColour> {
        TagColour::ALL
            .into_iter()
            .filter(move |colour| self.contains(*colour))
    }

    /// The colours among `tags`.
    pub fn of_tags<S: AsRef<str>>(tags: &[S]) -> Self {
        tags.iter()
            .filter_map(|tag| TagColour::from_name(tag.as_ref()))
            .fold(Self::NONE, |colours, colour| colours.with(colour, true))
    }

    /// The colours' names in the user's language, joined by commas, as
    /// the Tags column shows them.
    pub fn labels(self) -> String {
        self.iter().map(TagColour::label).collect::<Vec<_>>().join(", ")
    }
}

/// Why tags could not be read or changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TagError {
    /// The item is not on this computer, or its file system keeps no
    /// extended attributes.
    #[error("This drive does not support colour tags.")]
    Unsupported,
    /// Reading or writing the attribute failed otherwise, such as for a
    /// file the user may not change.
    #[error("{0}")]
    Failed(String),
}

impl From<std::io::Error> for TagError {
    fn from(error: std::io::Error) -> Self {
        if error.raw_os_error() == Some(rustix::io::Errno::NOTSUP.raw_os_error()) {
            TagError::Unsupported
        } else {
            TagError::Failed(error.to_string())
        }
    }
}

/// The tags of an attribute's value: each piece between commas, trimmed,
/// empty ones left out.
pub fn parse_tags(value: &[u8]) -> Vec<String> {
    if value.len() > MAX_ATTRIBUTE {
        return Vec::new();
    }
    String::from_utf8_lossy(value)
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `tags` with `colour` added at the end when `on`, or every spelling of
/// it taken out; the other tags keep their order.
pub fn with_colour(mut tags: Vec<String>, colour: TagColour, on: bool) -> Vec<String> {
    tags.retain(|tag| TagColour::from_name(tag) != Some(colour));
    if on {
        tags.push(colour.stored_name().to_owned());
    }
    tags
}

/// The local file a location names: only a `file://` location has one.
pub fn local_path(uri: &str) -> Option<PathBuf> {
    if !uri.starts_with("file:") {
        return None;
    }
    gio::prelude::FileExt::path(&gio::File::for_uri(uri))
}

/// Every tag of the file at `path`; none when it has no attribute.
///
/// # Errors
///
/// [`TagError::Unsupported`] when its file system keeps no extended
/// attributes, else why the attribute could not be read.
pub fn read_tags(path: &Path) -> Result<Vec<String>, TagError> {
    Ok(xattr::get(path, TAGS_ATTRIBUTE)?
        .map(|value| parse_tags(&value))
        .unwrap_or_default())
}

/// The colours the file at `path` is tagged with.
///
/// # Errors
///
/// As [`read_tags`].
pub fn read_colours(path: &Path) -> Result<ColourTags, TagError> {
    read_tags(path).map(|tags| ColourTags::of_tags(&tags))
}

/// Tags the file at `path` with `colour` when `on`, or takes the colour
/// off, keeping its other tags; returns its colours after.
///
/// # Errors
///
/// [`TagError::Unsupported`] when its file system keeps no extended
/// attributes, else why the attribute could not be read or written.
pub fn set_colour(path: &Path, colour: TagColour, on: bool) -> Result<ColourTags, TagError> {
    write_colour(path, colour, on).map(|(tags, _)| tags)
}

/// [`set_colour`]; returns whether anything was written, which it is not for
/// a file that has the colour, or lacks it, already.
///
/// # Errors
///
/// As [`set_colour`].
pub fn change_colour(path: &Path, colour: TagColour, on: bool) -> Result<bool, TagError> {
    write_colour(path, colour, on).map(|(_, has_written)| has_written)
}

/// Writes `colour` as [`set_colour`] does: the colours after, and whether
/// anything was written.
fn write_colour(path: &Path, colour: TagColour, on: bool) -> Result<(ColourTags, bool), TagError> {
    let mut has_written = false;
    // Tags this app cannot read whole would be written back without what it
    // left out, or with other letters.
    let value = xattr::get(path, TAGS_ATTRIBUTE)?.unwrap_or_default();
    if value.len() > MAX_ATTRIBUTE || std::str::from_utf8(&value).is_err() {
        return Err(TagError::Failed(crate::i18n::gettext(
            "Another application tagged this file with tags that can't be read, so they were left as they are.",
        )));
    }
    let before = parse_tags(&value);
    let after = with_colour(before.clone(), colour, on);
    if after != before {
        if after.is_empty() {
            match xattr::remove(path, TAGS_ATTRIBUTE) {
                Ok(()) => has_written = true,
                // Already gone: nothing to take off.
                Err(error) if error.raw_os_error() == Some(rustix::io::Errno::NODATA.raw_os_error()) => {}
                Err(error) => return Err(error.into()),
            }
        } else {
            xattr::set(path, TAGS_ATTRIBUTE, after.join(",").as_bytes())?;
            has_written = true;
        }
    }
    Ok((ColourTags::of_tags(&after), has_written))
}

/// The colours of the item at `uri` while colour tags are on and it is on
/// this computer; `None` otherwise, or when they cannot be read, so a
/// listing never fails over tags.
pub fn load(uri: &str) -> Option<ColourTags> {
    if !enabled() {
        return None;
    }
    load_path(&local_path(uri)?)
}

/// The colours of the local file at `path` while colour tags are on.
pub fn load_path(path: &Path) -> Option<ColourTags> {
    if !enabled() {
        return None;
    }
    read_colours(path).ok()
}

/// Serialises the tests of this process that turn colour tags on or off,
/// which every test that relies on [`enabled`] shares.
#[cfg(test)]
pub(crate) fn test_switch() -> std::sync::MutexGuard<'static, ()> {
    static SWITCH: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the file system of `folder` keeps user extended attributes,
/// which some temporary folders (tmpfs before Linux 6.6) do not: a test
/// that needs them returns early where they are missing.
#[cfg(test)]
pub(crate) fn keeps_user_attributes(folder: &Path) -> bool {
    let probe = folder.join(".ox-attribute-probe");
    let kept = std::fs::write(&probe, b"").is_ok() && xattr::set(&probe, "user.ox-probe", b"1").is_ok();
    let _ = std::fs::remove_file(&probe);
    if !kept {
        eprintln!("skipped: {} keeps no user attributes", folder.display());
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file in a temporary folder whose file system keeps user extended
    /// attributes; `None` (and the test returns early) where it does not,
    /// as on some tmpfs mounts.
    fn taggable_file() -> Option<(tempfile::TempDir, PathBuf)> {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join("plan.txt");
        std::fs::write(&path, b"plan").expect("a file");
        keeps_user_attributes(folder.path()).then_some((folder, path))
    }

    #[test]
    fn tags_are_read_between_commas_and_colours_ignore_case() {
        let tags = parse_tags(b" Work ,red,,BLUE, projects/2026 ,grey");
        assert_eq!(tags, ["Work", "red", "BLUE", "projects/2026", "grey"]);
        let colours = ColourTags::of_tags(&tags);
        assert_eq!(
            colours.iter().collect::<Vec<_>>(),
            [TagColour::Red, TagColour::Blue, TagColour::Gray]
        );
        assert!(parse_tags(&vec![b'a'; MAX_ATTRIBUTE + 1]).is_empty());
    }

    #[test]
    fn a_colour_is_added_or_taken_off_and_other_tags_stay() {
        let tags = vec!["Work".to_owned(), "red".to_owned(), "Later".to_owned()];
        let added = with_colour(tags.clone(), TagColour::Green, true);
        assert_eq!(added, ["Work", "red", "Later", "Green"]);
        let removed = with_colour(added, TagColour::Red, false);
        assert_eq!(removed, ["Work", "Later", "Green"]);
        let again = with_colour(removed.clone(), TagColour::Green, true);
        assert_eq!(again, removed, "a colour is stored once");
    }

    #[test]
    fn tags_round_trip_through_the_attribute_keeping_other_tags() {
        let Some((_folder, path)) = taggable_file() else {
            return;
        };
        xattr::set(&path, TAGS_ATTRIBUTE, b"Work,Later").unwrap();
        let colours = set_colour(&path, TagColour::Blue, true).unwrap();
        assert!(colours.contains(TagColour::Blue));
        assert_eq!(read_tags(&path).unwrap(), ["Work", "Later", "Blue"]);
        set_colour(&path, TagColour::Red, true).unwrap();
        assert_eq!(
            read_colours(&path).unwrap().iter().collect::<Vec<_>>(),
            [TagColour::Red, TagColour::Blue]
        );
        set_colour(&path, TagColour::Blue, false).unwrap();
        set_colour(&path, TagColour::Red, false).unwrap();
        assert_eq!(read_tags(&path).unwrap(), ["Work", "Later"], "other tags stay");

        // An item with colours alone loses the attribute with its last one.
        xattr::remove(&path, TAGS_ATTRIBUTE).unwrap();
        set_colour(&path, TagColour::Purple, true).unwrap();
        set_colour(&path, TagColour::Purple, false).unwrap();
        assert_eq!(xattr::get(&path, TAGS_ATTRIBUTE).unwrap(), None);
        assert!(read_colours(&path).unwrap().is_empty());
    }

    #[test]
    fn a_file_system_without_attributes_is_unsupported() {
        let error = std::io::Error::from_raw_os_error(rustix::io::Errno::NOTSUP.raw_os_error());
        assert_eq!(TagError::from(error), TagError::Unsupported);
        assert_eq!(
            TagError::Unsupported.to_string(),
            "This drive does not support colour tags."
        );
        // /proc keeps no user attributes.
        let unsupported = set_colour(Path::new("/proc/self/status"), TagColour::Red, true);
        assert!(unsupported.is_err(), "{unsupported:?}");
    }

    #[test]
    fn nothing_is_read_while_colour_tags_are_off_or_away_from_this_computer() {
        let _switch = test_switch();
        let Some((_folder, path)) = taggable_file() else {
            return;
        };
        set_colour(&path, TagColour::Green, true).unwrap();
        let uri = gio::prelude::FileExt::uri(&gio::File::for_path(&path));
        let before = set_enabled(false);
        assert_eq!(load(&uri), None, "off: no attribute is read");
        set_enabled(true);
        assert_eq!(load(&uri), Some(ColourTags::NONE.with(TagColour::Green, true)));
        assert_eq!(load("smb://nas/share/plan.txt"), None, "only local items");
        set_enabled(before);
    }

    /// Tags whose bytes are not text are not written back in other letters.
    #[test]
    fn tags_that_cannot_be_read_are_left_as_they_are() {
        let folder = crate::test_support::temporary_folder();
        if !keeps_user_attributes(folder.path()) {
            return;
        }
        let file = folder.path().join("photo.jpg");
        std::fs::write(&file, b"").expect("a file");
        let tags = b"caf\xe9,Work";
        xattr::set(&file, TAGS_ATTRIBUTE, tags).expect("tagged");

        assert!(set_colour(&file, TagColour::ALL[0], true).is_err());

        let kept = xattr::get(&file, TAGS_ATTRIBUTE).expect("read").expect("tags");
        assert_eq!(kept, tags);
    }
}
