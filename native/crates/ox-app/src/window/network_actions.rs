// SPDX-License-Identifier: AGPL-3.0-only
//! The window's network and device commands: Map network drive, Keep
//! in Network, Remove saved location, Open in new window, Sign out,
//! Disconnect, Eject and Safely remove. Network discovers computers when
//! it is listed ([`super::loading`]).
//!
//! Ports `connectDialog`, `removeBookmark` and the Keep in Network item of
//! `networkLocationMenu` in `v2.0.0:desktop/ui/app.js`, and
//! `connect` and `after_connect` in `v2.0.0:desktop/winspace.py`. Sign out is in
//! [`super::network_sign_out`], the device commands in
//! [`super::mounting`].

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::network::{connect_share, ConnectedShare};
use ox_core::settings::{BookmarkAction, BookmarkKind, BookmarkRequest, SettingsError};

use crate::devices::Removal;
use crate::dialogs::{
    drive_letter, map_network_dialog_with, network_location_dialog, MapRequest, ShareKeeping,
};
use crate::network::user_recent_servers;
use crate::places::network_row;
use crate::settings_store::Change;
use crate::window::Dialog;

use super::actions::{plain_action, text_action};
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Finish's label while Map network drive connects.
const CONNECTING: &str = crate::i18n::message_id("Connecting…");

/// A settings change that adds or removes the share `uri` under Network.
fn share_change(action: BookmarkAction, uri: String, label: String) -> Change {
    Box::new(move |settings| {
        let request = BookmarkRequest::new(uri, label);
        settings.bookmark(action, BookmarkKind::Share, &request)
    })
}

/// Which connect dialog opens: Map network drive or Add a network
/// location.
#[derive(Debug, Clone, Copy)]
enum ConnectDialog {
    /// Windows 11's Map network drive.
    MapNetworkDrive,
    /// The Type list, starting at a web address.
    AddNetworkLocation,
}

/// Adds a mapped folder to the recent servers GTK's Other Locations and
/// Files suggest (NET-019), off the main thread. A failure only costs the
/// suggestion.
fn add_recent_server(share: &ConnectedShare) {
    let Some(servers) = user_recent_servers() else {
        return;
    };
    let (uri, label) = (share.uri.clone(), share.label.clone());
    glib::spawn_future_local(async move {
        let added = gio::spawn_blocking(move || servers.add(&uri, &label)).await;
        if let Ok(Err(error)) = added {
            glib::g_warning!(
                ox_core::LOG_DOMAIN,
                "Could not update the recent servers: {error}"
            );
        }
    });
}

impl BrowserWindow {
    /// Adds the network and device actions.
    pub(super) fn install_network_actions(&self) {
        self.add_action_entries([
            plain_action(
                WindowAction::MapNetworkLocation,
                BrowserWindow::open_map_network_dialog,
            ),
            plain_action(
                WindowAction::AddNetworkLocation,
                BrowserWindow::open_network_location_dialog,
            ),
            text_action(WindowAction::KeepInNetwork, BrowserWindow::keep_in_network),
            text_action(
                WindowAction::RemoveSavedLocation,
                BrowserWindow::remove_saved_location,
            ),
            text_action(WindowAction::OpenWindow, BrowserWindow::open_in_new_window),
            text_action(WindowAction::SignOut, BrowserWindow::sign_out_of_server),
            text_action(WindowAction::Disconnect, |window, uri| {
                window.remove_drive(uri, Removal::Disconnect);
            }),
            text_action(WindowAction::Eject, |window, uri| {
                window.remove_drive(uri, Removal::Eject);
            }),
            text_action(WindowAction::SafelyRemove, |window, uri| {
                window.remove_drive(uri, Removal::SafelyRemove);
            }),
        ]);
    }

    /// Map network drive: asks for a share, then connects it.
    fn open_map_network_dialog(&self) {
        self.open_connect_dialog(ConnectDialog::MapNetworkDrive);
    }

    /// "Add a network location": the same dialog at a web address.
    fn open_network_location_dialog(&self) {
        self.open_connect_dialog(ConnectDialog::AddNetworkLocation);
    }

    /// Opens the connect dialog `kind` names, connecting what it asks for.
    fn open_connect_dialog(&self, kind: ConnectDialog) {
        let on_connect = glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |dialog: &Dialog, request: MapRequest| window.connect_mapped_share(dialog, request)
        );
        let dialog = match kind {
            ConnectDialog::MapNetworkDrive => {
                let network = self.network_locations();
                let taken: Vec<&str> = network
                    .iter()
                    .filter_map(|row| drive_letter(&row.label))
                    .collect();
                let with_letters = self.context().settings_data().preferences.show_drive_letters;
                map_network_dialog_with(self, &taken, with_letters, on_connect)
            }
            ConnectDialog::AddNetworkLocation => network_location_dialog(self, on_connect),
        };
        dialog.open();
    }

    /// Mounts the share `request` names and checks it is a folder, with
    /// "Connecting…" meanwhile; an error stays in `dialog`. Closing the
    /// dialog cancels the connection and ignores a late success.
    fn connect_mapped_share(&self, dialog: &Dialog, request: MapRequest) {
        let prompts = self.network().prompts().clone();
        let signing_out = self.context().network().sign_out_registry();
        let window = self.downgrade();
        let form = dialog.downgrade();
        dialog.run(ox_core::i18n::gettext_static(CONNECTING), async move {
            let connected = connect_share(
                &prompts,
                &signing_out,
                &request.address,
                &request.label,
                request.credentials,
            )
            .await;
            let (Some(window), Some(dialog)) = (window.upgrade(), form.upgrade()) else {
                return;
            };
            match connected {
                Ok(share) => {
                    let label = request.label_for(&share.label);
                    let share = ConnectedShare { label, ..share };
                    window.keep_mapped_share(&dialog, share, request.keeping);
                }
                Err(error) => dialog.show_error(&error.to_string()),
            }
        });
    }

    /// The share is connected, and its mount resumed indexing its server:
    /// lists it under Network, saves it when the user asked, then opens it
    /// (`after_connect`). A save that fails keeps the dialog open with the
    /// reason.
    pub(super) fn keep_mapped_share(&self, dialog: &Dialog, share: ConnectedShare, keeping: ShareKeeping) {
        if keeping == ShareKeeping::ThisSessionOnly {
            // The row keeps the drive letter for the session, as the
            // mapping lasts until sign-out in Windows.
            self.context().remember_mapped_share(&share.uri, &share.label);
            dialog.finish();
            self.navigate_or_report(&share.uri);
            return;
        }
        self.context().remember_network(&share.uri);
        // A share kept in the sidebar is offered to Files and the GTK file
        // chooser too; one for this session only leaves no record.
        add_recent_server(&share);
        let uri = share.uri.clone();
        let change = share_change(BookmarkAction::Add, share.uri, share.label);
        self.context().change_settings(
            change,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[weak]
                dialog,
                move |saved: Result<(), SettingsError>| match saved {
                    Ok(()) => {
                        dialog.finish();
                        window.navigate_or_report(&uri);
                    }
                    Err(error) => dialog.show_error(&error.to_string()),
                }
            ),
        );
    }

    /// Keep in Network: saves the browsed share `uri` under its label,
    /// without credentials (NET-017).
    fn keep_in_network(&self, uri: &str) {
        let network = self.network_locations();
        let label = network_row(&network, uri).map(|row| row.label.clone());
        let change = share_change(BookmarkAction::Add, uri.to_owned(), label.unwrap_or_default());
        self.change_network_settings(change);
    }

    /// Remove saved location: deletes the saved entry only; the share stays
    /// mounted and its credentials stay saved (NET-017).
    fn remove_saved_location(&self, uri: &str) {
        self.forget_saved_location(uri);
    }

    /// Deletes the saved entry of `uri` from the settings.
    pub(super) fn forget_saved_location(&self, uri: &str) {
        let change = share_change(BookmarkAction::Remove, uri.to_owned(), String::new());
        self.change_network_settings(change);
    }

    /// Saves `change`; only a failure is shown.
    fn change_network_settings(&self, change: Change) {
        self.context().change_settings(
            change,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |result: Result<(), SettingsError>| {
                    if let Err(error) = result {
                        window.show_message(&error.to_string());
                    }
                }
            ),
        );
    }

    /// Open in new window: another window of the app showing `uri`,
    /// refused as Ctrl+N is while an update installs (TAB-043).
    pub(in crate::window) fn open_in_new_window(&self, uri: &str) {
        if let Some(refusal) = self.context().updates().new_window_refusal() {
            self.show_message(&refusal);
            return;
        }
        let Some(app) = self.application() else {
            return;
        };
        let window = BrowserWindow::new(&app, self.context());
        if let Err(error) = window.add_tab(uri) {
            self.show_message(&error.to_string());
            window.destroy();
            return;
        }
        window.present_as_new_window();
    }
}
