// SPDX-License-Identifier: AGPL-3.0-only
//! ZIP & archives: whether archives open as folders (ARC-022), how a ZIP
//! opens (ARC-026), whether Compress to asks for a password, and whether other apps open ZIP files in
//! `OpenXplorer`, the ZIP route of the Default apps page (INT-011).

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::{PreferencesUpdate, ZipOpening};

use super::bindings::{Choice, PreferenceBinding};
use super::group::SettingsGroup;
use super::pages::Category;
use super::row::{ControlName, SettingRow};
use super::search::RowText;
use super::section::{PageKind, SettingsSection};
use super::SettingsPage;

const BROWSE_ARCHIVES: RowText = RowText {
    title: "Open archives as folders",
    description: "Browse ZIP, TAR, 7z and RAR archives and ISO disc images (.tar, .tar.gz, .tar.bz2, \
                  .tar.xz, .tar.zst, .7z, .rar, .iso) inside OpenXplorer, read-only. RAR needs \
                  libarchive-tools (bsdtar) or unar. Off, they open in their default application.",
    keywords: "zip tar gz 7z 7-zip rar iso disc image archive compressed browse extract",
};

const ZIP_OPENING: RowText = RowText {
    title: "Double-clicking a ZIP",
    description: "Like a folder opens a ZIP in the tab, as Windows Explorer does: browse it with \
                  the address bar, Back and Up, copy or drag files out, and Extract all from the \
                  bar. In a pop-up window shows it over the tab. In split view opens it like a \
                  folder in the other pane, splitting the tab if it isn't, so you can drag files \
                  across to the folder it is in.",
    keywords: "open zip files zip open folder window pop-up compressed explorer browse double click split",
};

const ASK_ARCHIVE_PASSWORD: RowText = RowText {
    title: "Ask for a password when compressing to ZIP or 7z",
    description: "Compress to › ZIP file and 7z file ask for a password, which can be left empty, \
                  and Additional options offers one. The ZIP is encrypted with AES-256 and the 7z \
                  with 7-Zip's AES-256, so 7-Zip, WinRAR and other archive managers open them with \
                  the same password; the names of the files stay visible. TAR archives can't \
                  have a password.",
    keywords: "password protect encrypt aes zip 7z 7-zip compress archive secure lock",
};

const COMPRESS_TO_OPENS_DIALOG: RowText = RowText {
    title: "Compress to opens the Create archive dialog",
    description: "Compress to opens the dialog at once, where you choose ZIP, 7z or TAR, the \
                  compression level and a password. Off, Compress to is Windows 11's submenu: ZIP \
                  File, 7z File, TAR File and Additional options.",
    keywords: "compress to zip 7z tar archive dialog submenu menu create additional options",
};

/// How a ZIP opens (ARC-026).
const ZIP_OPENINGS: [Choice<ZipOpening>; 3] = [
    Choice {
        value: ZipOpening::Folder,
        label: crate::i18n::message_id("Like a folder (default)"),
    },
    Choice {
        value: ZipOpening::Window,
        label: crate::i18n::message_id("In a pop-up window"),
    },
    Choice {
        value: ZipOpening::Split,
        label: crate::i18n::message_id("In split view"),
    },
];

/// The ZIP & archives page. `zip_files` is the Default apps page's group
/// with the app that opens ZIP files, which this page shows.
pub(super) fn build(page: &SettingsPage, zip_files: &SettingsGroup) -> SettingsSection {
    let category = Category::Archives;
    let archives = SettingsSection::new(category.title(), category.lead(), PageKind::Category);
    archives.append_group(&opening_group(page));
    archives.append_group(&creating_group(page));
    archives.append_group(zip_files);
    archives
}

/// Whether archives open as folders (ARC-022), as Dolphin's Navigation
/// setting "Open archives as folder".
fn opening_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Opening archives"));
    let row = SettingRow::new(BROWSE_ARCHIVES);
    let binding = PreferenceBinding {
        read: |preferences| preferences.browse_archives,
        write: |browse| PreferencesUpdate {
            browse_archives: Some(browse),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    let opening = SettingRow::new(ZIP_OPENING);
    let binding = PreferenceBinding {
        read: |preferences| preferences.zip_opening,
        write: |opening| PreferencesUpdate {
            zip_opening: Some(opening),
            ..PreferencesUpdate::default()
        },
    };
    let choice = page.preference_choice(&ZIP_OPENINGS, binding);
    // Only a ZIP that is browsed opens one way or the other.
    page.follow_preferences(glib::clone!(
        #[weak]
        choice,
        move |preferences| choice.set_sensitive(preferences.browse_archives)
    ));
    opening.add_control(&choice, ControlName::RowTitle);
    group.add_row(&opening);
    group
}

/// Whether Compress to opens the Create archive dialog, and whether it
/// asks for a password for a ZIP or a 7z.
fn creating_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Creating archives"));
    let row = SettingRow::new(ASK_ARCHIVE_PASSWORD);
    let binding = PreferenceBinding {
        read: |preferences| preferences.ask_archive_password,
        write: |ask| PreferencesUpdate {
            ask_archive_password: Some(ask),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    let row = SettingRow::new(COMPRESS_TO_OPENS_DIALOG);
    let binding = PreferenceBinding {
        read: |preferences| preferences.compress_to_opens_dialog,
        write: |opens| PreferencesUpdate {
            compress_to_opens_dialog: Some(opens),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    group
}
