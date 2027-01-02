// SPDX-License-Identifier: AGPL-3.0-only
//! Folder icons kept in the folder (PROP-016), with "Keep custom folder
//! icons in the folder" on: the icon a folder's `.directory` names, as
//! KDE's Dolphin writes it ([`ox_core::directory_file`]), shows where a
//! custom icon does, after the one the app's own store holds, which wins;
//! and an icon chosen in the folder's Properties is written there too.
//!
//! `Icon=` names an icon of the icon theme, such as `folder-print`, looked
//! up in the theme the app draws with, or a picture's absolute path. One
//! the theme lacks, or a picture that cannot be read, leaves the plain
//! folder.
//!
//! The file is read off the main thread, a few folders at a time, so a
//! slow or unresponsive share never holds up the window, and only for a
//! local folder a cell shows. What each folder's file named is kept with
//! the file's stamp, so a folder scrolled back to is not read again until
//! its `.directory` changes. With the setting off, no `.directory` is
//! ever read or written.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::directory_file::{self, ReadIcon, Stamp};

use crate::thumbnails;

/// How many folders' `.directory` files are read at once.
const READING_AT_ONCE: usize = 4;
/// How many folders' icons are kept.
const MAX_KEPT: usize = 4096;
/// The size a theme's icon is looked up at: the largest icon the views
/// draw, as for a custom icon's picture.
const THEME_ICON_PIXELS: i32 = 256;
/// How long OK or Apply waits for the `.directory` to be written before it
/// goes on: a share that does not answer must not hold up the window.
const WRITE_PATIENCE: Duration = Duration::from_secs(2);

thread_local! {
    /// Whether the setting is on.
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    /// What each folder's `.directory` named, by the folder's path, with
    /// the stamp of the file read.
    static KEPT: RefCell<HashMap<PathBuf, (Stamp, Option<String>)>> = RefCell::new(HashMap::new());
    /// The picture of each theme icon name, by its location.
    static THEME_ICONS: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    static READING: Rc<thumbnails::Slots> = Rc::new(thumbnails::Slots::new(READING_AT_ONCE));
}

/// Whether folders' `.directory` icons are shown and written.
pub(crate) fn enabled() -> bool {
    ENABLED.get()
}

/// Follows the setting; a change has every view draw its items again.
pub(crate) fn follow(on: bool) {
    if ENABLED.replace(on) != on {
        KEPT.with_borrow_mut(HashMap::clear);
        THEME_ICONS.with_borrow_mut(HashMap::clear);
        crate::icons::file_icons::count_new_generation();
    }
}

/// The local path of the folder at `uri`, if it has one.
fn local_path(uri: &str) -> Option<PathBuf> {
    uri.starts_with("file:")
        .then(|| gio::File::for_uri(uri).path())
        .flatten()
}

/// The location of the picture the `.directory` of the local folder at
/// `folder_uri` names, while the setting is on; `None` without one, or
/// for an icon the theme lacks.
pub(crate) async fn icon_uri(folder_uri: &str) -> Option<String> {
    if !enabled() {
        return None;
    }
    let folder = local_path(folder_uri)?;
    let known = KEPT.with_borrow(|kept| kept.get(&folder).cloned());
    if ox_core::entry::is_silent(folder_uri) {
        // Reading it would wait, for as long as its share is silent.
        return picture_of(&known?.1?);
    }
    let path = folder.clone();
    let stamp = known.as_ref().map(|(stamp, _)| *stamp);
    let read = READING
        .with(Rc::clone)
        .blocking(move |_| directory_file::read_icon(&path, stamp))
        .await?;
    let icon = match read {
        ReadIcon::Missing => {
            KEPT.with_borrow_mut(|kept| kept.remove(&folder));
            None
        }
        ReadIcon::Unchanged => known.and_then(|(_, icon)| icon),
        ReadIcon::Read(stamp, icon) => {
            KEPT.with_borrow_mut(|kept| {
                if kept.len() >= MAX_KEPT {
                    kept.clear();
                }
                kept.insert(folder, (stamp, icon.clone()));
            });
            icon
        }
    };
    let icon = icon?;
    if icon.starts_with('/') {
        // A picture's path, which a `.directory` from anywhere may name:
        // only a regular file, never a FIFO or a device.
        let path = PathBuf::from(&icon);
        let regular = READING
            .with(Rc::clone)
            .blocking(move |_| std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()))
            .await?;
        if !regular {
            return None;
        }
    }
    picture_of(&icon)
}

/// The location of the picture `icon`, a `.directory`'s `Icon=`, names:
/// a picture's absolute path, or an icon of the theme as a file.
fn picture_of(icon: &str) -> Option<String> {
    if icon.starts_with('/') {
        return Some(gio::File::for_path(icon).uri().to_string());
    }
    if icon.contains('/') {
        return None;
    }
    if let Some(known) = THEME_ICONS.with_borrow(|icons| icons.get(icon).cloned()) {
        return known;
    }
    let display = gdk::Display::default()?;
    let theme = gtk::IconTheme::for_display(&display);
    let picture = theme
        .has_icon(icon)
        .then(|| {
            theme
                .lookup_icon(
                    icon,
                    &[],
                    THEME_ICON_PIXELS,
                    1,
                    gtk::TextDirection::None,
                    gtk::IconLookupFlags::empty(),
                )
                .file()
        })
        .flatten()
        .filter(|file| file.path().is_some())
        .map(|file| file.uri().to_string());
    THEME_ICONS.with_borrow_mut(|icons| icons.insert(icon.to_owned(), picture.clone()));
    picture
}

/// What `.directory` stores for the picture at `icon_uri`: the name of a
/// theme icon when the picture is one of the theme's, so that Dolphin
/// draws it from its own theme, else the picture's absolute path.
fn stored_value(icon_uri: &str) -> Option<String> {
    let path = gio::File::for_uri(icon_uri).path()?;
    if let Some(name) = gdk::Display::default().and_then(|display| theme_name_of(&display, &path)) {
        return Some(name);
    }
    path.to_str().map(str::to_owned)
}

/// The name of the theme icon whose file is at `path`, if it is one.
fn theme_name_of(display: &gdk::Display, path: &Path) -> Option<String> {
    let theme = gtk::IconTheme::for_display(display);
    if !theme.search_path().iter().any(|dir| path.starts_with(dir)) {
        return None;
    }
    let name = path.file_stem()?.to_str()?;
    theme.has_icon(name).then(|| name.to_owned())
}

/// Writes the icon at `icon_uri`, or none for `None`, into the
/// `.directory` of the local folder at `folder_uri`, while the setting is
/// on, keeping everything else the file holds. A folder that cannot be
/// written to, such as a read-only or remote one, keeps its icon in the
/// app's own store only: the failure is only logged.
pub(crate) async fn store(folder_uri: &str, icon_uri: Option<&str>) {
    if !enabled() {
        return;
    }
    let Some(folder) = local_path(folder_uri) else {
        return;
    };
    let value = match icon_uri {
        Some(icon) => match stored_value(icon) {
            Some(value) => Some(value),
            None => return,
        },
        None => None,
    };
    let path = folder.clone();
    let writing = gio::spawn_blocking(move || directory_file::write_icon(&path, value.as_deref()));
    match glib::future_with_timeout(WRITE_PATIENCE, writing).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => glib::g_debug!(
            ox_core::LOG_DOMAIN,
            "the folder icon was not kept in {}: {error}",
            folder.display()
        ),
        Ok(Err(_)) | Err(_) => glib::g_debug!(
            ox_core::LOG_DOMAIN,
            "the folder icon was not kept in {} in time",
            folder.display()
        ),
    }
    KEPT.with_borrow_mut(|kept| kept.remove(&folder));
}
