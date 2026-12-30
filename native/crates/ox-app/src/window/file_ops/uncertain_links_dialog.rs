// SPDX-License-Identifier: AGPL-3.0-only
//! The question before a folder on a share is emptied although nobody can
//! tell whether it is, or holds, a link to another folder on the server
//! (XFER-015). An SMB server shows such links as folders, and says which
//! they are only to a connection of the app's own, which needs the password
//! in the keyring, for the session or for good: as a guest, with Kerberos or
//! without a keyring the app cannot ask. Cancel is the default
//! and leaves everything as it is; the other button counts for the
//! operation.

use ox_core::ops::UncertainLinksAsker;
use ox_core::transfer::UncertainLinks;

use gtk::prelude::*;

use super::worker_question::worker_question;
use crate::dialog::Dialog;
use crate::window::BrowserWindow;
use crate::window::ButtonStyle;

/// The dialog's title.
const TITLE: &str = crate::i18n::message_id("Links to other folders?");

/// The dialog's message for `folder`.
fn question_text(folder: &UncertainLinks) -> String {
    let message = if folder.moves {
        crate::i18n::message_id(
            "OpenXplorer can’t tell whether “{name}”, or a folder in it, is a link to another folder on the \
             server. If one is, moving it also takes the files out of that other folder.",
        )
    } else {
        crate::i18n::message_id(
            "OpenXplorer can’t tell whether “{name}”, or a folder in it, is a link to another folder on the \
             server. If one is, the files in that other folder are deleted too.",
        )
    };
    ox_core::i18n::format_message(message, &[("name", &folder.name)])
}

impl BrowserWindow {
    /// An asker for the worker of one operation: the question opens the
    /// dialog over this window and waits for its answer. A question the
    /// window can no longer show leaves everything as it is.
    pub(in crate::window) fn uncertain_links_asker(&self) -> UncertainLinksAsker {
        UncertainLinksAsker::new(worker_question(
            self,
            false,
            |window, folder: UncertainLinks| async move { window.ask_about_uncertain_links(&folder).await },
        ))
    }

    /// Asks about `folder`; only the button that says so goes on.
    async fn ask_about_uncertain_links(&self, folder: &UncertainLinks) -> bool {
        let title = ox_core::i18n::gettext_static(TITLE);
        let progress = self
            .context()
            .progress_window()
            .filter(|progress| !progress.actions().is_empty());
        let dialog = match &progress {
            Some(progress) => {
                progress.show_question();
                let dialog = Dialog::new(progress, title, &question_text(folder));
                progress.group_for_questions().add_window(&dialog);
                dialog
            }
            None => Dialog::new(self, title, &question_text(folder)),
        };
        let label = if folder.moves {
            ox_core::i18n::gettext_static("Move anyway")
        } else {
            ox_core::i18n::gettext_static("Delete anyway")
        };
        // First, so it has the focus and a reflexive Enter presses it.
        dialog.add_cancel_button();
        let go_on = dialog.add_button(label, ButtonStyle::Bordered);
        dialog.open();
        let pressed = dialog.next_response().await;
        dialog.finish();
        pressed == Some(go_on)
    }
}
