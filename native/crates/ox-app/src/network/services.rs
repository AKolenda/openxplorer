// SPDX-License-Identifier: AGPL-3.0-only
//! What every window shares for network locations.
//!
//! Ports the application-wide network state of `v2.0.0:desktop/winspace.py`: the
//! keyring and sign-out generations behind `SessionCredentials` (class
//! attributes there), the servers being signed out
//! (`signing_out_hosts`), the servers and shares browsed this session
//! (`visited_network`) and the kernel SMB mounts `environment` reads
//! (`stable`). [`crate::app_context::AppContext`] owns one
//! [`NetworkServices`]; each window builds its
//! [`WindowNetwork`](super::WindowNetwork) over it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk::{gio, glib};
use ox_core::network::{
    read_stable_smb_mounts, CredentialStore, DiscoveredComputer, RecentServers, SecretService,
    SignOutRegistry, VisitedNetwork,
};
use ox_core::places::StableMount;
use ox_core::settings::Bookmark;
use ox_core::LOG_DOMAIN;

use super::discovery::Discoverer;

/// The network state every window of the application shares.
#[derive(Debug)]
pub(crate) struct NetworkServices {
    /// The SMB credentials in the keyring, and their sign-out generations.
    credentials: Arc<CredentialStore>,
    /// The servers being signed out, which no window may list or mount.
    signing_out: Rc<SignOutRegistry>,
    /// The SMB servers and shares browsed this session.
    visited: RefCell<VisitedNetwork>,
    /// The kernel's CIFS and SMB3 mounts, as last read.
    stable_mounts: RefCell<Vec<StableMount>>,
    /// Where the listing of Network discovers computers.
    discoverer: RefCell<Discoverer>,
    /// The computers discovered this session, each with every service it
    /// advertised, in the order first found. Opening a computer lists its
    /// services from here, and the navigation pane lists them under
    /// Network.
    computers: RefCell<Vec<DiscoveredComputer>>,
}

impl Default for NetworkServices {
    fn default() -> Self {
        Self {
            credentials: Arc::new(credential_store()),
            signing_out: Rc::default(),
            visited: RefCell::default(),
            stable_mounts: RefCell::default(),
            discoverer: RefCell::new(Discoverer::default()),
            computers: RefCell::default(),
        }
    }
}

/// The keyring SMB credentials are saved in: the desktop's Secret
/// Service. Tests keep credentials in memory, so they never read or write
/// the keyring of the session they run in.
fn credential_store() -> CredentialStore {
    if cfg!(test) {
        CredentialStore::memory_only()
    } else {
        CredentialStore::new(Arc::new(SecretService))
    }
}

/// The recent-servers lists GTK's Other Locations shares (NET-019).
/// Tests get none, so they never read or write the GTK list of the
/// session they run in.
pub(crate) fn user_recent_servers() -> Option<RecentServers> {
    if cfg!(test) {
        None
    } else {
        Some(RecentServers::for_user())
    }
}

impl NetworkServices {
    /// The keyring store each window's credentials read and save through.
    pub(crate) fn credential_store(&self) -> Arc<CredentialStore> {
        Arc::clone(&self.credentials)
    }

    /// The servers being signed out, shared by every window.
    pub(crate) fn sign_out_registry(&self) -> Rc<SignOutRegistry> {
        Rc::clone(&self.signing_out)
    }

    /// Records the share or server of `uri`, a location that was listed;
    /// true when the Network list gains a row.
    pub(crate) fn remember_visited(&self, uri: &str) -> bool {
        self.visited.borrow_mut().remember(uri)
    }

    /// Records the share `uri` mapped for this session only under `label`,
    /// which its Network row shows.
    pub(crate) fn remember_mapped(&self, uri: &str, label: &str) {
        self.visited.borrow_mut().remember_mapped(uri, label);
    }

    /// Forgets the shares mapped this session at or inside `root`, when it
    /// is disconnected; true when one was mapped.
    pub(crate) fn forget_mapped_inside(&self, root: &str) -> bool {
        self.visited.borrow_mut().forget_mapped_inside(root)
    }

    /// Forgets every browsed root on `host`, when signing out of it.
    pub(crate) fn forget_visited_host(&self, host: &str) {
        self.visited.borrow_mut().forget_host(host);
    }

    /// The shares mapped this session, then the browsed roots, oldest
    /// first, as the Network list merges them.
    pub(crate) fn visited_bookmarks(&self) -> Vec<Bookmark> {
        self.visited.borrow().to_bookmarks()
    }

    /// The kernel SMB mounts as last read.
    pub(crate) fn stable_mounts(&self) -> Vec<StableMount> {
        self.stable_mounts.borrow().clone()
    }

    /// Keeps `mounts` as the kernel SMB mounts; true when they changed.
    pub(crate) fn replace_stable_mounts(&self, mounts: Vec<StableMount>) -> bool {
        let changed = *self.stable_mounts.borrow() != mounts;
        self.stable_mounts.replace(mounts);
        changed
    }

    /// Where the listing of Network discovers computers.
    pub(crate) fn discoverer(&self) -> Discoverer {
        self.discoverer.borrow().clone()
    }

    /// Keeps what a discovery pass found: each computer replaces the one
    /// of its host found before, and new ones join at the end. Returns
    /// whether anything changed.
    pub(crate) fn remember_computers(&self, found: &[DiscoveredComputer]) -> bool {
        let mut known = self.computers.borrow_mut();
        let mut changed = false;
        for computer in found {
            match known.iter_mut().find(|known| known.key == computer.key) {
                Some(known) if known == computer => {}
                Some(known) => {
                    *known = computer.clone();
                    changed = true;
                }
                None => {
                    known.push(computer.clone());
                    changed = true;
                }
            }
        }
        changed
    }

    /// The computers discovered this session.
    pub(crate) fn known_computers(&self) -> Vec<DiscoveredComputer> {
        self.computers.borrow().clone()
    }

    /// The discovered computer `uri` opens (`\\host`), if any.
    pub(crate) fn computer_at(&self, uri: &str) -> Option<DiscoveredComputer> {
        self.computers
            .borrow()
            .iter()
            .find(|computer| computer.is_at(uri))
            .cloned()
    }

    /// Makes Network find what `discoverer` returns, for tests.
    #[cfg(test)]
    pub(crate) fn set_discoverer(&self, discoverer: Discoverer) {
        self.discoverer.replace(discoverer);
    }
}

/// Reads the kernel SMB mounts off the main thread. An unreadable mount
/// table lists none, as an empty one would; the reason goes to the log.
pub(crate) async fn read_stable_mounts() -> Vec<StableMount> {
    // 测试环境不读取宿主机真实 /proc/self/mountinfo 中的 SMB 挂载，避免环境差异污染窗口测试；需要时由测试通过 replace_stable_mounts 注入。
    if cfg!(test) {
        return Vec::new();
    }
    let read = gio::spawn_blocking(read_stable_smb_mounts).await;
    match read {
        Ok(Ok(mounts)) => mounts,
        Ok(Err(error)) => {
            glib::g_warning!(LOG_DOMAIN, "Could not read the mount table: {error}");
            Vec::new()
        }
        // A panic in the reader is a bug; report it where it happened.
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
