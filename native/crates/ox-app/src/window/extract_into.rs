// SPDX-License-Identifier: AGPL-3.0-only
//! Extract all… into the folder the dialog names (ARC-009, ARC-011), as
//! Windows Explorer extracts:
//!
//! - A folder that does not exist yet is created, with any missing
//!   parents, and receives the archive's contents. An archive holding one
//!   top-level folder of the same name gives that folder, not
//!   `tidewater/tidewater`.
//! - An existing folder (`Downloads`) receives the contents directly. The
//!   archive is unpacked into a private hidden folder inside it first,
//!   with every safety check of the extractor; then its items are moved
//!   in through the usual name-conflict question (Replace, Skip, Keep
//!   both), so nothing is replaced without asking. The private folder is
//!   removed afterwards, with whatever the user chose to skip.
//!
//! Either way Undo takes the extracted items away again, as Undo Copy
//! (OPS-029). The extraction shows in the transfer panel, and the result
//! is shown in the tab it started from if that is still in front, else
//! in a new tab, or its folder is listed again. Cancel just stops, with
//! no message, as in Windows Explorer.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::archive::{
    lift_same_named_folder, private_extraction_name, ArchiveError, ExtractedFolder, ExtractionRequest,
    ZipExtractor,
};
use ox_core::gio_node::GioNode;
use ox_core::location::{parent_location, validate_name};
use ox_core::ops::UndoRecord;
use ox_core::transfer::{Cancellation, Node, TransferMode};

use crate::archive_view::{extraction_failure_text, ArchiveTarget, ExtractionChoice, EXTRACTION_STOPPED};

use super::archive_actions::OPERATION_RUNNING;
use super::file_ops::{IncomingItems, OperationStart};
use super::session::{TabId, TabPlacement};
use super::transfer_panel::TransferKind;
use super::BrowserWindow;

/// Shown in the transfer panel while the archive is checked.
const PREPARING: &str = crate::i18n::message_id("Preparing extraction…");

/// The folder field names a file.
const NOT_A_FOLDER: &str =
    crate::i18n::message_id("A file with that name is already there. Choose a folder to extract to.");

/// What the dialog's folder is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Nothing has the name yet: it is created.
    Missing,
    /// An existing folder: the contents go into it.
    Folder,
    /// A file or something else: refused.
    Other,
}

/// Looks `uri` up, following a symlinked folder as a folder.
async fn target_of(uri: &str) -> Result<Target, String> {
    let queried = gio::File::for_uri(uri)
        .query_info_future(
            gio::FILE_ATTRIBUTE_STANDARD_TYPE,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await;
    match queried {
        Ok(info) if info.file_type() == gio::FileType::Directory => Ok(Target::Folder),
        Ok(_) => Ok(Target::Other),
        Err(error) if error.matches(gio::IOErrorEnum::NotFound) => Ok(Target::Missing),
        Err(error) => Err(ox_core::system_error::message_of(&error)),
    }
}

/// The URIs of the items directly inside `folder`. Blocking.
fn children_of(folder: &str) -> Result<Vec<String>, glib::Error> {
    let folder = gio::File::for_uri(folder);
    let children = folder.enumerate_children(
        gio::FILE_ATTRIBUTE_STANDARD_NAME,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    )?;
    let mut uris = Vec::new();
    while let Some(info) = children.next_file(gio::Cancellable::NONE)? {
        uris.push(folder.child(info.name()).uri().to_string());
    }
    Ok(uris)
}

/// Creates `folder` and its missing parents; an existing one is fine.
/// Blocking.
fn make_folder(folder: &str) -> Result<(), glib::Error> {
    match gio::File::for_uri(folder).make_directory_with_parents(gio::Cancellable::NONE) {
        Err(error) if !error.matches(gio::IOErrorEnum::Exists) => Err(error),
        _ => Ok(()),
    }
}

/// The last part of `uri`, decoded, as a name.
fn last_name(uri: &str) -> Option<String> {
    gio::File::for_uri(uri)
        .basename()
        .and_then(|name| name.to_str().map(str::to_owned))
}

impl BrowserWindow {
    /// Extracts `archive` where the user chose (see the module).
    pub(super) fn extract_archive(
        &self,
        archive: &ArchiveTarget,
        choice: ExtractionChoice,
        origin: Option<TabId>,
    ) {
        // The dialog may have stayed open while another write or an
        // update began.
        if !self.may_start_archive_operation() {
            return;
        }
        // Folders are made before the panel shows and items moved in and
        // the private folder removed after: no drive is formatted until
        // all of it is done (DEV-012).
        let writing = self.context().hold_write();
        let start = self.operation_start();
        let archive = archive.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let _writing = writing;
                let result = match target_of(&choice.target_uri).await {
                    Ok(Target::Missing) => window.extract_into_new_folder(&archive, &choice).await,
                    Ok(Target::Folder) => {
                        window
                            .extract_into_existing_folder(&archive, &choice, &start)
                            .await
                    }
                    Ok(Target::Other) => Err(ox_core::i18n::gettext_static(NOT_A_FOLDER).to_owned()),
                    Err(message) => Err(message),
                };
                match result {
                    Ok(Some(shown)) => window.conclude_extraction(&shown, &choice, origin, &start),
                    // Windows Explorer says nothing after Cancel.
                    Ok(None) => {}
                    Err(text) => {
                        window.show_result_dialog(ox_core::i18n::gettext_static(EXTRACTION_STOPPED), &text);
                    }
                }
            }
        ));
    }

    /// Creates the chosen folder and extracts into it. Returns the folder
    /// to show, or `None` when the user cancelled.
    async fn extract_into_new_folder(
        &self,
        archive: &ArchiveTarget,
        choice: &ExtractionChoice,
    ) -> Result<Option<String>, String> {
        let target = &choice.target_uri;
        let parent =
            parent_location(target).ok_or_else(|| ox_core::i18n::gettext_static(NOT_A_FOLDER).to_owned())?;
        let name = last_name(target).unwrap_or_default();
        let name = validate_name(&name)
            .map_err(|error| error.to_string())?
            .to_owned();
        let missing_parent = parent.clone();
        gio::spawn_blocking(move || make_folder(&missing_parent))
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            .map_err(|error| ox_core::system_error::message_of(&error))?;
        let request = ExtractionRequest {
            archive_uri: archive.uri.clone(),
            destination_uri: parent,
            folder_name: name,
        };
        let extracted = match self.run_extraction(request, |extractor| extractor).await? {
            Err(error) if error.is_cancelled() => return Ok(None),
            extracted => extracted.map_err(|error| extraction_failure_text(&error))?,
        };
        let lifted = gio::spawn_blocking(move || lift_same_named_folder(extracted))
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        self.remember_extraction(&lifted.uri);
        Ok(Some(lifted.uri))
    }

    /// Extracts into a private folder inside the chosen one, then moves
    /// the items in with the name-conflict question. Returns the folder
    /// to show, or `None` when the user cancelled.
    async fn extract_into_existing_folder(
        &self,
        archive: &ArchiveTarget,
        choice: &ExtractionChoice,
        start: &OperationStart,
    ) -> Result<Option<String>, String> {
        let target = choice.target_uri.clone();
        let private = private_extraction_name().map_err(|error| error.to_string())?;
        let request = ExtractionRequest {
            archive_uri: archive.uri.clone(),
            destination_uri: target.clone(),
            folder_name: private,
        };
        // Errors name the chosen folder, not the private one.
        let extracted = match self
            .run_extraction(request, ZipExtractor::into_existing_folder)
            .await?
        {
            Err(error) if error.is_cancelled() => return Ok(None),
            extracted => extracted.map_err(|error| extraction_failure_text(&error))?,
        };
        let staging = extracted.uri.clone();
        let listed = staging.clone();
        let items = gio::spawn_blocking(move || children_of(&listed))
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        let uris = match items {
            Ok(uris) => uris,
            Err(error) => {
                self.discard_private_folder(staging).await;
                return Err(ox_core::system_error::message_of(&error));
            }
        };
        self.await_items(&uris, start.clone());
        let moved = uris.is_empty()
            || self
                .move_extracted_items(
                    IncomingItems {
                        mode: TransferMode::Move,
                        uris,
                        destination_folder: target.clone(),
                    },
                    &archive.uri,
                )
                .await
                .is_some_and(|outcome| !outcome.result.cancelled);
        self.discard_private_folder(staging).await;
        Ok(moved.then_some(target))
    }

    /// Remembers the extraction that made the folder at `uri` for Undo, as
    /// Windows' Undo of Extract All is an Undo Copy: it takes the folder
    /// away to the Recycle Bin, asking first when something in it changed
    /// since (OPS-030), and Redo brings it back. A folder the dialog's
    /// path needed above it stays.
    pub(super) fn remember_extraction(&self, uri: &str) {
        self.context().record_operation(UndoRecord::Copy {
            copies: vec![uri.to_owned()],
        });
    }

    /// Removes the private folder of an extraction into an existing
    /// folder, with anything the user chose to skip. Never follows links.
    async fn discard_private_folder(&self, uri: String) {
        let removed = gio::spawn_blocking(move || GioNode::new(&uri).delete_staging(None))
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if let Err(error) = removed {
            self.show_message(&ox_core::i18n::format_message(
                "Could not remove the extraction's temporary folder: {error}",
                &[("error", &error.to_string())],
            ));
        }
    }

    /// Runs `request` with the transfer panel and the window's progress,
    /// with the extractor that `adjust` makes of the window's, for example
    /// one extracting only some members. A password-protected ZIP asks for
    /// its password and runs again (`archive_password`); Cancel there is
    /// [`ArchiveError::Cancelled`].
    ///
    /// # Errors
    ///
    /// Why it did not start: an operation that began after the caller's
    /// check holds the panel.
    pub(super) async fn run_extraction(
        &self,
        request: ExtractionRequest,
        adjust: impl Fn(ZipExtractor) -> ZipExtractor,
    ) -> Result<Result<ExtractedFolder, ArchiveError>, String> {
        let refusal = std::cell::RefCell::new(None);
        let archive_uri = request.archive_uri.clone();
        let extracted = self
            .with_archive_password(&archive_uri, |password| {
                let request = request.clone();
                let adjust = &adjust;
                let refusal = &refusal;
                async move {
                    let cancel = Cancellation::new();
                    let label = ox_core::i18n::gettext_static(PREPARING);
                    if !self.claim_transfer_panel(TransferKind::Archive, label, &cancel) {
                        refusal.replace(Some(ox_core::i18n::gettext_static(OPERATION_RUNNING).to_owned()));
                        return Err(ArchiveError::Cancelled);
                    }
                    self.update_archive_actions();
                    let mut extractor = adjust(
                        self.zip_extractor()
                            .with_progress(self.progress_reporter(&cancel)),
                    );
                    if let Some(password) = password {
                        extractor = extractor.with_password(password);
                    }
                    self.describe_extraction(&cancel, &request);
                    #[cfg(test)]
                    crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
                    let extracted = extractor.extract_in_background(request, cancel).await;
                    self.finish_archive_operation();
                    extracted
                }
            })
            .await;
        match refusal.take() {
            Some(refusal) => Err(refusal),
            None => Ok(extracted),
        }
    }

    /// Shows `shown` (the extracted folder), or lists the chosen folder's
    /// parent again (ARC-011). Success is not mentioned, as in Windows
    /// Explorer. The folder opens in a tab behind the one in front when the
    /// user moved on since `start`, or has a menu open or types a name.
    fn conclude_extraction(
        &self,
        shown: &str,
        choice: &ExtractionChoice,
        origin: Option<TabId>,
        start: &OperationStart,
    ) {
        if choice.show_result && self.current_uri().as_deref() == Some(shown) {
            // Already in front: listing it again shows the new items.
            self.reload_tabs_showing(shown);
        } else if choice.show_result {
            let active = self.imp().session.borrow().active_id();
            let opened = if self.is_in_use_since(start) {
                self.open_tab(shown, TabPlacement::Background)
            } else if origin.is_some() && origin == active {
                self.navigate(shown)
            } else {
                self.add_tab(shown)
            };
            if let Err(error) = opened {
                self.show_message(&error.to_string());
            }
        } else {
            let listed = parent_location(shown).unwrap_or_else(|| shown.to_owned());
            self.reload_tabs_showing(&listed);
            self.reload_tabs_showing(shown);
        }
    }
}
