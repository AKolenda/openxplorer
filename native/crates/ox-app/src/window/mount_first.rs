// SPDX-License-Identifier: AGPL-3.0-only
//! Reads other than listings mount an unmounted share first (NET-004).
//!
//! Listings mount their share and list again ([`super::loading`]); the
//! other reads of an item on a server, such as opening a file, Open with,
//! Properties, Open in Terminal and opening an archive, ask here first.
//! When `GVfs` says the share is not mounted (another app or a sign-out
//! unmounted it since it was listed), it is mounted once through the
//! window's sign-in dialog, as `mount` in `v2.0.0:desktop/winspace.py` does
//! before retrying a read, and the read then runs. A failed or cancelled
//! mount is reported and the read never runs.
//!
//! Safety rule (NET-004): only reads come here, so a write is never
//! replayed after a mount or a sign-in.

use std::collections::HashSet;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::location::{is_server_location, parent_location, smb_share_of};

use super::BrowserWindow;

impl BrowserWindow {
    /// Runs `read` now for a location on this computer or a device, and
    /// once the share holding `uri` is mounted for a server location.
    pub(super) fn after_mounting(&self, uri: &str, read: impl FnOnce(&BrowserWindow) + 'static) {
        if !is_server_location(uri) {
            read(self);
            return;
        }
        let file = gio::File::for_uri(uri);
        let uri = uri.to_owned();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            // The cheapest read tells whether the share is mounted.
            let probe = file
                .query_info_future(
                    "standard::type",
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await;
            let needs_mount = matches!(&probe, Err(error) if error.matches(gio::IOErrorEnum::NotMounted));
            if needs_mount {
                let Some(mounting) = window.upgrade().map(|window| window.network().mount(&uri)) else {
                    return;
                };
                let mounted = mounting.await;
                let Some(window) = window.upgrade() else {
                    return;
                };
                if let Err(error) = mounted {
                    if !error.is_cancelled() {
                        window.show_message(&error.to_string());
                    }
                    return;
                }
                read(&window);
            } else if let Some(window) = window.upgrade() {
                read(&window);
            }
        });
    }
}

impl BrowserWindow {
    /// Runs `read` once the share of each of `uris` that is on a server
    /// is mounted, one after another, as [`Self::after_mounting`] does
    /// for one; a failed mount is reported and `read` never runs. One item
    /// speaks for all of its share: asking about each of 1,000 files took
    /// 47 seconds at 10 ms a round trip.
    pub(super) fn after_mounting_each(&self, uris: Vec<String>, read: impl FnOnce(&BrowserWindow) + 'static) {
        self.after_mounting_all(one_per_mount(uris), read);
    }

    fn after_mounting_all(&self, mut uris: Vec<String>, read: impl FnOnce(&BrowserWindow) + 'static) {
        let Some(uri) = uris.pop() else {
            read(self);
            return;
        };
        self.after_mounting(&uri, move |window| window.after_mounting_all(uris, read));
    }
}

/// The last of `uris` on each mount of a server, in order; the others are
/// mounted with it. An SMB share is one mount, and elsewhere the items of
/// one folder are on one.
fn one_per_mount(mut uris: Vec<String>) -> Vec<String> {
    let mut asked = HashSet::new();
    uris.retain(|uri| is_server_location(uri));
    uris.reverse();
    uris.retain(|uri| {
        let mount = match smb_share_of(uri) {
            Some(share) => share.to_owned(),
            None => parent_location(uri).unwrap_or_else(|| uri.clone()),
        };
        asked.insert(mount)
    });
    uris.reverse();
    uris
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use ox_core::network::NetworkError;

    use super::one_per_mount;
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};

    /// Ported from `v2.0.0:desktop/tests/test_v05.py`'s mount-then-retry checks
    /// for reads other than listings. `example.invalid` never resolves, so
    /// `GVfs` reports it not mounted without reaching a network.
    ///
    /// parity: NET-004
    #[gtk::test]
    fn a_read_on_an_unmounted_share_mounts_it_once_first() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let mounts = Rc::new(Cell::new(0));
        let counted = Rc::clone(&mounts);
        test.window.network().answer_mounts_with(move || {
            counted.set(counted.get() + 1);
            Ok(())
        });
        let reads = Rc::new(Cell::new(0));

        let read = Rc::clone(&reads);
        test.window
            .after_mounting("smb://example.invalid/share/plan.odt", move |_| {
                read.set(read.get() + 1);
            });
        wait_until("the read after the mount", || reads.get() == 1);
        assert_eq!(mounts.get(), 1);

        let read = Rc::clone(&reads);
        test.window
            .after_mounting(&fixture.uri(), move |_| read.set(read.get() + 1));
        assert_eq!(reads.get(), 2, "a local read runs at once");
        assert_eq!(mounts.get(), 1, "and mounts nothing");

        test.window
            .network()
            .answer_mounts_with(|| Err(NetworkError::NotAFolder));
        let read = Rc::clone(&reads);
        test.window
            .after_mounting("smb://example.invalid/other/a.txt", move |_| {
                read.set(read.get() + 1);
            });
        wait_until("the failed mount", || {
            test.window.shown_message().as_str() == "This location is not a folder."
        });
        assert_eq!(reads.get(), 2, "a failed mount runs no read");
    }

    /// Many items are asked about once for each mount, so each share is
    /// mounted once, and a read of several shares waits for all of them.
    ///
    /// parity: NET-004
    #[gtk::test]
    fn items_of_several_shares_ask_once_for_each_share() {
        let on = |folder: &'static str| (0..300).map(move |item| format!("{folder}/Note {item}.txt"));
        let uris: Vec<String> = on("smb://example.invalid/plans/2024")
            .chain(on("file:///srv/notes"))
            .chain(on("smb://example.invalid/plans/2025"))
            .chain(on("smb://example.invalid/photos"))
            .chain(on("sftp://example.invalid/srv/a"))
            .chain(on("sftp://example.invalid/srv/b"))
            .chain(["smb://example.invalid/records".to_owned()])
            .collect();
        assert_eq!(
            one_per_mount(uris.clone()),
            [
                "smb://example.invalid/plans/2025/Note 299.txt",
                "smb://example.invalid/photos/Note 299.txt",
                "sftp://example.invalid/srv/a/Note 299.txt",
                "sftp://example.invalid/srv/b/Note 299.txt",
                "smb://example.invalid/records",
            ]
        );

        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let mounts = Rc::new(Cell::new(0));
        let counted = Rc::clone(&mounts);
        test.window.network().answer_mounts_with(move || {
            counted.set(counted.get() + 1);
            Ok(())
        });
        let mounts_at_read = Rc::new(Cell::new(None));
        let (seen, read) = (Rc::clone(&mounts), Rc::clone(&mounts_at_read));
        let smb = uris.into_iter().filter(|uri| !uri.starts_with("sftp:")).collect();
        test.window
            .after_mounting_each(smb, move |_| read.set(Some(seen.get())));
        wait_until("the read after the mounts", || mounts_at_read.get().is_some());
        assert_eq!(mounts_at_read.get(), Some(3), "one mount for each share");
    }

    /// Properties of an item on a share goes through the mount first, as
    /// opening a file, Open with, Open in Terminal and Calculate size do.
    ///
    /// parity: NET-004
    #[gtk::test]
    fn properties_of_an_item_on_a_share_mounts_it_first() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let mounts = Rc::new(Cell::new(0));
        let counted = Rc::clone(&mounts);
        test.window.network().answer_mounts_with(move || {
            counted.set(counted.get() + 1);
            Err(NetworkError::NotAFolder)
        });

        test.activate("properties-of", Some("smb://example.invalid/share/plan.odt"));

        wait_until("the mount before Properties", || mounts.get() == 1);
        wait_until("the failed mount's message", || {
            test.window.shown_message().as_str() == "This location is not a folder."
        });
    }
}
