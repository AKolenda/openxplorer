// SPDX-License-Identifier: AGPL-3.0-only
//! When the question of the very first start is due: whether to use Pure
//! Windows mode (`window/first_start.rs` asks it).
//!
//! It is for new users only. A start of the app that finds no settings
//! file marks the question as due, in the settings it then writes
//! (`firstStartChoiceDue`), so a start in the background or for another
//! app's Open or Save dialog keeps it for the first browsing window,
//! whenever that opens. The answer clears the mark. Settings of any
//! earlier version never hold the mark, nor does a file that cannot be
//! read, a restored file or an imported one, so none of them is ever
//! asked.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::{PreferencesUpdate, Settings, SettingsError};

use super::AppContext;
use crate::settings_store::Change;

impl AppContext {
    /// At the start of the app, before anything saves the settings: a
    /// profile without a settings file is new, and its first browsing
    /// window asks the question.
    pub(crate) fn mark_first_start(&self) {
        let file = self.settings_directory().join(Settings::FILE_NAME);
        // A link that leads nowhere is a file that cannot be read, not a
        // new profile.
        if file.exists() || file.is_symlink() {
            return;
        }
        self.imp().first_start.set(true);
        self.remember_preferences(PreferencesUpdate {
            first_start_choice_due: Some(true),
            ..PreferencesUpdate::default()
        });
    }

    /// Whether the question still waits for a window: it is due, and no
    /// window of this session has taken it.
    pub(crate) fn first_start_choice_due(&self) -> bool {
        let imp = self.imp();
        let due = imp.first_start.get() || self.settings_data().preferences.first_start_choice_due;
        due && !imp.first_start_asked.get()
    }

    /// Takes the question for one window: true at most once a session.
    pub(crate) fn take_first_start_choice(&self) -> bool {
        let due = self.first_start_choice_due();
        if due {
            self.imp().first_start_asked.set(true);
            self.imp().first_start_open.set(true);
        }
        due
    }

    /// Whether a window asks the question now, or its answer is still being
    /// saved: no window asks another question of the start meanwhile, as the
    /// answer may turn that one off.
    pub(crate) fn first_start_choice_open(&self) -> bool {
        self.imp().first_start_open.get()
    }

    /// Saves the answer off the main thread: `pure_windows` turns Pure
    /// Windows mode on as its switch in Settings does, and every window
    /// then draws the theme it set; the other answer changes no setting.
    /// Either way the question is never due again. `reply` hears the
    /// outcome.
    pub(crate) fn answer_first_start_choice(
        &self,
        pure_windows: bool,
        reply: impl FnOnce(Result<(), SettingsError>) + 'static,
    ) {
        self.imp().first_start.set(false);
        let change: Change = Box::new(move |settings: &mut Settings| {
            settings.answer_first_start_choice(pure_windows).map(|_| ())
        });
        let context = self.downgrade();
        self.change_settings(change, move |result| {
            if let Some(context) = context.upgrade() {
                context.imp().first_start_open.set(false);
                if result.is_ok() {
                    context
                        .skin()
                        .set_theme(context.settings_data().preferences.theme);
                }
            }
            reply(result);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ox_core::settings::Settings;

    use super::*;
    use crate::test_support::harness::{skin, wait_until};

    /// The application state of a start over the settings folder
    /// `directory`, once the start has looked for the settings file and
    /// its changes are saved.
    fn start(directory: &Path) -> AppContext {
        let context = AppContext::new(skin(), Settings::open(directory));
        context.mark_first_start();
        wait_until("the settings to be saved", || !context.is_saving_settings());
        context
    }

    fn file(directory: &Path) -> Option<String> {
        std::fs::read_to_string(directory.join(Settings::FILE_NAME)).ok()
    }

    /// A start without a settings file marks the question as due, in the
    /// file it writes, so a start in the background keeps it: the next
    /// start, which finds that file, still asks. One window takes it, once.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn a_start_without_a_settings_file_marks_the_question_and_keeps_it_for_a_window() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let background = start(folder.path());
        assert!(background.first_start_choice_due());
        let written = file(folder.path()).expect("the start wrote the file");
        assert!(written.contains("\"firstStartChoiceDue\": true"));
        drop(background);

        let next = start(folder.path());
        assert!(next.first_start_choice_due(), "kept for the first window");
        assert!(next.take_first_start_choice());
        assert!(!next.take_first_start_choice(), "one window, once");
        assert!(!next.first_start_choice_due());
    }

    /// Whoever has a settings file is never asked: settings of an earlier
    /// version or a restored file, a file that cannot be read, which stays
    /// as it is, a link that leads nowhere, and settings imported into a
    /// profile that had some.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn a_start_with_any_settings_file_never_marks_the_question() {
        let earlier = tempfile::tempdir().expect("a temporary folder");
        let text = r#"{"version": 2, "pins": [], "shares": [], "preferences": {"theme": "dark"}}"#;
        std::fs::write(earlier.path().join(Settings::FILE_NAME), text).expect("written");
        let context = start(earlier.path());
        assert!(
            !context.first_start_choice_due(),
            "settings of an earlier version"
        );
        assert_eq!(
            file(earlier.path()).as_deref(),
            Some(text),
            "and nothing is written"
        );

        let imported = r#"{"kind": "openxplorer-settings", "format": 1,
                           "preferences": {"showHidden": true, "firstStartChoiceDue": true}}"#;
        context.import_settings(imported.to_owned(), |result| {
            result.expect("imported");
        });
        wait_until("the import", || !context.is_saving_settings());
        assert!(context.settings_data().preferences.show_hidden);
        assert!(!context.first_start_choice_due(), "nor after an import");
        drop(context);
        assert!(
            !start(earlier.path()).first_start_choice_due(),
            "nor at the next start"
        );

        let damaged = tempfile::tempdir().expect("a temporary folder");
        let text = r#"{"preferences": {"firstStartChoiceDue": true, "#;
        std::fs::write(damaged.path().join(Settings::FILE_NAME), text).expect("written");
        assert!(
            !start(damaged.path()).first_start_choice_due(),
            "a file that cannot be read"
        );
        assert_eq!(file(damaged.path()).as_deref(), Some(text));

        let dangling = tempfile::tempdir().expect("a temporary folder");
        std::os::unix::fs::symlink(
            dangling.path().join("gone.json"),
            dangling.path().join(Settings::FILE_NAME),
        )
        .expect("a link");
        assert!(
            !start(dangling.path()).first_start_choice_due(),
            "a link that leads nowhere"
        );
    }
}
