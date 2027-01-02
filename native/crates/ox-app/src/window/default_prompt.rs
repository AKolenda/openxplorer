// SPDX-License-Identifier: AGPL-3.0-only
//! The prompt to make the app the default file explorer: once per start,
//! in the first window, after its first frame is on screen, so the start
//! is no slower ([`crate::startup_trace`] measures the same), and only
//! while another app opens folders.
//!
//! The question is a [`Dialog`] over the window, an alert for screen
//! readers. "Make default" (the primary button, which has the focus)
//! takes every route Make default can take: folders and SMB links, ZIP
//! files, Show in folder, and other apps' Open and Save dialogs where they
//! can be sent, not inside Flatpak. "Remind me later", Escape and closing
//! wait 14 days; "Don't ask again" turns General ▸ Start up's
//! setting off. A start for Settings or another app's Open or Save dialog
//! never asks, nor does Pure Windows mode, as Windows 11 File Explorer
//! never does. The window's file list has the keyboard again afterwards.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use ox_core::integration::ZipAssociation;

use super::BrowserWindow;
use crate::dialog::Dialog;
use crate::integration::{DefaultPromptStatus, MakeDefaultChoice};
use crate::window::ButtonStyle;

/// The question.
const TITLE: &str = crate::i18n::message_id("Make OpenXplorer your default file explorer?");

/// What Make default takes, where Open and Save dialogs can be sent.
const MESSAGE: &str = crate::i18n::message_id(
    "OpenXplorer can open your folders, network (SMB) links, ZIP files, “Show in folder” requests, and \
     other apps' Open and Save dialogs — just like File Explorer on Windows. You can undo this any time \
     in Settings → Default apps.",
);

/// What Make default takes inside Flatpak, where the dialogs cannot be
/// sent.
const MESSAGE_WITHOUT_DIALOGS: &str = crate::i18n::message_id(
    "OpenXplorer can open your folders, network (SMB) links, ZIP files, and “Show in folder” requests. You \
     can undo this any time in Settings → Default apps.",
);

/// The question's text for `status`.
fn message(status: DefaultPromptStatus) -> &'static str {
    ox_core::i18n::gettext_static(if status.dialogs_available {
        MESSAGE
    } else {
        MESSAGE_WITHOUT_DIALOGS
    })
}

/// Every route Make default can take; the dialogs are skipped where they
/// cannot be sent.
const EVERY_ROUTE: MakeDefaultChoice = MakeDefaultChoice {
    zip: ZipAssociation::Included,
    show_in_folder: true,
    file_dialogs: true,
};

impl BrowserWindow {
    /// While the prompt is due this session, offers it once the window's
    /// first frame is on screen and the main loop is idle.
    pub(super) fn follow_default_prompt(&self) {
        if !self.context().default_prompt_due() && !self.context().first_start_choice_due() {
            return;
        }
        let pending = Rc::new(Cell::new(true));
        let offer = move |window: &Self| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
            let stored = Rc::clone(&handler);
            let pending = Rc::clone(&pending);
            let weak = window.downgrade();
            let id = clock.connect_after_paint(move |clock| {
                if let Some(id) = stored.take() {
                    clock.disconnect(id);
                }
                if !pending.replace(false) {
                    return;
                }
                let weak = weak.clone();
                glib::idle_add_local_full(glib::Priority::LOW, move || {
                    if let Some(window) = weak.upgrade() {
                        window.offer_default_prompt_once_active();
                    }
                    glib::ControlFlow::Break
                });
            });
            handler.set(Some(id));
            window.queue_draw();
        };
        if self.is_mapped() {
            offer(self);
        } else {
            let once: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
            let stored = Rc::clone(&once);
            let id = self.connect_map(move |window| {
                if let Some(id) = stored.take() {
                    window.disconnect(id);
                }
                offer(window);
            });
            once.set(Some(id));
        }
    }

    /// Offers the prompt once the window has the focus: a start that
    /// reopens several windows shows the one that was in front last, which
    /// then has the keyboard, and the prompt is its.
    fn offer_default_prompt_once_active(&self) {
        if self.is_active() {
            self.offer_start_questions();
            return;
        }
        let once: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        let stored = Rc::clone(&once);
        let id = self.connect_is_active_notify(move |window| {
            if !window.is_active() {
                return;
            }
            if let Some(id) = stored.take() {
                window.disconnect(id);
            }
            window.offer_start_questions();
        });
        once.set(Some(id));
    }

    /// Asks what a start has to ask, one question at a time: a new user
    /// first chooses how the app looks and works
    /// (`window/first_start.rs`), and the prompt to make the app the
    /// default follows that answer, never beside it.
    pub(super) fn offer_start_questions(&self) {
        if self.offer_first_start_choice() {
            return;
        }
        if self.context().default_prompt_due() {
            // The read shows the question by itself.
            let _ = self.offer_default_prompt();
        }
    }

    /// Offers the prompt in this window, when it is due this session and
    /// asking is on and not snoozed: reads off the main thread whether the
    /// app opens folders already, and asks only when it does not. Another
    /// app's Open or Save dialog never asks, and keeps every later window
    /// of this session from asking; a window with a question already open
    /// leaves it for the next start. Returns the read while one runs.
    pub(crate) fn offer_default_prompt(&self) -> Option<glib::JoinHandle<()>> {
        let context = self.context();
        if self.is_file_dialog() {
            context.skip_default_prompt();
            return None;
        }
        // It stays due, and follows the answer.
        if context.first_start_choice_open() {
            return None;
        }
        if !context.take_default_prompt(crate::app_context::default_prompt_now()) || self.has_open_question()
        {
            return None;
        }
        let integration = context.desktop_integration().clone();
        let window = self.downgrade();
        Some(glib::spawn_future_local(async move {
            let Some(status) = integration.default_prompt_status().await else {
                return;
            };
            match window.upgrade() {
                // Asking may have been turned off while the read ran.
                Some(window)
                    if !status.is_default
                        && !window.has_open_question()
                        && window
                            .context()
                            .may_ask_to_make_default(crate::app_context::default_prompt_now()) =>
                {
                    window.ask_to_make_default(status);
                }
                _ => {}
            }
        }))
    }

    /// Whether a dialog shows over the window, as a window or on its
    /// layer.
    pub(super) fn has_open_question(&self) -> bool {
        let over_window = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|toplevel| toplevel.downcast::<gtk::Window>().ok())
            .any(|toplevel| {
                toplevel.is_visible() && toplevel.transient_for().as_ref() == Some(self.upcast_ref())
            });
        over_window || self.dialog_layer().shown().is_some()
    }

    /// Asks the question and carries out its answer.
    fn ask_to_make_default(&self, status: DefaultPromptStatus) {
        let dialog = Dialog::new(self, ox_core::i18n::gettext_static(TITLE), message(status));
        dialog.make_alert();
        let make_default = dialog.add_button(&ox_core::i18n::gettext("Make default"), ButtonStyle::Accent);
        dialog.add_button(&ox_core::i18n::gettext("Remind me later"), ButtonStyle::Bordered);
        let never = dialog.add_button(&ox_core::i18n::gettext("Don't ask again"), ButtonStyle::Bordered);
        dialog.open_on_primary_button();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let answer = dialog.next_response().await;
            if answer.is_some() {
                dialog.finish();
            }
            let Some(window) = window.upgrade() else {
                return;
            };
            let context = window.context();
            match answer {
                Some(button) if button == make_default => window.make_default_from_prompt(),
                Some(button) if button == never => context.stop_asking_to_make_default(),
                // Remind me later, Escape or closing the dialog.
                _ => context.snooze_default_prompt(crate::app_context::default_prompt_now()),
            }
            window.folder_pane().focus_view();
        });
    }

    /// Make default with every route, then says how it went in the toast,
    /// as Settings ▸ Default apps does.
    fn make_default_from_prompt(&self) {
        let integration = self.context().desktop_integration().clone();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let outcome = integration.make_default(EVERY_ROUTE).await;
            let Some(window) = window.upgrade() else {
                return;
            };
            match outcome {
                Ok(outcome) if outcome.is_done() => window.show_info(&outcome.message()),
                Ok(outcome) => window.show_message(&outcome.message()),
                Err(error) => window.show_message(&error.to_string()),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex, PoisonError};

    use gtk::glib;
    use gtk::prelude::*;
    use ox_core::integration::{MimeType, Sandbox, APP_ID};
    use ox_core::settings::PreferencesUpdate;

    use crate::app_context::DEFAULT_PROMPT_SNOOZE_SECONDS as SNOOZE_SECONDS;
    use crate::dialog::Dialog;
    use crate::integration::{DesktopIntegration, IntegrationFolders, MimeBackend};
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};
    use crate::window::tests::file_ops_support::{dialog_over, open_dialog, wait_for_no_dialog};

    /// The file manager every type starts with.
    const DOLPHIN: &str = "org.kde.dolphin.desktop";

    /// A window whose default applications live in memory, with the
    /// prompt due as at a start.
    struct PromptTest {
        test: TestWindow,
        handlers: Arc<Mutex<BTreeMap<MimeType, String>>>,
        _fixture: Fixture,
        /// Holds the integration's records and session files.
        root: tempfile::TempDir,
    }

    impl PromptTest {
        /// Every type opens in Dolphin.
        fn open(sandbox: Sandbox) -> Self {
            let fixture = Fixture::standard();
            let (backend, handlers) = MimeBackend::in_memory(DOLPHIN);
            let root = tempfile::tempdir().expect("a temporary folder");
            let folders = IntegrationFolders::inside(root.path());
            let test = TestWindow::open_prepared(&fixture.uri(), |context| {
                let integration = match sandbox {
                    Sandbox::Host => DesktopIntegration::with_mime_backend(&folders, sandbox, backend),
                    // No Background portal answers in the test session.
                    Sandbox::Flatpak => {
                        DesktopIntegration::in_flatpak(&folders, backend, "org.example.NoPortal")
                    }
                };
                context.use_desktop_integration(integration);
            });
            test.wait_for_listing("the folder");
            Self {
                test,
                handlers,
                _fixture: fixture,
                root,
            }
        }

        fn handler(&self, mime_type: MimeType) -> String {
            let handlers = self.handlers.lock().unwrap_or_else(PoisonError::into_inner);
            handlers.get(&mime_type).cloned().unwrap_or_default()
        }

        /// Arms the prompt as a start does, offers it and waits for the
        /// read of the defaults; true when the window took it.
        fn offer(&self) -> bool {
            self.test.context.arm_default_prompt();
            let Some(read) = self.test.window.offer_default_prompt() else {
                return false;
            };
            let done = Rc::new(Cell::new(false));
            let finished = Rc::clone(&done);
            glib::spawn_future_local(async move {
                let _ = read.await;
                finished.set(true);
            });
            wait_until("the defaults to be read", || done.get());
            true
        }

        /// The prompt, once it shows.
        fn prompt(&self) -> Dialog {
            open_dialog(&self.test)
        }

        fn snooze_until(&self) -> u64 {
            self.test
                .context
                .settings_data()
                .preferences
                .default_prompt_snooze_until
        }

        /// The portal configuration Open and Save dialogs are enabled in.
        fn portal_file(&self) -> std::path::PathBuf {
            self.root
                .path()
                .join("config/xdg-desktop-portal/kde-portals.conf")
        }

        /// Gives everything back, so Show in folder is not left answering
        /// on the test session's bus.
        fn restore(&self) {
            let integration = self.test.context.desktop_integration().clone();
            let done = Rc::new(Cell::new(false));
            let finished = Rc::clone(&done);
            glib::spawn_future_local(async move {
                let _ = integration.restore_previous().await;
                finished.set(true);
            });
            wait_until("the handlers to be given back", || done.get());
        }
    }

    /// The prompt is an alert with the question, what Make default
    /// takes and its three answers, Make default focused; Make default
    /// takes every route: folders, SMB links, ZIP files and other apps'
    /// Open and Save dialogs. It asks once a session, and no more once
    /// the app is the default.
    #[gtk::test]
    fn make_default_takes_every_route() {
        let prompt_test = PromptTest::open(Sandbox::Host);
        assert!(prompt_test.offer());
        let prompt = prompt_test.prompt();
        assert_eq!(
            prompt.title_text(),
            "Make OpenXplorer your default file explorer?"
        );
        assert_eq!(
            prompt.message_text(),
            "OpenXplorer can open your folders, network (SMB) links, ZIP files, “Show in folder” \
             requests, and other apps' Open and Save dialogs — just like File Explorer on Windows. You \
             can undo this any time in Settings → Default apps."
        );
        assert_eq!(
            prompt.button_labels(),
            ["Make default", "Remind me later", "Don't ask again"]
        );
        assert_eq!(prompt.accessible_role(), gtk::AccessibleRole::AlertDialog);
        let focus = gtk::prelude::GtkWindowExt::focus(&prompt).and_downcast::<gtk::Button>();
        assert_eq!(
            focus.and_then(|button| button.label()).as_deref(),
            Some("Make default"),
            "Enter makes the app the default"
        );
        assert!(!prompt_test.test.context.default_prompt_due(), "once a session");

        prompt.press_primary();
        wait_for_no_dialog(&prompt_test.test);
        wait_until("the app to open every route", || {
            prompt_test.handler(MimeType::Zip) == APP_ID
        });
        for mime_type in [MimeType::Directory, MimeType::SmbLink, MimeType::Zip] {
            assert_eq!(prompt_test.handler(mime_type), APP_ID, "{mime_type:?}");
        }
        wait_until("the dialogs to be sent here", || {
            prompt_test.portal_file().is_file()
        });
        assert!(
            prompt_test
                .test
                .context
                .settings_data()
                .preferences
                .ask_to_make_default,
            "it stays on: it asks again only if another app takes the folders back"
        );
        assert!(prompt_test.test.window.folder_pane().has_keyboard_focus());

        assert!(prompt_test.offer(), "a later start reads the defaults again");
        assert!(dialog_over(&prompt_test.test).is_none(), "and asks no more");
        prompt_test.restore();
    }

    /// Remind me later, and Escape, keep the prompt away for 14 days; Don't
    /// ask again turns the Start up setting off, which Pure Windows mode
    /// also does. The file list has the keyboard again after each.
    #[gtk::test]
    fn remind_me_later_waits_two_weeks_and_dont_ask_again_stops_asking() {
        let prompt_test = PromptTest::open(Sandbox::Host);
        let context = &prompt_test.test.context;
        let before = crate::app_context::default_prompt_now();
        assert!(prompt_test.offer());
        prompt_test.prompt().press("Remind me later");
        wait_until("the snooze to be saved", || prompt_test.snooze_until() != 0);
        let after = crate::app_context::default_prompt_now();
        assert!((before + SNOOZE_SECONDS..=after + SNOOZE_SECONDS).contains(&prompt_test.snooze_until()));
        assert_eq!(
            prompt_test.handler(MimeType::Directory),
            DOLPHIN,
            "nothing changed"
        );
        assert!(prompt_test.test.window.folder_pane().has_keyboard_focus());
        assert!(!prompt_test.offer(), "not while snoozed");
        context.arm_default_prompt();
        assert!(
            context.take_default_prompt(prompt_test.snooze_until()),
            "it asks again once the 14 days are over"
        );

        prompt_test.test.change_preferences(&PreferencesUpdate {
            default_prompt_snooze_until: Some(0),
            ..PreferencesUpdate::default()
        });
        assert!(prompt_test.offer());
        // Escape closes the dialog, as Remind me later.
        prompt_test.prompt().close();
        wait_until("Escape to snooze it", || prompt_test.snooze_until() != 0);

        prompt_test.test.change_preferences(&PreferencesUpdate {
            default_prompt_snooze_until: Some(0),
            ..PreferencesUpdate::default()
        });
        assert!(prompt_test.offer());
        prompt_test.prompt().press("Don't ask again");
        wait_until("asking to be turned off", || {
            !context.settings_data().preferences.ask_to_make_default
        });
        assert!(!prompt_test.offer(), "never again");
        assert!(prompt_test.test.window.folder_pane().has_keyboard_focus());

        // Pure Windows mode turns asking off too, as Windows never asks.
        let windows = ox_core::settings::WINDOWS_SETTINGS
            .iter()
            .find(|setting| setting.key == "askToMakeDefault")
            .expect("asking is a Pure Windows mode setting");
        assert_eq!((windows.windows)(), serde_json::Value::Bool(false));
    }

    /// The prompt does not ask while the app opens folders already, and
    /// inside Flatpak promises no Open and Save dialogs, which Make
    /// default leaves alone there.
    #[gtk::test]
    fn the_prompt_asks_only_while_another_app_opens_folders() {
        let prompt_test = PromptTest::open(Sandbox::Host);
        {
            let mut handlers = prompt_test
                .handlers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for mime_type in MimeType::FOLDER_TYPES {
                handlers.insert(mime_type, APP_ID.to_owned());
            }
        }
        assert!(prompt_test.offer());
        assert!(dialog_over(&prompt_test.test).is_none(), "already the default");

        let flatpak = PromptTest::open(Sandbox::Flatpak);
        assert!(flatpak.offer());
        let prompt = flatpak.prompt();
        assert_eq!(
            prompt.message_text(),
            "OpenXplorer can open your folders, network (SMB) links, ZIP files, and “Show in folder” \
             requests. You can undo this any time in Settings → Default apps."
        );
        prompt.press("Make default");
        wait_until("the app to open folders", || {
            flatpak.handler(MimeType::Directory) == APP_ID
        });
        wait_until("the outcome to be told", || {
            !flatpak.test.window.shown_message_text().is_empty()
        });
        assert!(!flatpak.portal_file().exists(), "no dialogs inside Flatpak");
        flatpak.restore();
    }
}
