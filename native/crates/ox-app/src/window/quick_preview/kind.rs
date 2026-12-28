// SPDX-License-Identifier: AGPL-3.0-only
//! What the quick preview shows for an item: decided from its name and
//! type alone, without reading it, so stepping through a folder decides at
//! once and only the item it stops on is read.

use gtk::gio;
use gtk::prelude::*;
use ox_core::entry::Entry;
use ox_core::location::{is_archive_location, is_smb_location};

/// The extensions read as source code, coloured by `syntect` ([`super::code`]).
/// Markdown and plain text are not code: the Preview pane's own text page
/// shows them.
const CODE_EXTENSIONS: &[&str] = &[
    "bash", "c", "cc", "cjs", "clj", "cmake", "cpp", "cs", "css", "cxx", "d", "dart", "diff", "erl", "ex",
    "exs", "go", "groovy", "h", "hh", "hpp", "hs", "htm", "html", "hxx", "java", "js", "json", "jsx", "kt",
    "kts", "less", "lisp", "lua", "m", "mjs", "ml", "mli", "mm", "patch", "php", "pl", "pm", "ps1", "py",
    "pyi", "r", "rb", "rs", "sass", "scala", "scss", "sh", "sql", "swift", "tcl", "tex", "ts", "tsx", "vb",
    "vue", "xml", "xsl", "yaml", "yml", "zsh",
];

/// Files known as code by their whole name, which have no extension.
const CODE_NAMES: &[&str] = &[
    "Makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "Rakefile",
    "Gemfile",
];

/// The extensions of tables, with the character between their fields.
const TABLE_EXTENSIONS: &[(&str, u8)] = &[("csv", b','), ("tsv", b'\t'), ("tab", b'\t')];

/// The extensions of fonts `ttf-parser` reads.
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc", "otc"];

/// What the quick preview shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) enum Kind {
    /// A folder: its icon and its details.
    Folder,
    /// A file on a network share, a phone or a camera, with network
    /// previews off (Settings' "Show thumbnails in network folders"): its
    /// icon and "No preview available.", nothing read.
    Withheld,
    /// A picture, decoded within the app's limits for pictures.
    Picture,
    /// A video, played in a player process of its own.
    Video,
    /// A recording without pictures.
    Audio,
    /// Source code, coloured: the extension or name `syntect` looks its
    /// syntax up by.
    Code(String),
    /// A table whose fields are separated by the byte.
    Table(u8),
    /// A font: its name and a specimen.
    Font,
    /// An archive: what it holds.
    Archive,
    /// Text, rich text, a PDF or an office document, which the Preview
    /// pane's own pages show.
    Pane,
    /// Anything else: its icon and its details.
    Other,
}

impl Kind {
    /// A short name of the kind, for tests and the accessible description.
    #[cfg(test)]
    pub(in crate::window) fn name(&self) -> &'static str {
        match self {
            Kind::Folder => "folder",
            Kind::Withheld => "withheld",
            Kind::Picture => "picture",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Code(_) => "code",
            Kind::Table(_) => "table",
            Kind::Font => "font",
            Kind::Archive => "archive",
            Kind::Pane => "pane",
            Kind::Other => "other",
        }
    }
}

/// The lower-case extension of `name`, or nothing.
fn extension_of(name: &str) -> String {
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// What the quick preview shows for `entry`; `withheld` when it is on a
/// network share, a phone or a camera and network previews are off, as
/// the Preview pane and thumbnails decide (VIEW-058).
pub(in crate::window) fn kind_of(entry: &Entry, withheld: bool) -> Kind {
    if entry.is_dir {
        return Kind::Folder;
    }
    if entry.is_virtual {
        return Kind::Other;
    }
    // A Recent files row stands for a file elsewhere, which is the one
    // read, judged by its own location too.
    let uri = entry.meta.recent_target.as_deref().unwrap_or(&entry.uri);
    if withheld {
        return Kind::Withheld;
    }
    // A file of this computer is read through its path; one on an SMB
    // share through the path of a kernel mount or GVfs's FUSE export. An
    // archive's member or a phone's file has none, but a picture in an
    // archive is unpacked into memory.
    let content_type = entry.content_type.as_deref().unwrap_or_default();
    let family = content_type.split('/').next().unwrap_or_default();
    if family == "image" && is_archive_location(uri) {
        return Kind::Picture;
    }
    if gio::File::for_uri(uri).path().is_none() && !is_smb_location(uri) {
        return Kind::Other;
    }
    let name = entry.name.as_str();
    let extension = extension_of(name);
    if let Some((_, delimiter)) = TABLE_EXTENSIONS.iter().find(|(known, _)| *known == extension) {
        return Kind::Table(*delimiter);
    }
    if FONT_EXTENSIONS.contains(&extension.as_str()) || family == "font" {
        return Kind::Font;
    }
    if crate::thumbnails::documents::has_document_extension(name) {
        return Kind::Pane;
    }
    if CODE_NAMES.contains(&name) {
        return Kind::Code(name.to_owned());
    }
    // An SVG is a picture, drawn as the Preview pane draws it.
    if CODE_EXTENSIONS.contains(&extension.as_str()) && family != "image" {
        return Kind::Code(extension);
    }
    if family == "image" {
        return Kind::Picture;
    }
    if family == "video" {
        return Kind::Video;
    }
    if family == "audio" {
        return Kind::Audio;
    }
    if ox_core::archive::is_supported_archive(name, entry.content_type.as_deref()) {
        return Kind::Archive;
    }
    let is_text = !content_type.is_empty() && gio::content_type_is_a(content_type, "text/plain");
    let is_pdf = content_type == "application/pdf" || extension == "pdf";
    let is_document = crate::thumbnails::documents::is_document(content_type, name);
    let is_rich_text = matches!(content_type, "application/rtf" | "text/rtf") || extension == "rtf";
    if is_text || is_pdf || is_document || is_rich_text || PANE_EXTENSIONS.contains(&extension.as_str()) {
        return Kind::Pane;
    }
    Kind::Other
}

/// Text the Preview pane shows whatever type the system gives it.
const PANE_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "log", "ini", "conf", "cfg", "toml", "nfo",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str, content_type: &str) -> Kind {
        let mut entry = crate::test_support::file_entry(name);
        entry.uri = format!("file:///srv/fixture/{name}");
        entry.content_type = Some(content_type.to_owned());
        kind_of(&entry, false)
    }

    /// Each kind of file gets the preview made for it: code is coloured,
    /// a table is laid out in columns, a font shows a specimen, an
    /// archive what it holds, and text, PDFs and office documents the
    /// Preview pane's own pages.
    #[test]
    fn each_kind_of_file_gets_its_own_preview() {
        assert_eq!(kind("Holiday.jpg", "image/jpeg"), Kind::Picture);
        assert_eq!(kind("Logo.svg", "image/svg+xml"), Kind::Picture);
        assert_eq!(kind("Clip.mp4", "video/mp4"), Kind::Video);
        assert_eq!(kind("Song.ogg", "audio/ogg"), Kind::Audio);
        assert_eq!(kind("main.rs", "text/rust"), Kind::Code("rs".to_owned()));
        assert_eq!(
            kind("data.json", "application/json"),
            Kind::Code("json".to_owned())
        );
        assert_eq!(
            kind("Makefile", "text/x-makefile"),
            Kind::Code("Makefile".to_owned())
        );
        assert_eq!(kind("Budget.csv", "text/csv"), Kind::Table(b','));
        assert_eq!(
            kind("Budget.tsv", "text/tab-separated-values"),
            Kind::Table(b'\t')
        );
        assert_eq!(kind("Sans.ttf", "font/ttf"), Kind::Font);
        assert_eq!(kind("Serif.otf", "application/vnd.ms-opentype"), Kind::Font);
        assert_eq!(kind("Photos.zip", "application/zip"), Kind::Archive);
        assert_eq!(
            kind("Backup.tar.gz", "application/x-compressed-tar"),
            Kind::Archive
        );
        assert_eq!(kind("Notes.txt", "text/plain"), Kind::Pane);
        assert_eq!(kind("README.md", "text/markdown"), Kind::Pane);
        assert_eq!(kind("Letter.rtf", "application/rtf"), Kind::Pane);
        assert_eq!(kind("Report.pdf", "application/pdf"), Kind::Pane);
        assert_eq!(kind("Report.docx", "application/octet-stream"), Kind::Pane);
        assert_eq!(kind("Setup.bin", "application/octet-stream"), Kind::Other);
    }

    /// A folder shows its details; a file on a share with network
    /// previews off is never read; a file without a path is not read.
    #[test]
    fn folders_withheld_and_unreadable_files_are_not_read() {
        let mut folder = crate::test_support::file_entry("Projects");
        folder.is_dir = true;
        assert_eq!(kind_of(&folder, false), Kind::Folder);

        let mut shared = crate::test_support::file_entry("Holiday.jpg");
        shared.uri = "smb://nas.example/photos/Holiday.jpg".to_owned();
        shared.content_type = Some("image/jpeg".to_owned());
        assert_eq!(kind_of(&shared, true), Kind::Withheld);
        assert_eq!(kind_of(&shared, false), Kind::Picture, "network previews on");

        let mut phone = crate::test_support::file_entry("Holiday.jpg");
        phone.uri = "mtp://Phone/DCIM/Holiday.jpg".to_owned();
        phone.content_type = Some("image/jpeg".to_owned());
        assert_eq!(kind_of(&phone, false), Kind::Other);

        let photos = ox_core::location::ArchiveLocation::root("file:///srv/fixture/Photos.zip");
        let mut zipped = phone;
        zipped.uri = photos.member("Holiday.jpg").uri();
        assert_eq!(kind_of(&zipped, false), Kind::Picture, "a picture in an archive");
        zipped.content_type = Some("text/plain".to_owned());
        assert_eq!(kind_of(&zipped, false), Kind::Other);
    }
}
