// SPDX-License-Identifier: AGPL-3.0-only
//! Telling a link that an SMB server follows from a real folder
//! ([`FolderLinks`], XFER-015).
//!
//! A server that follows its own symbolic links shows a link to a folder
//! as a folder, with the attributes and the number of the folder it leads
//! to, and `GVfs` passes on nothing else. But a folder's listing starts
//! with `..`, the folder it really is in, with that folder's number; `GVfs`
//! leaves it out. Where it is not the number of the folder the item was
//! listed in, the item is a link that leads somewhere else. A link to a
//! folder right beside it is in the right folder, but has the same number
//! as its neighbour.
//!
//! The listings are read over a connection of this app's own, with the
//! account saved for the server, exactly as the shadow copies are asked
//! for (see [`super`]): the same sign-in rules, and a thread of its own
//! that is left behind when the server does not answer. While one left
//! behind still runs, the server is asked nothing more.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;

use smb::{Directory, FileIdBothDirectoryInformation, Resource};

use super::{
    catch_unwind, client_config, locked, mpsc, resolve, saved_account, sign_in, take_turn, Arc,
    AssertUnwindSafe, Cancellation, Client, EndsExchange, ExchangeEnd, FileAccessMask, FileCreateArgs,
    Instant, ServerKey, SignInTurn, SmbShadowCopies, SmbTarget, StalledExchanges, UncPath, CANCEL_POLL,
    LOG_DOMAIN, LOOKUP_DEADLINE, STALL_GRACE,
};
use crate::location::{is_smb_server, parent_location};
use crate::transfer::FolderLinks;

/// How many entries of a listing are looked through for `.` and `..`.
const ENTRIES_LOOKED_AT: usize = 16;

/// The numbers a folder's listing gives for the folder itself and for the
/// folder it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FolderNumbers {
    own: u64,
    parent: u64,
}

/// What a connection is asked, by paths in its share, and where the answer
/// goes.
enum Question {
    /// The numbers of the folder at the path.
    Numbers(String, Sender<Option<FolderNumbers>>),
    /// Another folder in the folder at the path with the number of the one
    /// that has the name.
    Twin(String, String, Sender<Option<String>>),
}

/// The connection to each share, by server and share; `None` for one that
/// cannot be asked.
type Connections = HashMap<(ServerKey, String), Option<Connection>>;

/// Where the questions about one share go. Its thread ends once this is
/// dropped, but signing off, or a question it still waits on, can hold it:
/// until then it counts as stalled ([`StalledExchanges`]).
struct Connection {
    /// `None` only while it is dropped.
    questions: Option<Sender<Question>>,
    stalled: Arc<StalledExchanges<ServerKey>>,
    key: ServerKey,
    end: Arc<Mutex<ExchangeEnd>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.questions = None;
        self.stalled.abandon(&self.key, &self.end);
    }
}

/// Nobody answers for a share.
struct NoAnswer;

/// The [`FolderLinks`] of one operation: it connects to a share when the
/// first folder there is asked about, and a share it could not ask is not
/// asked again.
pub struct SmbFolderLinks {
    accounts: Arc<SmbShadowCopies>,
    connections: Mutex<Connections>,
    /// The numbers answered so far, by server, share and path.
    known: Mutex<HashMap<(ServerKey, String, String), Option<FolderNumbers>>>,
}

impl std::fmt::Debug for SmbFolderLinks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SmbFolderLinks").finish_non_exhaustive()
    }
}

impl SmbFolderLinks {
    /// Signs in as `accounts` does.
    pub fn new(accounts: Arc<SmbShadowCopies>) -> Self {
        Self {
            accounts,
            connections: Mutex::default(),
            known: Mutex::default(),
        }
    }

    /// The answer to the question `ask` makes, over the connection to the
    /// share of `target`: `None` when the server has none.
    ///
    /// # Errors
    ///
    /// [`NoAnswer`], and then nothing on that share is asked again.
    fn ask<T>(
        &self,
        target: &SmbTarget,
        ask: impl FnOnce(Sender<Option<T>>) -> Question,
        cancel: &Cancellation,
    ) -> Result<Option<T>, NoAnswer> {
        let mut connections = locked(&self.connections);
        let slot = connections
            .entry((target.key.clone(), target.share.to_lowercase()))
            .or_insert_with(|| self.accounts.connect(target, cancel));
        let connection = slot.as_ref().ok_or(NoAnswer)?;
        let (answer, answered) = channel();
        let asked = connection.questions.as_ref().map(|to| to.send(ask(answer)));
        let said = asked
            .and_then(Result::ok)
            .and_then(|()| wait_for_answer(&answered, cancel));
        if said.is_none() {
            glib::g_debug!(LOG_DOMAIN, "Links on {} cannot be told", target.share);
            *slot = None;
        }
        said.ok_or(NoAnswer)
    }

    /// The numbers of the folder at `target`, or `None` when its server
    /// cannot say.
    fn numbers(&self, target: &SmbTarget, cancel: &Cancellation) -> Option<FolderNumbers> {
        let place = (
            target.key.clone(),
            target.share.to_lowercase(),
            target.path.clone(),
        );
        if let Some(known) = locked(&self.known).get(&place) {
            return *known;
        }
        let question = |answer| Question::Numbers(target.path.clone(), answer);
        let numbers = self.ask(target, question, cancel).ok()?;
        locked(&self.known).insert(place, numbers);
        numbers
    }
}

impl FolderLinks for SmbFolderLinks {
    fn leads_elsewhere(&self, uri: &str, cancel: &Cancellation) -> Option<bool> {
        let folder = SmbTarget::of(uri)?;
        if folder.path.is_empty() {
            // The share itself is in no folder.
            return Some(false);
        }
        let holder = parent_location(uri).filter(|parent| !is_smb_server(parent))?;
        let holder = self.numbers(&SmbTarget::of(&holder)?, cancel)?;
        let folder = self.numbers(&folder, cancel)?;
        is_link(holder, folder)
    }

    fn twin(&self, uri: &str, cancel: &Cancellation) -> Option<String> {
        let folder = SmbTarget::of(uri)?;
        let (holder, name) = folder.path.rsplit_once('\\').unwrap_or(("", &folder.path));
        if name.is_empty() {
            return None;
        }
        let question = |answer| Question::Twin(holder.to_owned(), name.to_owned(), answer);
        self.ask(&folder, question, cancel).ok().flatten()
    }
}

/// Whether the folder with the numbers `folder`, listed in `holder`, is
/// really in another folder; `None` for a server that numbers nothing.
fn is_link(holder: FolderNumbers, folder: FolderNumbers) -> Option<bool> {
    (holder.own != 0 && folder.parent != 0).then_some(holder.own != folder.parent)
}

/// The name of another of `folders` with the number of the one called
/// `name`; servers compare names without regard to case.
fn twin_among(folders: &[(String, u64)], name: &str) -> Option<String> {
    let is_named = |folder: &str| folder.to_lowercase() == name.to_lowercase();
    let (_, number) = folders.iter().find(|(folder, _)| is_named(folder))?;
    let is_twin = |folder: &str, other: u64| {
        other == *number && other != 0 && !matches!(folder, "." | "..") && !is_named(folder)
    };
    let twin = folders.iter().find(|(folder, other)| is_twin(folder, *other));
    twin.map(|(folder, _)| folder.clone())
}

/// What arrives on `answered`; `None` when nothing does in time.
fn wait_for_answer<T>(answered: &Receiver<T>, cancel: &Cancellation) -> Option<T> {
    let deadline = Instant::now() + LOOKUP_DEADLINE;
    while !cancel.is_cancelled() && Instant::now() < deadline {
        match answered.recv_timeout(CANCEL_POLL) {
            Ok(answer) => return Some(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
    None
}

impl SmbShadowCopies {
    /// Connects the share of `target` on a thread that answers questions
    /// until the connection is dropped; `None` when nobody can sign in, or
    /// a thread left behind still waits for the server.
    fn connect(&self, target: &SmbTarget, cancel: &Cancellation) -> Option<Connection> {
        let (account, generation) = saved_account(&self.store, target).ok()??;
        let refusal = Self::refusal_key(&target.key, &account);
        if locked(&self.refused).contains(&refusal)
            || !self.stalled.wait_until_free(&target.key, STALL_GRACE, cancel)
        {
            return None;
        }
        let deadline = Instant::now() + LOOKUP_DEADLINE;
        let gate = Arc::clone(locked(&self.attempts).entry(refusal.clone()).or_default());
        let (refused, store) = (Arc::clone(&self.refused), Arc::clone(&self.store));
        let (questions, asked) = channel();
        let (ready, connected) = channel();
        let connection = Connection {
            questions: Some(questions),
            stalled: Arc::clone(&self.stalled),
            key: target.key.clone(),
            end: Arc::default(),
        };
        let ends = EndsExchange {
            stalled: Arc::clone(&connection.stalled),
            key: connection.key.clone(),
            end: Arc::clone(&connection.end),
        };
        let (target, cancel_sign_in) = (target.clone(), cancel.clone());
        let serve = move || {
            let Ok(server) = resolve(target.key.host(), target.key.port()) else {
                return;
            };
            let Some(guard) = take_turn(&gate, deadline) else {
                return;
            };
            let mut turn = SignInTurn {
                guard: Some(guard),
                refused,
                refusal,
                store,
                key: target.key.clone(),
                generation,
                deadline,
            };
            let client = Client::new(client_config(&target));
            let signed_in = sign_in(&client, &server, &target, &account, &mut turn, &cancel_sign_in);
            turn.guard = None;
            match signed_in {
                Ok(share) => {
                    let _ = ready.send(());
                    answer_questions(&client, &share, &asked);
                    let _ = client.close();
                }
                Err(error) => {
                    glib::g_debug!(LOG_DOMAIN, "No connection to tell links: {error:?}");
                    if let Ok(connection) = client.get_connection(&server) {
                        let _ = connection.close();
                    }
                }
            }
        };
        std::thread::Builder::new()
            .name("ox-folder-links".to_owned())
            // The SMB client is young; a panic in it only ends the answers.
            .spawn(move || {
                let _ends = ends;
                drop(catch_unwind(AssertUnwindSafe(serve)));
            })
            .ok()?;
        wait_for_answer(&connected, cancel)?;
        Some(connection)
    }
}

/// Answers every question that arrives on `asked` about `share`.
fn answer_questions(client: &Client, share: &UncPath, asked: &Receiver<Question>) {
    for question in asked {
        match question {
            Question::Numbers(folder, answer) => {
                let _ = answer.send(list_numbers(client, share, &folder));
            }
            Question::Twin(folder, name, answer) => {
                let _ = answer.send(find_twin(client, share, &folder, &name));
            }
        }
    }
}

/// The folder `path` in `share`, opened to be listed.
fn open_folder(client: &Client, share: &UncPath, path: &str) -> Option<Directory> {
    let access = FileAccessMask::new()
        .with_generic_read(true)
        .with_synchronize(true);
    let folder = share.clone().with_path(path);
    match client.create_file(&folder, &FileCreateArgs::make_open_existing(access)) {
        Ok(Resource::Directory(directory)) => Some(directory),
        _ => None,
    }
}

/// What the listing of the folder `path` in `share` says of itself and the
/// folder it is in; `None` when it cannot be listed or leaves them out.
fn list_numbers(client: &Client, share: &UncPath, path: &str) -> Option<FolderNumbers> {
    let directory = open_folder(client, share, path)?;
    let (mut own, mut parent) = (None, None);
    if let Ok(entries) = directory.query::<FileIdBothDirectoryInformation>("*") {
        // Servers list both first.
        for entry in entries.take(ENTRIES_LOOKED_AT).map_while(Result::ok) {
            match entry.file_name.to_string().as_str() {
                "." => own = Some(entry.file_id),
                ".." => parent = Some(entry.file_id),
                _ => {}
            }
            if own.is_some() && parent.is_some() {
                break;
            }
        }
    }
    let _ = directory.close();
    let (own, parent) = own.zip(parent)?;
    Some(FolderNumbers { own, parent })
}

/// Another folder in `folder` with the number of the one called `name`.
fn find_twin(client: &Client, share: &UncPath, folder: &str, name: &str) -> Option<String> {
    let directory = open_folder(client, share, folder)?;
    let mut folders = Vec::new();
    if let Ok(entries) = directory.query::<FileIdBothDirectoryInformation>("*") {
        for entry in entries.map_while(Result::ok) {
            if entry.file_attributes.directory() {
                folders.push((entry.file_name.to_string(), entry.file_id));
            }
        }
    }
    let _ = directory.close();
    twin_among(&folders, name)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::super::tests::gvfs_password;
    use super::super::CredentialStore;
    use super::*;
    use crate::network::test_support::MemoryKeyring;

    /// A server that takes every connection and never says a word: its
    /// address and how many connections it took.
    fn silent_server() -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("its address").port();
        let taken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&taken);
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            for connection in listener.incoming() {
                count.fetch_add(1, Ordering::SeqCst);
                kept.push(connection);
            }
        });
        (format!("smb://127.0.0.1:{port}/share"), taken)
    }

    /// What asks the server at `uri`, with a password saved for it.
    fn signed_in_at(uri: &str) -> Arc<SmbShadowCopies> {
        let keyring = Arc::new(MemoryKeyring::default());
        let port = SmbTarget::of(uri).expect("a share").key.port().to_string();
        gvfs_password(
            &keyring,
            &[
                ("server", "127.0.0.1"),
                ("port", &port),
                ("protocol", "smb"),
                ("user", "ann"),
            ],
            "secret",
        );
        Arc::new(SmbShadowCopies::new(Arc::new(CredentialStore::new(keyring))))
    }

    /// Each operation asks anew, but not a server that still holds the
    /// thread an earlier one stopped waiting for: the threads and sockets
    /// left behind stay few however often a delete is tried again.
    ///
    /// parity: XFER-015, NET-014
    #[test]
    fn a_server_that_stopped_answering_is_not_asked_by_the_next_operation() {
        let (uri, taken) = silent_server();
        let accounts = signed_in_at(&uri);
        let folder = format!("{uri}/Plans");
        let given_up = |links: &SmbFolderLinks| {
            let cancel = Cancellation::new();
            let stop = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                stop.cancel();
            });
            assert_eq!(links.twin(&folder, &cancel), None);
        };

        // Each thread keeps the passwords' store while it runs.
        let threads = || Arc::strong_count(&accounts.store) - 1;

        given_up(&SmbFolderLinks::new(Arc::clone(&accounts)));
        assert_eq!(
            (threads(), taken.load(Ordering::SeqCst)),
            (1, 1),
            "the test itself"
        );
        for _ in 0..3 {
            given_up(&SmbFolderLinks::new(Arc::clone(&accounts)));
        }

        assert_eq!((threads(), taken.load(Ordering::SeqCst)), (1, 1));
    }

    /// parity: XFER-015
    #[test]
    fn a_folder_that_is_really_in_another_one_is_a_link() {
        let numbers = |own, parent| FolderNumbers { own, parent };
        let holder = numbers(17, 2);

        assert_eq!(is_link(holder, numbers(18, 17)), Some(false));
        assert_eq!(is_link(holder, numbers(40, 39)), Some(true));
        assert_eq!(
            is_link(holder, numbers(17, 2)),
            Some(true),
            "a link to the folder it is in"
        );
        assert_eq!(
            is_link(holder, numbers(18, 0)),
            None,
            "a server that numbers nothing"
        );
        assert_eq!(is_link(numbers(0, 0), numbers(18, 17)), None);
    }

    /// parity: XFER-015
    #[test]
    fn a_link_beside_its_folder_has_the_same_number() {
        let folders = [
            (".".to_owned(), 5),
            ("Plans".to_owned(), 18),
            ("latest".to_owned(), 18),
            ("Photos".to_owned(), 19),
            ("here".to_owned(), 5),
        ];

        assert_eq!(twin_among(&folders, "latest").as_deref(), Some("Plans"));
        assert_eq!(twin_among(&folders, "Photos"), None);
        assert_eq!(twin_among(&folders, "here"), None, "told by its `..`");
        assert_eq!(twin_among(&[("a".into(), 0), ("b".into(), 0)], "a"), None);
    }
}
