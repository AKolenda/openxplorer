// SPDX-License-Identifier: AGPL-3.0-only
//! Asking whether to run a program or script that is opened (OPEN-008).
//!
//! Dolphin asks "Open" or "Execute" when an executable file is opened.
//! For a script that question is a choice in Settings ("Running programs
//! and scripts"), off by default, so a script opens in its editor and
//! nothing runs. A binary or an `AppImage` the user may execute asks
//! always (#484): no viewer opens one, so opening it only led to Open
//! with. Nothing runs without the user's choice either way (OPEN-007), and
//! there is no setting that runs programs without asking. Running goes through the same
//! checks as dropping files on a program ([`super::file_drop`]): the
//! execute permission is checked again, a program on a share or a
//! removable drive asks again, and a script runs in the terminal.
//!
//! Settings' "Run installed apps' launchers on double-click", off by
//! default, makes an application's launcher run when it is opened, as
//! Windows runs a shortcut to a program (OPEN-029): an installed one (in
//! an applications folder, or a link to one) starts its app at once, and
//! one that is neither installed nor marked trusted asks the trust
//! question first, as dropping files on it does (SAFE-023).

use ox_core::entry::Entry;

use super::file_drop::{query_program, ProgramKind, ProgramTarget};
use super::BrowserWindow;
use super::ButtonStyle;
use crate::dialog::Dialog;

/// What to do with an opened item that may be a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RunChoice {
    /// Open it in its application, as any file.
    Open,
    /// Run it.
    Run(ProgramTarget),
    /// Do nothing.
    Cancel,
}

impl BrowserWindow {
    /// Whether to run `entry`, open it or do nothing: a binary the user
    /// may run, or a script when the settings ask, lets the user decide;
    /// anything else opens.
    pub(super) async fn run_or_open(&self, entry: &Entry) -> RunChoice {
        let preferences = self.context().settings_data().preferences;
        if preferences.run_installed_launchers {
            if let Some(launcher) = query_program(entry)
                .await
                .filter(|program| program.kind == ProgramKind::Launcher)
            {
                return RunChoice::Run(launcher);
            }
        }
        let Some(program) = query_program(entry)
            .await
            .filter(|program| asks_to_run(program.kind, preferences.ask_to_run_programs))
        else {
            return RunChoice::Open;
        };
        let message = ox_core::i18n::format_message(
            "“{name}” is a program or script. Run it, or open it in its application?",
            &[("name", &program.name)],
        );
        let dialog = Dialog::new(self, &ox_core::i18n::gettext("Run this program?"), &message);
        dialog.add_cancel_button();
        // Open is first and primary, so Enter never runs it by accident.
        let open = dialog.add_button(&ox_core::i18n::gettext("Open"), ButtonStyle::Accent);
        let run = dialog.add_button(&ox_core::i18n::gettext("Run"), ButtonStyle::Bordered);
        dialog.open();
        let answer = dialog.next_response().await;
        dialog.finish();
        match answer {
            Some(choice) if choice == open => RunChoice::Open,
            Some(choice) if choice == run => RunChoice::Run(program),
            _ => RunChoice::Cancel,
        }
    }
}

/// Whether opening a program of `kind` asks to run it: a binary always,
/// since no application opens one; a script or a launcher only when
/// `asked_for` (Settings' "Running programs and scripts").
fn asks_to_run(kind: ProgramKind, asked_for: bool) -> bool {
    match kind {
        ProgramKind::Binary => true,
        ProgramKind::Script | ProgramKind::Launcher => asked_for,
    }
}
