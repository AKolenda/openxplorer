// SPDX-License-Identifier: AGPL-3.0-only
//! Named tab sessions: the tabs of a window saved under a name the user
//! gives, to open again later in a new window, add to a window or put in
//! place of its tabs.
//!
//! New in the native app, from the tab-group sessions of Dolphin's and
//! browsers' session managers; Windows 11 File Explorer has none, so
//! Settings' "Named tab sessions" turns them off in Pure Windows mode.
//!
//! The sessions are `tab-sessions.json` in the settings directory, written
//! as a private file and replaced atomically, like `session.json`. Each
//! session is a [`SavedSession`], with its rules: account names and
//! administrator access are dropped at the file's boundary. The file is
//! read back as untrusted data: it holds at most
//! [`MAX_NAMED_SESSIONS`] sessions and [`MAX_FILE_BYTES`] bytes, a session
//! that breaks a rule is dropped alone, and a change never overwrites a
//! file it could not read.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::saved::shorten_histories;
use super::tab::keeps_selected;
use super::SavedSession;
use crate::location::has_control_character;
use crate::private_storage::{
    private_directory, private_file_if_present, read_limited_text, replace_file_atomically,
    PrivateFileOptions, StorageError,
};

/// The most named sessions kept.
pub const MAX_NAMED_SESSIONS: usize = 50;

/// The longest session name, in characters.
pub const MAX_SESSION_NAME_CHARS: usize = 100;

/// The largest file read or written, in bytes.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The longest session id read back, in bytes: a UUID is 36.
const MAX_ID_BYTES: usize = 64;

/// The file's name in the settings directory.
const FILE_NAME: &str = "tab-sessions.json";

/// The prefix of the temporary file a save writes first.
const TEMPORARY_PREFIX: &str = ".tab-sessions.json.";

/// The version of the file's form this app writes.
const FILE_VERSION: u64 = 1;

/// Why a change to the named sessions was refused or failed. `Display` is
/// the user-facing message.
#[derive(Debug, thiserror::Error)]
pub enum TabSessionsError {
    /// The name is blank once trimmed.
    #[error("{}", crate::i18n::gettext("Type a name for the session."))]
    EmptyName,
    /// The name is too long or holds a control character.
    #[error(
        "{}",
        crate::i18n::gettext(
            "A session name must be at most 100 characters and contain no control characters."
        )
    )]
    InvalidName,
    /// Another session has this name already.
    #[error(
        "{}",
        crate::i18n::gettext("A session with this name already exists. Choose another name.")
    )]
    NameTaken,
    /// [`MAX_NAMED_SESSIONS`] sessions are saved already.
    #[error(
        "{}",
        crate::i18n::gettext("You can save up to 50 sessions. Delete one to save another.")
    )]
    TooMany,
    /// The sessions would take more than [`MAX_FILE_BYTES`].
    #[error(
        "{}",
        crate::i18n::gettext("The saved sessions are too large. Delete one to save another.")
    )]
    TooLarge,
    /// No session has this id: another window deleted it meanwhile.
    #[error("{}", crate::i18n::gettext("This session no longer exists."))]
    NotFound,
    /// The tabs could not be put in the file's form.
    #[error("{}", crate::i18n::gettext("These tabs cannot be saved as a session."))]
    InvalidTabs,
    /// The file is there but is not a sessions file, so it is left alone.
    #[error("{}", crate::i18n::gettext("The saved sessions could not be read."))]
    Unreadable,
    /// The file could not be read or written.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// A window's tabs saved under a name.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedSession {
    /// The session's identity, which a rename keeps.
    pub id: String,
    /// The name the user gave it.
    pub name: String,
    /// When it was saved or last updated, in seconds since 1970.
    pub saved_at: u64,
    /// Its tabs.
    pub session: SavedSession,
}

impl NamedSession {
    /// The number of tabs it opens.
    pub fn tab_count(&self) -> usize {
        self.session.tabs.len()
    }

    /// The session in the file's JSON form.
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "savedAt": self.saved_at,
            "session": self.session.to_json(),
        })
    }

    /// A session read back from the file; `None` when any field breaks
    /// its rule.
    fn from_json(value: &Value) -> Option<Self> {
        let id = value.get("id")?.as_str().filter(|id| valid_id(id))?;
        let name = checked_name(value.get("name")?.as_str()?).ok()?;
        let saved_at = value.get("savedAt")?.as_u64()?;
        let session = SavedSession::from_json(value.get("session")?).ok()?;
        Some(Self {
            id: id.to_owned(),
            name,
            saved_at,
            session,
        })
    }
}

/// The named sessions of one settings directory.
#[derive(Debug, Clone)]
pub struct NamedSessions {
    /// The settings directory holding the file.
    directory: PathBuf,
}

impl NamedSessions {
    /// The named sessions in `settings_directory`.
    pub fn new(settings_directory: &Path) -> Self {
        Self {
            directory: settings_directory.to_path_buf(),
        }
    }

    /// The sessions, in the order saved. A missing, refused or damaged
    /// file holds none, and a session that breaks a rule is left out.
    pub fn read(&self) -> Vec<NamedSession> {
        self.read_for_change().unwrap_or_default()
    }

    /// Saves `session` as a new session named `name`, at `now` (seconds
    /// since 1970), and returns the sessions now saved. Tabs whose Back
    /// and Forward history would take the file past its size lose their
    /// oldest entries first, keeping every tab.
    ///
    /// # Errors
    ///
    /// [`TabSessionsError::EmptyName`], [`TabSessionsError::InvalidName`]
    /// or [`TabSessionsError::NameTaken`] for the name,
    /// [`TabSessionsError::TooMany`] when [`MAX_NAMED_SESSIONS`] are saved,
    /// [`TabSessionsError::TooLarge`] when it does not fit, and
    /// [`TabSessionsError::Unreadable`] or [`TabSessionsError::Storage`]
    /// when the file cannot be read or written.
    pub fn add(
        &self,
        name: &str,
        session: &SavedSession,
        now: u64,
    ) -> Result<Vec<NamedSession>, TabSessionsError> {
        let name = checked_name(name)?;
        let session = as_persisted(session)?;
        let mut sessions = self.read_for_change()?;
        if sessions.iter().any(|saved| same_name(&saved.name, &name)) {
            return Err(TabSessionsError::NameTaken);
        }
        if sessions.len() >= MAX_NAMED_SESSIONS {
            return Err(TabSessionsError::TooMany);
        }
        sessions.push(NamedSession {
            id: new_id(&sessions),
            name,
            saved_at: now,
            session,
        });
        let last = sessions.len() - 1;
        self.save_fitting(&mut sessions, last)?;
        Ok(sessions)
    }

    /// Puts `session` in place of the tabs of the session `id`, at `now`,
    /// and returns the sessions now saved.
    ///
    /// # Errors
    ///
    /// [`TabSessionsError::NotFound`] when there is no such session, and
    /// as [`Self::add`] for its size and the file.
    pub fn update(
        &self,
        id: &str,
        session: &SavedSession,
        now: u64,
    ) -> Result<Vec<NamedSession>, TabSessionsError> {
        let session = as_persisted(session)?;
        let mut sessions = self.read_for_change()?;
        let index = position(&sessions, id)?;
        sessions[index].session = session;
        sessions[index].saved_at = now;
        self.save_fitting(&mut sessions, index)?;
        Ok(sessions)
    }

    /// Renames the session `id` to `name` and returns the sessions now
    /// saved.
    ///
    /// # Errors
    ///
    /// [`TabSessionsError::NotFound`] when there is no such session, as
    /// [`Self::add`] for the name and the file.
    pub fn rename(&self, id: &str, name: &str) -> Result<Vec<NamedSession>, TabSessionsError> {
        let name = checked_name(name)?;
        let mut sessions = self.read_for_change()?;
        let index = position(&sessions, id)?;
        let taken = sessions
            .iter()
            .any(|saved| saved.id != id && same_name(&saved.name, &name));
        if taken {
            return Err(TabSessionsError::NameTaken);
        }
        sessions[index].name = name;
        self.save(&sessions)?;
        Ok(sessions)
    }

    /// Deletes the session `id` and returns the sessions now saved.
    ///
    /// # Errors
    ///
    /// [`TabSessionsError::NotFound`] when there is no such session, as
    /// [`Self::add`] for the file.
    pub fn delete(&self, id: &str) -> Result<Vec<NamedSession>, TabSessionsError> {
        let mut sessions = self.read_for_change()?;
        let index = position(&sessions, id)?;
        sessions.remove(index);
        self.save(&sessions)?;
        Ok(sessions)
    }

    /// The sessions, for a change that writes them back.
    ///
    /// # Errors
    ///
    /// Why a file that is there could not be read, or that it is not a
    /// sessions file, so a change never overwrites sessions it could not
    /// read.
    fn read_for_change(&self) -> Result<Vec<NamedSession>, TabSessionsError> {
        let path = self.file();
        let Some(file) = private_file_if_present(&path, PrivateFileOptions::default())? else {
            return Ok(Vec::new());
        };
        let text = read_limited_text(file, &path, MAX_FILE_BYTES)?;
        let value: Value = serde_json::from_str(&text).map_err(|_| TabSessionsError::Unreadable)?;
        let entries = value
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or(TabSessionsError::Unreadable)?;
        let mut sessions: Vec<NamedSession> = Vec::new();
        for session in entries.iter().filter_map(NamedSession::from_json) {
            let duplicate = sessions
                .iter()
                .any(|kept| kept.id == session.id || same_name(&kept.name, &session.name));
            if !duplicate {
                sessions.push(session);
            }
            if sessions.len() == MAX_NAMED_SESSIONS {
                break;
            }
        }
        Ok(sessions)
    }

    /// Saves `sessions`, shortening the histories of the tabs of the one
    /// at `changed` while they do not fit.
    fn save_fitting(&self, sessions: &mut [NamedSession], changed: usize) -> Result<(), TabSessionsError> {
        loop {
            match self.save(sessions) {
                Err(TabSessionsError::TooLarge) if shorten_histories(&mut sessions[changed].session) => {}
                outcome => return outcome,
            }
        }
    }

    /// Saves `sessions` atomically in a private file.
    fn save(&self, sessions: &[NamedSession]) -> Result<(), TabSessionsError> {
        let contents = file_contents(sessions);
        if u64::try_from(contents.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
            return Err(TabSessionsError::TooLarge);
        }
        private_directory(&self.directory)?;
        replace_file_atomically(&self.file(), TEMPORARY_PREFIX, contents.as_bytes())?;
        Ok(())
    }

    /// Where the sessions are saved.
    fn file(&self) -> PathBuf {
        self.directory.join(FILE_NAME)
    }
}

/// The file's text for `sessions`.
fn file_contents(sessions: &[NamedSession]) -> String {
    let sessions: Vec<Value> = sessions.iter().map(NamedSession::to_json).collect();
    json!({ "version": FILE_VERSION, "sessions": sessions }).to_string()
}

/// `session` as the file keeps it, without account names or
/// administrator access, so the sessions a change returns open what the
/// file would. Selected items a saved tab cannot hold, such as a Recycle
/// Bin or Recent item, are left out rather than the whole session.
fn as_persisted(session: &SavedSession) -> Result<SavedSession, TabSessionsError> {
    let mut session = session.clone();
    for pane in session.tabs.iter_mut().flat_map(|tab| tab.panes.iter_mut()) {
        pane.selection.retain(|uri| keeps_selected(uri));
    }
    SavedSession::from_json(&session.to_json()).map_err(|_| TabSessionsError::InvalidTabs)
}

/// The index of the session `id` in `sessions`.
fn position(sessions: &[NamedSession], id: &str) -> Result<usize, TabSessionsError> {
    sessions
        .iter()
        .position(|saved| saved.id == id)
        .ok_or(TabSessionsError::NotFound)
}

/// `name` trimmed, when it is a valid session name.
fn checked_name(name: &str) -> Result<String, TabSessionsError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(TabSessionsError::EmptyName);
    }
    if has_control_character(name) || name.chars().count() > MAX_SESSION_NAME_CHARS {
        return Err(TabSessionsError::InvalidName);
    }
    Ok(name.to_owned())
}

/// Whether two names are the same name, ignoring case, as Windows treats
/// file names.
fn same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// Whether `id` is an id this file can hold: short, and only ASCII letters,
/// digits and hyphens.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// An id none of `sessions` has.
fn new_id(sessions: &[NamedSession]) -> String {
    loop {
        let id = glib::uuid_string_random().to_string();
        if !sessions.iter().any(|saved| saved.id == id) {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::{SavedTab, TabSnapshot};
    use super::*;

    /// A session of one tab per location, the last one in front.
    fn tabs(uris: &[&str]) -> SavedSession {
        SavedSession {
            tabs: uris
                .iter()
                .map(|uri| SavedTab {
                    panes: vec![pane(uri)],
                    active_pane: 0,
                })
                .collect(),
            active_tab: uris.len() - 1,
        }
    }

    fn pane(uri: &str) -> TabSnapshot {
        TabSnapshot::from_json(&json!({ "uri": uri, "history": [uri], "index": 0 })).expect("a valid tab")
    }

    /// A session saved under a name comes back with its tabs, split panes
    /// included, and can be updated, renamed and deleted; names are
    /// trimmed and checked, and two sessions never share a name.
    ///
    /// parity: TAB-061
    #[test]
    fn a_named_session_is_saved_renamed_updated_and_deleted() {
        let settings = tempfile::tempdir().expect("a temporary directory");
        let store = NamedSessions::new(settings.path());
        let mut split = tabs(&["file:///srv/demo/Plans"]);
        split.tabs[0].panes.push(pane("file:///srv/demo/Budget"));
        split.tabs[0].active_pane = 1;

        let saved = store.add("  Quarter plans ", &split, 100).expect("saved");
        assert_eq!(saved.len(), 1);
        let id = saved[0].id.clone();
        let read = store.read();
        assert_eq!(read, saved);
        assert_eq!(read[0].name, "Quarter plans");
        assert_eq!(read[0].saved_at, 100);
        assert_eq!(read[0].session, split, "both panes and the active one come back");
        assert_eq!(read[0].tab_count(), 1);

        assert!(matches!(
            store.add("quarter PLANS", &tabs(&["file:///srv/demo"]), 101),
            Err(TabSessionsError::NameTaken)
        ));
        assert!(matches!(
            store.add("   ", &tabs(&["file:///srv/demo"]), 101),
            Err(TabSessionsError::EmptyName)
        ));
        assert!(matches!(
            store.add("Tab\tname", &tabs(&["file:///srv/demo"]), 101),
            Err(TabSessionsError::InvalidName)
        ));
        let long = "x".repeat(MAX_SESSION_NAME_CHARS + 1);
        assert!(matches!(
            store.add(&long, &tabs(&["file:///srv/demo"]), 101),
            Err(TabSessionsError::InvalidName)
        ));

        store
            .add("Photos", &tabs(&["file:///srv/demo/Photos"]), 102)
            .expect("saved");
        assert!(matches!(
            store.rename(&id, "photos"),
            Err(TabSessionsError::NameTaken)
        ));
        let renamed = store.rename(&id, "Year plans").expect("renamed");
        assert_eq!(renamed[0].id, id, "a rename keeps the session");
        assert_eq!(renamed[0].name, "Year plans");
        assert_eq!(renamed[0].saved_at, 100);

        let now = tabs(&["file:///srv/demo/A", "file:///srv/demo/B"]);
        let updated = store.update(&id, &now, 200).expect("updated");
        assert_eq!(updated[0].session, now);
        assert_eq!(updated[0].saved_at, 200);
        assert_eq!(updated[0].name, "Year plans");

        let left = store.delete(&id).expect("deleted");
        assert_eq!(left.len(), 1);
        assert_eq!(store.read()[0].name, "Photos");
        assert!(matches!(store.delete(&id), Err(TabSessionsError::NotFound)));
        assert!(matches!(
            store.rename(&id, "Again"),
            Err(TabSessionsError::NotFound)
        ));
        assert!(matches!(
            store.update(&id, &tabs(&["file:///srv/demo"]), 300),
            Err(TabSessionsError::NotFound)
        ));
    }

    /// At most fifty sessions are kept, and a session too large for the
    /// file keeps every tab by giving up its oldest history.
    ///
    /// parity: TAB-061
    #[test]
    fn named_sessions_stay_within_their_bounds() {
        let settings = tempfile::tempdir().expect("a temporary directory");
        let store = NamedSessions::new(settings.path());
        for number in 0..MAX_NAMED_SESSIONS {
            store
                .add(&format!("Session {number}"), &tabs(&["file:///srv/demo"]), 1)
                .expect("saved");
        }
        assert!(matches!(
            store.add("One more", &tabs(&["file:///srv/demo"]), 1),
            Err(TabSessionsError::TooMany)
        ));
        assert_eq!(store.read().len(), MAX_NAMED_SESSIONS);

        let settings = tempfile::tempdir().expect("a temporary directory");
        let store = NamedSessions::new(settings.path());
        let long = "x".repeat(190);
        let history: Vec<String> = (0..super::super::MAX_HISTORY_ENTRIES)
            .map(|step| format!("file:///srv/example/{long}/{step}"))
            .collect();
        let index = history.len() - 1;
        let busy =
            TabSnapshot::from_json(&json!({ "uri": history[index], "history": history, "index": index }))
                .expect("a valid tab");
        let big = SavedSession {
            tabs: (0..super::super::MAX_SAVED_TABS)
                .map(|_| SavedTab {
                    panes: vec![busy.clone(), busy.clone()],
                    active_pane: 0,
                })
                .collect(),
            active_tab: 0,
        };
        assert!(u64::try_from(big.to_json().to_string().len()).expect("a length") > MAX_FILE_BYTES);
        let saved = store.add("Big", &big, 1).expect("saved, shortened");
        let read = &saved[0].session;
        assert_eq!(read.tabs.len(), big.tabs.len(), "every tab is kept");
        assert_eq!(read.tabs[0].panes[0].uri, busy.uri, "each tab keeps its location");
        assert!(read.tabs[0].panes[0].history.len() < busy.history.len());
        let size = fs::metadata(settings.path().join(FILE_NAME))
            .expect("the file")
            .len();
        assert!(size <= MAX_FILE_BYTES);
        assert_eq!(store.read(), saved);
    }

    /// The file is read as untrusted data: a damaged session is left out
    /// alone, a duplicate id or name is dropped, accounts and
    /// administrator access never come back, and a file that is not a
    /// sessions file is never overwritten.
    ///
    /// parity: TAB-061, SAFE-010
    #[test]
    fn a_damaged_or_hostile_file_restores_nothing_unexpected() {
        let settings = tempfile::tempdir().expect("a temporary directory");
        let store = NamedSessions::new(settings.path());
        let path = settings.path().join(FILE_NAME);
        let good = |id: &str, name: &str, uri: &str| {
            json!({ "id": id, "name": name, "savedAt": 5,
                    "session": { "tabs": [{ "panes": [{ "uri": uri, "history": [uri], "index": 0 }],
                                            "activePane": 0 }], "activeTab": 0 } })
        };
        let text = json!({ "version": 1, "sessions": [
            good("a1", "Work", "sftp://demo@server/srv"),
            good("a2", "Admin", "admin:///etc"),
            good("a1", "Same id", "file:///srv"),
            good("a3", "WORK", "file:///srv"),
            good("bad id!", "Bad id", "file:///srv"),
            good("a4", "Bad\u{7}name", "file:///srv"),
            { "id": "a5", "name": "No tabs", "savedAt": 5, "session": { "tabs": [] } },
            { "id": "a6", "name": "Bad uri", "savedAt": 5,
              "session": { "tabs": [{ "panes": [{ "uri": "javascript:alert(1)",
                                                  "history": ["javascript:alert(1)"], "index": 0 }] }] } },
            "not an object",
        ]});
        fs::write(&path, text.to_string()).expect("written");

        let read = store.read();
        let names: Vec<&str> = read.iter().map(|session| session.name.as_str()).collect();
        assert_eq!(names, ["Work", "Admin"]);
        assert_eq!(read[0].session.tabs[0].panes[0].uri, "sftp://server/srv");
        assert_eq!(read[1].session.tabs[0].panes[0].uri, "file:///etc");

        // What a change returns is what the file keeps, never more.
        let raw = TabSnapshot::from_json(
            &json!({ "uri": "admin:///srv", "history": ["admin:///srv"], "index": 0 }),
        )
        .expect("a live administrator tab");
        let live = SavedSession {
            tabs: vec![SavedTab {
                panes: vec![raw],
                active_pane: 0,
            }],
            active_tab: 0,
        };
        let returned = store.add("Elevated", &live, 6).expect("saved");
        assert_eq!(returned[2].session.tabs[0].panes[0].uri, "file:///srv");
        let returned = store.update("a1", &live, 7).expect("updated");
        assert_eq!(returned[0].session.tabs[0].panes[0].uri, "file:///srv");

        // A selected item a saved tab cannot hold is left out, not the tabs.
        let mut selected = tabs(&["file:///srv/demo"]);
        selected.tabs[0].panes[0].selection =
            vec!["trash:///old.txt".to_owned(), "file:///srv/demo/a.txt".to_owned()];
        let returned = store.update("a1", &selected, 8).expect("updated");
        assert_eq!(
            returned[0].session.tabs[0].panes[0].selection,
            ["file:///srv/demo/a.txt"]
        );

        store.rename("a2", "System").expect("renamed");
        let written = fs::read_to_string(&path).expect("the file");
        assert!(!written.contains("demo@") && !written.contains("admin:"));

        fs::write(&path, "{ not json").expect("written");
        assert!(store.read().is_empty());
        assert!(matches!(
            store.add("New", &tabs(&["file:///srv/demo"]), 1),
            Err(TabSessionsError::Unreadable)
        ));
        assert_eq!(fs::read_to_string(&path).expect("the file"), "{ not json");
    }
}
