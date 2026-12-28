// SPDX-License-Identifier: AGPL-3.0-only
//! Icons from the desktop's icon theme ("Use system icons").
//!
//! Off by default: the app keeps its bundled Fluent icons. While on, every
//! [`Art`] and every [`Icon`] maps to a standard freedesktop icon name that
//! GTK looks up in the desktop's icon theme (Yaru, Adwaita, Breeze, ...), so
//! files, folders, drives, places, navigation rows and commands follow the
//! desktop's icon theme, including when that theme changes.
//!
//! The preference is read on the main thread by the app context whenever
//! the settings change; a change redraws every composed icon and every
//! glyph image at once, without the asynchronous custom-picture path of
//! File icons or the Windows icon files it replaces.

use std::cell::Cell;

use ox_core::places::KnownFolder;
use ox_core::settings::Preferences;

use super::art::{Art, Connection, Medium, NetworkArt, NetworkPlace};
use super::composition::{Composition, Picture};
use super::file_type::FileType;
use super::tint::Tint;
use super::Icon;

thread_local! {
    /// Whether icons come from the desktop's icon theme.
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    /// Whether the sidebar keeps the app's bundled Fluent icons while
    /// icons come from the desktop's icon theme.
    static SIDEBAR_KEEPS_ORIGINAL: Cell<bool> = const { Cell::new(false) };
}

/// Whether the desktop icon theme draws the app's icons.
pub(crate) fn enabled() -> bool {
    ENABLED.get()
}

/// Whether the sidebar keeps its bundled Fluent icons while system icons
/// are on.
pub(crate) fn sidebar_keeps_original() -> bool {
    SIDEBAR_KEEPS_ORIGINAL.get()
}

/// Follows the "Use system icons" and "Keep original icons in the sidebar"
/// preferences, redrawing every icon when either changed. Called at
/// startup and whenever the settings change.
pub(crate) fn follow_preferences(preferences: &Preferences) {
    let wanted = preferences.use_system_icons;
    let sidebar_original = preferences.keep_sidebar_icons;
    let mode_changed = ENABLED.replace(wanted) != wanted;
    let sidebar_changed = SIDEBAR_KEEPS_ORIGINAL.replace(sidebar_original) != sidebar_original;
    if !mode_changed && !sidebar_changed {
        return;
    }
    if mode_changed {
        super::file_icons::count_new_generation();
        super::redraw_scaled_images();
        super::show_accents();
    }
    super::user_icons::redraw_art_images();
}

/// The standard freedesktop icon name of a standard folder.
const fn known_folder_name(folder: KnownFolder) -> &'static str {
    match folder {
        KnownFolder::Desktop => "user-desktop",
        KnownFolder::Downloads => "folder-download",
        KnownFolder::Documents => "folder-documents",
        KnownFolder::Pictures => "folder-pictures",
        KnownFolder::Music => "folder-music",
        KnownFolder::Videos => "folder-videos",
        KnownFolder::Templates => "folder-templates",
        KnownFolder::Public => "folder-publicshare",
    }
}

/// The standard freedesktop icon name of a file of `file_type`.
const fn file_type_name(file_type: FileType) -> &'static str {
    match file_type {
        FileType::Document => "x-office-document",
        FileType::Text => "text-x-generic",
        FileType::Spreadsheet => "x-office-spreadsheet",
        FileType::Image => "image-x-generic",
        FileType::Video => "video-x-generic",
        FileType::Audio => "audio-x-generic",
        FileType::Code | FileType::Script => "text-x-script",
        FileType::Pdf => "application-pdf",
        FileType::Archive | FileType::Package => "package-x-generic",
        FileType::Executable => "application-x-executable",
        FileType::Disc => "media-optical",
        FileType::Shortcut => "emblem-symbolic-link",
    }
}

/// The theme name of a tinted place glyph.
const fn tint_name(icon: Icon, tint: Tint) -> &'static str {
    match tint {
        Tint::Home => match icon {
            Icon::Image => "image-x-generic",
            _ => "user-home",
        },
        Tint::ThisPc => "computer",
        Tint::Network => "network-workgroup",
        Tint::KnownFolder(folder) => known_folder_name(folder),
        Tint::Tag(_) => "tag-symbolic",
    }
}

/// The theme name of a network location.
const fn network_name(network: NetworkArt) -> &'static str {
    let disconnected = matches!(network.connection, Connection::Disconnected);
    match network.place {
        NetworkPlace::Share => {
            if disconnected {
                "network-error-symbolic"
            } else {
                "folder-remote"
            }
        }
        NetworkPlace::MappedDrive => {
            if disconnected {
                "network-wired-disconnected-symbolic"
            } else {
                "drive-harddisk"
            }
        }
        NetworkPlace::Server => "network-server",
        NetworkPlace::Computer => "computer",
        NetworkPlace::KnownFolder(folder) => known_folder_name(folder),
    }
}

/// The standard freedesktop icon name of `art`.
pub(crate) const fn art_name(art: Art) -> &'static str {
    match art {
        Art::Glyph(icon) => match icon {
            Icon::Delete => "user-trash",
            Icon::Home => "user-home",
            Icon::Laptop => "computer",
            Icon::Organization => "network-workgroup",
            Icon::Settings => "preferences-system",
            _ => icon.system_name(),
        },
        Art::TintedGlyph(_, Tint::KnownFolder(folder)) => known_folder_name(folder),
        Art::TintedGlyph(icon, tint) => {
            if matches!(icon, Icon::Delete) {
                "user-trash-full"
            } else {
                tint_name(icon, tint)
            }
        }
        Art::Folder => "folder",
        Art::StandardFolder(folder) => known_folder_name(folder),
        Art::RemovableDrive(Medium::Disk) => "drive-removable-media-usb",
        Art::RemovableDrive(Medium::Optical) => "media-optical",
        Art::SystemDrive => "drive-harddisk",
        Art::ZipFolder | Art::ZipDocument => "application-x-zip",
        Art::File(file_type) => file_type_name(file_type),
        Art::Network(network) => network_name(network),
        Art::ThemedIcon(name) => name,
    }
}

/// The pieces of `art` drawn from the desktop icon theme: one themed
/// picture, with no Fluent badge or network bar.
pub(super) const fn compose(art: Art, size: i32) -> Composition {
    Composition {
        picture: Picture::themed(art_name(art), size),
        badge: None,
        network_bar: None,
    }
}

/// Puts the thread back on Fluent icons when a test ends, even after a
/// failed assertion, since every GTK test shares the same thread.
#[cfg(test)]
pub(crate) struct OffAtEnd;

#[cfg(test)]
impl Drop for OffAtEnd {
    fn drop(&mut self) {
        let mut preferences = Preferences::default();
        preferences.use_system_icons = false;
        preferences.keep_sidebar_icons = false;
        follow_preferences(&preferences);
    }
}

#[cfg(test)]
mod tests {
    use super::super::art::{Art, Connection, Medium, NetworkArt, NetworkPlace};
    use super::super::icon::ALL_ICONS;
    use super::super::{FileType, Icon, Tint};
    use super::art_name;
    use ox_core::places::KnownFolder;

    /// The system icon names are standard freedesktop names, not the
    /// app's bundled `ox-` ones, so a desktop theme can draw them.
    #[test]
    fn every_art_maps_to_a_theme_name() {
        assert_eq!(art_name(Art::Folder), "folder");
        assert_eq!(art_name(Art::StandardFolder(KnownFolder::Downloads)), "folder-download");
        assert_eq!(art_name(Art::SystemDrive), "drive-harddisk");
        assert_eq!(art_name(Art::File(FileType::Pdf)), "application-pdf");
        assert_eq!(art_name(Art::File(FileType::Archive)), "package-x-generic");
        assert_eq!(art_name(Art::File(FileType::Package)), "package-x-generic");
        assert_eq!(art_name(Art::File(FileType::Disc)), "media-optical");
        assert_eq!(art_name(Art::Glyph(Icon::Settings)), "preferences-system");
        assert_eq!(art_name(Art::TintedGlyph(Icon::Home, Tint::Home)), "user-home");
        assert_eq!(art_name(Art::RemovableDrive(Medium::Disk)), "drive-removable-media-usb");
        assert_eq!(art_name(Art::ThemedIcon("mega")), "mega");
        let share = NetworkArt {
            place: NetworkPlace::Share,
            connection: Connection::Connected,
        };
        assert_eq!(art_name(Art::Network(share)), "folder-remote");
        let disconnected = NetworkArt {
            place: NetworkPlace::Share,
            connection: Connection::Disconnected,
        };
        assert_eq!(art_name(Art::Network(disconnected)), "network-error-symbolic");
    }

    /// The app's bundled icon names stay out of system mode: mapping them
    /// to the theme gives standard names.
    #[test]
    fn bundled_icons_map_to_standard_names() {
        assert!(ALL_ICONS.iter().all(|icon| !icon.system_name().starts_with("ox-")));
    }
}
