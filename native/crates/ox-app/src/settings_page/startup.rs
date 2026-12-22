// SPDX-License-Identifier: AGPL-3.0-only
//! General ▸ Start up: where new windows open (TAB-055), whether
//! a start reopens the last window's tabs (TAB-053), whether the app
//! stays loaded after its last window (`application/stay_ready.rs`) and
//! whether it asks to make the app the default file explorer
//! (`window/default_prompt.rs`).
//!
//! Ports Dolphin's Startup page ("Show on startup" with "Use Current
//! Location" and "Use Default Location", and "Folders, tabs, and window
//! state from last time") in Explorer's words ("Open File Explorer to",
//! "Restore previous folder windows").

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::location::normalise_navigation;
use ox_core::settings::PreferencesUpdate;

use super::bindings::PreferenceBinding;
use super::group::SettingsGroup;
use super::parts;
use super::row::{ControlName, RowLayout, SettingRow};
use super::search::RowText;
use super::SettingsPage;
use crate::locations::{self, Page};
use crate::window::ButtonStyle;

const STARTUP_FOLDER: RowText = RowText {
    title: "Open OpenXplorer to",
    description: "The folder a new window shows first. Leave it empty for Home. Folder Options \
                  offers Home, This PC and the folder chosen here.",
    keywords: "new windows open at startup start home folder location default show on startup \
               open file explorer to this pc folder options",
};

const HOME_QUICK_ACCESS: RowText = RowText {
    title: "Open Quick access on Home",
    description: "Home shows your Quick access folders, the files you opened lately and your \
                  favorite files, as in Windows 11, instead of the home folder's contents. Off \
                  by default.",
    keywords: "home page quick access recent files favorites favourites pinned folders windows 11 \
               start page landing",
};

const RESTORE_SESSION: RowText = RowText {
    title: "Reopen my tabs when OpenXplorer starts",
    description: "Starting OpenXplorer without a folder reopens every window with the tabs and split \
                  panes it had.",
    keywords: "restore previous tabs at startup session remember reopen restore tabs last time \
               startup logon restore previous folder windows at logon",
};

const STAY_READY: RowText = RowText {
    title: "Keep OpenXplorer ready",
    description: "After you close the last window, OpenXplorer stays in memory for 30 minutes so the \
                  next window opens faster. Off, it closes with its last window.",
    keywords: "fast start faster startup quick launch background preload memory ram resident running \
               close last window quit speed performance",
};

const ASK_TO_MAKE_DEFAULT: RowText = RowText {
    title: "Ask to make OpenXplorer the default file explorer",
    description: "While another app opens your folders, OpenXplorer asks once when it starts whether \
                  to open them instead. Remind me later asks again in 14 days.",
    keywords: "default file explorer file manager prompt ask make default first run start remind me \
               later don't ask again",
};

/// The startup folder `typed` asks for, relative to `base`: its canonical
/// location, a landing page such as This PC, or an empty text for Home
/// when nothing is typed (Dolphin's "Use Default Location").
///
/// # Errors
///
/// What the message line says about a location the app cannot open, or a
/// local folder that does not exist.
pub(super) fn startup_folder_for(typed: &str, base: Option<&str>) -> Result<String, String> {
    let typed = typed.trim();
    if typed.is_empty() || locations::is_home_alias(typed) || typed.eq_ignore_ascii_case("home") {
        return Ok(String::new());
    }
    if let Some(page) = Page::from_title(typed) {
        return Ok(page.uri().to_owned());
    }
    let uri = normalise_navigation(typed, base, &glib::home_dir()).map_err(|error| error.to_string())?;
    if Page::from_uri(&uri) == Some(Page::Settings) {
        return Err(ox_core::i18n::gettext("Settings cannot be the startup folder."));
    }
    // A share is checked when it is listed, which may ask for a sign-in.
    // A path may be a mount of a share that stopped answering: it is looked
    // at on a worker thread for a moment, and one that does not answer is
    // accepted, as a share is.
    let is_missing = gio::File::for_uri(&uri).path().is_some_and(|path| {
        crate::bounded_io::wait_for(&uri, crate::bounded_io::MAIN_THREAD_WAIT, move || !path.is_dir())
            .unwrap_or(false)
    });
    if is_missing {
        return Err(ox_core::i18n::format_message(
            "“{typed}” is not a folder that exists.",
            &[("typed", typed)],
        ));
    }
    Ok(uri)
}

/// The startup folder as the field shows it: a path, a page's title or
/// the location of a share; empty for Home.
fn shown_folder(uri: Option<&str>) -> String {
    let Some(uri) = uri else {
        return String::new();
    };
    match Page::from_uri(uri) {
        Some(page) => page.title().to_owned(),
        None => gio::File::for_uri(uri).parse_name().to_string(),
    }
}

/// The Start up group.
pub(super) fn startup_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Start up"));
    group.add_row(&startup_folder_row(page));
    let home = SettingRow::new(HOME_QUICK_ACCESS);
    let home_quick_access = PreferenceBinding {
        read: |preferences| preferences.home_quick_access,
        write: |on| PreferencesUpdate {
            home_quick_access: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    home.add_control(&page.preference_switch(home_quick_access), ControlName::RowTitle);
    group.add_row(&home);
    let restore = SettingRow::new(RESTORE_SESSION);
    let binding = PreferenceBinding {
        read: |preferences| preferences.restore_session,
        write: |on| PreferencesUpdate {
            restore_session: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    restore.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&restore);
    let ready = SettingRow::new(STAY_READY);
    let stay_ready = PreferenceBinding {
        read: |preferences| preferences.stay_ready,
        write: |on| PreferencesUpdate {
            stay_ready: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    ready.add_control(&page.preference_switch(stay_ready), ControlName::RowTitle);
    group.add_row(&ready);
    let ask = SettingRow::new(ASK_TO_MAKE_DEFAULT);
    let ask_to_make_default = PreferenceBinding {
        read: |preferences| preferences.ask_to_make_default,
        write: |on| PreferencesUpdate {
            ask_to_make_default: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    ask.add_control(
        &page.preference_switch(ask_to_make_default),
        ControlName::RowTitle,
    );
    group.add_row(&ask);
    group
}

/// "Open `OpenXplorer` to": the folder's field, "Use current location" and
/// "Use Home".
fn startup_folder_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(STARTUP_FOLDER);
    let field = gtk::Entry::builder()
        .placeholder_text(ox_core::i18n::gettext("Home"))
        .hexpand(true)
        // 36 characters when there is room, down to 12 at a large text
        // size in a narrow window, rather than widening the page.
        .width_chars(12)
        .max_width_chars(36)
        .build();
    field.update_property(&[gtk::accessible::Property::Label(STARTUP_FOLDER.title)]);
    page.follow_preferences(glib::clone!(
        #[weak]
        field,
        move |preferences| field.set_text(&shown_folder(preferences.startup_folder.as_deref()))
    ));
    field.connect_activate(glib::clone!(
        #[weak]
        page,
        move |field| page.choose_startup_folder(&field.text())
    ));
    row.add_control(&field, ControlName::RowTitle);
    let current = parts::button(
        &ox_core::i18n::gettext("Use current location"),
        ButtonStyle::Bordered,
    );
    current.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| {
            if let Some(origin) = page.index_origin() {
                page.choose_startup_folder(&origin);
            }
        }
    ));
    row.add_control(&current, ControlName::OwnLabel);
    let home = parts::button(&ox_core::i18n::gettext("Use Home"), ButtonStyle::Bordered);
    home.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| page.choose_startup_folder("")
    ));
    row.add_control(&home, ControlName::OwnLabel);
    row.set_roomy_layout(RowLayout::ControlsBelow);
    row
}

impl SettingsPage {
    /// Saves `typed` as the startup folder, or says why it cannot be one
    /// and shows the saved folder again.
    pub(super) fn choose_startup_folder(&self, typed: &str) {
        match startup_folder_for(typed, self.index_origin().as_deref()) {
            Ok(folder) => self.save_preferences(PreferencesUpdate {
                startup_folder: Some(folder),
                ..PreferencesUpdate::default()
            }),
            Err(message) => self.report(&message),
        }
        // The field shows what is saved, also after a refusal.
        self.show_current_preferences();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that exists is kept as its location, nothing typed is
    /// Home, and a missing folder is refused with a message.
    ///
    /// parity: TAB-055
    #[test]
    fn only_a_folder_that_exists_becomes_the_startup_folder() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().to_str().expect("a UTF-8 path");

        let chosen = startup_folder_for(path, None).expect("an existing folder");
        let missing = startup_folder_for(&format!("{path}/missing"), None);

        assert_eq!(gio::File::for_uri(&chosen).path().as_deref(), Some(folder.path()));
        assert_eq!(startup_folder_for("  ", None), Ok(String::new()));
        let message = missing.expect_err("a missing folder is refused");
        assert!(message.ends_with("is not a folder that exists."), "{message}");
    }

    /// A folder on a mount that stopped answering is accepted at once, as
    /// a share is, instead of freezing Settings.
    #[test]
    fn a_folder_on_a_stalled_mount_is_accepted_at_once() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().to_str().expect("a UTF-8 path");
        let _stalled = crate::bounded_io::stall::stall(folder.path());
        let started = std::time::Instant::now();
        assert!(startup_folder_for(&format!("{path}/Projects"), None).is_ok());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }
}
