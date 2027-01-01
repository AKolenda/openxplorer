// SPDX-License-Identifier: AGPL-3.0-only
//! Restore a copy of a previous version (PROP-025).
//!
//! Ports `restoreVersion` and the `runOperation('copy', …, 'keep-both')`
//! it ends with in `v2.0.0:desktop/ui/app.js`: the Restore dialog checks the
//! destination, then the transfer engine copies the version there with
//! Keep both, with progress and Cancel in the transfer panel, so neither
//! the live original nor the snapshot is replaced. As for every copy, a
//! failure is asked about in the progress window (OPS-047) and nothing is
//! said once it ends.
//!
//! With "Restore over the original (Windows)" on in Settings, Restore
//! copies the version back into the item's own folder instead, as Windows
//! 11's Restore does, and the item it meets there is asked about in
//! "Replace or Skip Files", as a paste is ([`BrowserWindow::restore_over_original`]).
//! The setting is off by default.

use gtk::gio::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::enumerate_folder;
use ox_core::location::parent_location;
use ox_core::ops::{run_transfer, starting_label, OperationContext, TransferRequest, STOPPED_TITLE};
use ox_core::transfer::{ConflictPolicy, TransferMode};

use crate::properties::RestoreRequest;

use super::file_ops::IncomingItems;
use super::transfer_panel::TransferKind;
use super::BrowserWindow;

/// Shown when Restore a copy is asked for while a write runs, as the
/// Python bridge refused a second `operate`.
const OPERATION_RUNNING: &str = crate::i18n::message_id("Another file operation is still running.");

impl BrowserWindow {
    /// Asks where to restore a copy of a previous version, then copies it
    /// there.
    pub(crate) fn ask_restore_destination(&self, request: &RestoreRequest) {
        let home = self.imp().locations.borrow().home_uri();
        let versions = self.context().previous_versions().clone();
        let source = request.version_uri.clone();
        let frame = request.dialog(
            versions,
            &home,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |destination| window.restore_copy(source.clone(), destination)
            ),
        );
        self.present_window_dialog(&frame);
    }

    /// Whether Restore copies a version back over its item, as "Restore
    /// over the original (Windows)" in Settings says.
    pub(crate) fn restores_over_original(&self) -> bool {
        self.context().settings_data().preferences.restore_over_original
    }

    /// Restores the version `request` asks for over the live item at
    /// `original`, as Windows 11's Restore does: the version is copied
    /// into the item's folder, and "Replace or Skip Files" asks about the
    /// item of the same name there, as for a paste. Where the item's
    /// folder may not take it, such as inside a snapshot, Restore asks
    /// for another folder as usual.
    pub(crate) fn restore_over_original(&self, request: &RestoreRequest, original: &str) {
        let versions = self.context().previous_versions().clone();
        let folder = parent_location(original).and_then(|folder| versions.restore_destination(&folder).ok());
        let Some(folder) = folder else {
            self.ask_restore_destination(request);
            return;
        };
        // A version of the very folder snapshots are kept of is the snapshot
        // itself, named "daily.0" or "snapshot": what is in it goes back
        // into the folder. Copied under its name, it would end up beside
        // the folder, which would stay as it is.
        let is_snapshot_itself =
            gio::File::for_uri(&request.version_uri).basename() != gio::File::for_uri(original).basename();
        let version = request.version_uri.clone();
        let original = original.to_owned();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let (uris, destination_folder) = if is_snapshot_itself {
                    let mut uris = Vec::new();
                    let listed = enumerate_folder(&version, |entries| {
                        uris.extend(entries.into_iter().map(|entry| entry.uri));
                    })
                    .await;
                    if let Err(error) = listed {
                        window.show_result_dialog(
                            ox_core::i18n::gettext_static(STOPPED_TITLE),
                            &error.to_string(),
                        );
                        return;
                    }
                    (uris, original)
                } else {
                    (vec![version], folder)
                };
                if uris.is_empty() {
                    return;
                }
                let incoming = IncomingItems {
                    mode: TransferMode::Copy,
                    uris,
                    destination_folder,
                };
                window.transfer_with_conflicts(incoming).await;
            }
        ));
    }

    /// Copies the version at `source` into `destination` with Keep both,
    /// then says how it went.
    pub(super) fn restore_copy(&self, source: String, destination: String) {
        // One operation at a time (OPS-024).
        if self.is_writing_files() {
            self.show_message(ox_core::i18n::gettext_static(OPERATION_RUNNING));
            return;
        }
        if self.refuses_writes() {
            return;
        }
        let request = TransferRequest {
            mode: TransferMode::Copy,
            uris: vec![source],
            destination_folder: Some(destination.clone()),
            policy: ConflictPolicy::KeepBoth,
        };
        let mut operation = OperationContext::new(self.context().write_protection());
        // OPS-047: an item that fails is asked about in the progress
        // window, as for any copy.
        operation.item_failure = Some(self.failure_asker(&operation.cancel));
        // Checked and held to the speed limit as any copy is.
        operation.copy_options = self.copy_options();
        if !self.claim_transfer_panel(
            TransferKind::Files,
            starting_label(TransferMode::Copy),
            &operation.cancel,
        ) {
            return;
        }
        let progress = self.progress_reporter(&operation.cancel);
        let verb = crate::window::transfer_panel::Verb::Copying;
        let action = crate::window::transfer_panel::Action::of(verb, &request.uris, Some(&destination));
        self.describe_operation(&operation.cancel, action);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let outcome = run_transfer(&request, &operation, progress).await;
                window.finish_archive_operation();
                window.reload_tabs_showing(&destination);
                match outcome {
                    // A copy like any other: Undo takes it away.
                    Ok(outcome) => {
                        if let Some(record) = outcome.undo {
                            window.context().record_operation(record);
                        }
                    }
                    Err(error) if error.is_cancelled() => {}
                    Err(error) => window
                        .show_result_dialog(ox_core::i18n::gettext_static(STOPPED_TITLE), &error.to_string()),
                }
            }
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::test_support::harness::{wait_for, Fixture, TestWindow};

    /// parity: OPS-024
    #[gtk::test]
    fn no_version_is_restored_while_a_file_operation_runs() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let running = test.window.begin_operation("Preparing copy…");

        test.window
            .restore_copy(fixture.uri_of("Notes 2.txt"), fixture.uri_of("Documents"));
        wait_for(Duration::from_millis(200));

        assert!(running.is_some());
        assert_eq!(test.window.shown_message_text(), OPERATION_RUNNING);
        assert!(!fixture.path("Documents/Notes 2.txt").exists());
        test.window.end_operation();
    }
}
