// SPDX-License-Identifier: AGPL-3.0-only
//! Window state that crosses a trust boundary: a tab's navigation state
//! when it moves to another window or comes back from a saved session, and
//! the arguments of `org.freedesktop.FileManager1` requests from other
//! applications. Ports `v2.0.0:desktop/window_state.py`.
//!
//! Both are validated as untrusted data: only whitelisted fields survive,
//! lists are bounded, and every location passes the location rules of
//! [`crate::location`]. Nothing is ever executed.
//!
//! | Module | Responsibility | Ports |
//! |---|---|---|
//! | `tab` | [`TabSnapshot`]: a tab's navigation state | `tab_snapshot` |
//! | `file_manager` | [`FileManagerRequest`]: `ShowFolders`, `ShowItems`, `ShowItemProperties` | `filemanager_request` |
//! | `error` | [`WindowStateError`] with the app's messages | both |
//! | `saved` | [`SavedWindows`] and [`SavedSession`]: the windows and tabs a start reopens (TAB-053) | — |
//! | `named` | [`NamedSessions`]: tabs saved under a name to open again (TAB-061) | — |

mod error;
mod file_manager;
mod named;
mod saved;
mod tab;

pub use error::WindowStateError;
pub use file_manager::{FileManagerMethod, FileManagerRequest, MAX_REQUEST_LOCATIONS};
pub use named::{NamedSession, NamedSessions, TabSessionsError, MAX_NAMED_SESSIONS, MAX_SESSION_NAME_CHARS};
pub use saved::{SavedSession, SavedTab, SavedWindows, MAX_SAVED_TABS, MAX_SAVED_WINDOWS};
pub use tab::{
    SettingsSection, SortDirection, SortField, TabSnapshot, MAX_HISTORY_ENTRIES, MAX_SCROLL,
    MAX_SELECTED_ITEMS,
};
