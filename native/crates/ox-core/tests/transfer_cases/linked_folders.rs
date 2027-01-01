// SPDX-License-Identifier: AGPL-3.0-only
//! Folders on an SMB share that are links on the server (XFER-015): the
//! server shows them as folders, so nothing may be emptied through one.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailureAnswer, FolderLinks, ItemIdentity, Node, NodeInfo, NodeKind,
    TransferEngine, TransferError, UncertainLinks,
};

use crate::transfer_support::{
    local::{path_from_uri, LocalNode, Provider},
    *,
};

/// A share whose server follows its links: a link to a folder is a folder.
struct Share;

impl Provider for Share {
    fn is_on_share(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let mut info = node.local_info(cancel)?;
        if node.local_path().is_dir() {
            // The server numbers what the link leads to, not the link.
            let folder = fs::metadata(node.local_path())?;
            info.kind = NodeKind::Directory;
            info.modified = folder.modified().ok();
            info.identity = Some(ItemIdentity {
                device: folder.dev(),
                inode: folder.ino(),
            });
        }
        Ok(info)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains(".winspace-transfer-") {
            node.local_move_native(target, cancel)
        } else {
            Err(TransferError::NotSupported("Another share.".into()))
        }
    }

    fn delete(&self, node: &LocalNode) -> Result<(), TransferError> {
        // The server removes a link only once its folder is empty.
        if node.local_path().is_dir() && fs::read_dir(node.local_path())?.next().is_some() {
            return Err(TransferError::failed("The directory is not empty."));
        }
        node.local_delete()
    }
}

/// Knows the links of the fixture, as the server's listings tell them.
#[derive(Debug, Default)]
struct Links {
    /// Whether the server says anything.
    silent: bool,
    asked: Mutex<Vec<String>>,
}

impl FolderLinks for Links {
    fn leads_elsewhere(&self, uri: &str, _cancel: &Cancellation) -> Option<bool> {
        let path = path_from_uri(uri);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.asked.lock().unwrap().push(name);
        (!self.silent).then(|| path.is_symlink())
    }

    fn twin(&self, uri: &str, _cancel: &Cancellation) -> Option<String> {
        uri.ends_with("/latest").then(|| "Plans".to_owned())
    }
}

/// `project` with a real folder and a link to `valuable`, beside it.
fn fixture() -> Fixture {
    let fixture = Fixture::new();
    let (project, valuable) = (
        fixture.source_folder.join("project"),
        fixture.source_folder.join("valuable"),
    );
    fs::create_dir_all(project.join("sub")).unwrap();
    fs::create_dir(&valuable).unwrap();
    write(&project.join("sub/b.txt"), "b");
    write(&valuable.join("one.txt"), "precious");
    symlink("../valuable", project.join("linked")).unwrap();
    fixture
}

/// An engine that refuses links as `links` says, and what it asked.
fn engine(fixture: &Fixture, links: Arc<Links>) -> (TransferEngine, Arc<Mutex<Vec<String>>>) {
    let questions = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::clone(&questions);
    let engine = fixture
        .engine(Arc::new(Share))
        .with_folder_links(Some(links))
        .with_move_by_copying_question(|_| true)
        .with_failure_question(move |item| {
            asked.lock().unwrap().push(item.error.clone());
            FailureAnswer::Skip
        });
    (engine, questions)
}

/// parity: XFER-015
#[test]
fn a_folder_with_a_link_to_another_folder_is_not_deleted() {
    let fixture = fixture();
    let project = fixture.source_folder.join("project");
    let (mut engine, questions) = engine(&fixture, Arc::default());

    let result = fixture.run(&mut engine, &[&project], Request::Delete);

    assert!(result.done.is_empty(), "{result:?}");
    let questions = questions.lock().unwrap().clone();
    assert!(
        questions[0].starts_with("“linked” is a link to another folder on the server. Deleting it here"),
        "{questions:?}"
    );
    assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
    assert_eq!(
        read(&project.join("sub/b.txt")),
        "b",
        "nothing went before the link was found"
    );
}

/// parity: XFER-013, XFER-015
#[test]
fn a_folder_with_a_link_to_another_folder_is_not_moved_by_copying() {
    let fixture = fixture();
    let project = fixture.source_folder.join("project");
    let (mut engine, questions) = engine(&fixture, Arc::default());

    let result = fixture.run(&mut engine, &[&project], Request::Move(ConflictPolicy::Skip));

    assert!(result.done.is_empty(), "{result:?}");
    assert!(questions.lock().unwrap()[0].contains("so nothing was moved"));
    assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
    assert!(project.join("sub/b.txt").exists());
    assert_eq!(list(&fixture.destination_folder), [""; 0]);
}

/// A link beside its folder looks exactly like it, so neither is emptied.
///
/// parity: XFER-015
#[test]
fn a_link_beside_its_folder_is_not_deleted() {
    let fixture = Fixture::new();
    let plans = fixture.source_folder.join("Plans");
    fs::create_dir(&plans).unwrap();
    write(&plans.join("one.txt"), "precious");
    let latest = fixture.source_folder.join("latest");
    symlink("Plans", &latest).unwrap();
    let (mut engine, questions) = engine(&fixture, Arc::default());

    fixture.run(&mut engine, &[&latest], Request::Delete);

    let questions = questions.lock().unwrap().clone();
    assert!(
        questions[0].starts_with("“latest” and “Plans” are the same folder"),
        "{questions:?}"
    );
    assert_eq!(read(&plans.join("one.txt")), "precious");
}

/// Real folders go as before, each asked about once, and a server that
/// says nothing is asked no further.
///
/// parity: XFER-015
#[test]
fn real_folders_are_deleted_as_before() {
    for silent in [false, true] {
        let fixture = Fixture::new();
        let folder = fixture.source_folder.join("photos");
        fs::create_dir_all(folder.join("2026/summer")).unwrap();
        write(&folder.join("2026/summer/a.jpg"), "a");
        let links = Arc::new(Links {
            silent,
            ..Links::default()
        });
        let (engine, _) = engine(&fixture, Arc::clone(&links));
        let mut engine = engine.with_link_question(|_| true);

        let result = fixture.run(&mut engine, &[&folder], Request::Delete);

        assert!(result.errors.is_empty(), "{result:?}");
        assert!(!folder.exists());
        let asked = links.asked.lock().unwrap().clone();
        let expected: &[&str] = if silent {
            &["photos"]
        } else {
            &["photos", "2026", "summer"]
        };
        assert_eq!(asked, expected);
    }
}

/// `home/ana` with a file and two links back up: to itself and to the drive.
fn home_with_links_back_up(fixture: &Fixture) -> std::path::PathBuf {
    let home = fixture.source_folder.join("home/ana");
    fs::create_dir_all(home.join("Documents")).unwrap();
    write(&home.join("Documents/notes.txt"), "notes");
    write(&fixture.source_folder.join("other.txt"), "precious");
    symlink(".", home.join("self")).unwrap();
    symlink("../../..", home.join("Documents/drive")).unwrap();
    home
}

/// The server shows `self/self/self/…` without end. The copy asks about each
/// such link by itself, copies the rest and never leaves the item.
///
/// parity: XFER-017, OPS-047
#[test]
fn a_copy_does_not_go_round_in_circles_through_links_back_up() {
    let fixture = Fixture::new();
    let home = home_with_links_back_up(&fixture);
    let (engine, questions) = engine(&fixture, Arc::default());
    let checked = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&checked);
    let mut engine = engine.with_write_guard(move |_| {
        let mut seen = seen.lock().unwrap();
        *seen += 1;
        assert!(*seen < 100, "the check goes round in circles");
        Ok(())
    });

    let result = fixture.run(&mut engine, &[&home], Request::Copy(ConflictPolicy::Skip));

    let mut questions = questions.lock().unwrap().clone();
    questions.sort();
    let text = "is a link on the server that leads back to a folder it is in. Copying it would never end.";
    assert_eq!(questions, [format!("“drive” {text}"), format!("“self” {text}")]);
    let copy = fixture.destination_folder.join("ana");
    assert_eq!(list(&copy), ["Documents"], "{result:?}");
    assert_eq!(list(&copy.join("Documents")), ["notes.txt"]);
}

/// Moves the folder `data` into a new one of its name, as `archive`: it keeps
/// its number and its date.
fn rotate(data: &Path) {
    let aside = data.with_file_name("aside");
    let date = fs::metadata(data).unwrap().modified().unwrap();
    fs::rename(data, &aside).unwrap();
    fs::create_dir(data).unwrap();
    fs::rename(&aside, data.join("archive")).unwrap();
    assert_eq!(
        fs::metadata(data.join("archive")).unwrap().modified().unwrap(),
        date
    );
}

/// A share on which another program moves `data` so once the copy of it has
/// begun and before the copy lists it.
struct Rotated {
    data: PathBuf,
}

impl Provider for Rotated {
    fn is_on_share(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        Share.info(node, cancel)
    }

    fn create_directory(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        node.local_create_directory(cancel)?;
        if !self.data.join("archive").exists() {
            rotate(&self.data);
        }
        Ok(())
    }
}

/// A folder another program moved into a new one of its old name is no link
/// back up, neither when it was moved since the last operation nor while one
/// runs: all of it is checked and copied.
///
/// parity: XFER-017, XFER-020
#[test]
fn a_folder_moved_into_a_new_one_of_its_name_is_no_link() {
    for is_moved_meanwhile in [false, true] {
        let fixture = Fixture::new();
        let data = fixture.source_folder.join("data");
        fs::create_dir_all(data.join("old")).unwrap();
        write(&data.join("old/file.txt"), "old");
        let provider: Arc<dyn Provider> = if is_moved_meanwhile {
            Arc::new(Rotated { data: data.clone() })
        } else {
            Arc::new(Share)
        };
        let checked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&checked);
        let mut engine = fixture.engine(provider).with_write_guard(move |uri| {
            seen.lock().unwrap().push(uri.to_owned());
            Ok(())
        });

        if !is_moved_meanwhile {
            fixture.run(&mut engine, &[&data], Request::Copy(ConflictPolicy::Skip));
            fs::remove_dir_all(fixture.destination_folder.join("data")).unwrap();
            rotate(&data);
            checked.lock().unwrap().clear();
        }
        let result = fixture.run(&mut engine, &[&data], Request::Copy(ConflictPolicy::Skip));

        assert!(result.errors.is_empty(), "{is_moved_meanwhile}: {result:?}");
        let copy = fixture.destination_folder.join("data/archive/old/file.txt");
        assert_eq!(read(&copy), "old", "{is_moved_meanwhile}");
        let checked = checked.lock().unwrap();
        assert!(checked.iter().any(|uri| uri.ends_with("/archive/old/file.txt")));
    }
}

/// Also when nobody can ask the server about its links: its listings show
/// this kind.
///
/// parity: XFER-015
#[test]
fn a_folder_with_a_link_back_up_is_never_deleted() {
    let fixture = Fixture::new();
    let home = home_with_links_back_up(&fixture);
    let (engine, questions) = engine(&fixture, Arc::default());
    let mut engine = engine.with_folder_links(None);

    let result = fixture.run(&mut engine, &[&home], Request::Delete);

    assert!(result.done.is_empty(), "{result:?}");
    assert!(questions.lock().unwrap()[0].contains("so nothing was deleted"));
    assert_eq!(read(&fixture.source_folder.join("other.txt")), "precious");
    assert_eq!(read(&home.join("Documents/notes.txt")), "notes");
}

/// Without a password nobody can tell: the user is
/// asked before anything is touched, once for the operation, and No ends it.
///
/// parity: XFER-015
#[test]
fn nothing_uncertain_is_emptied_without_the_users_yes() {
    for (request, moves) in [
        (Request::Delete, false),
        (Request::Move(ConflictPolicy::Skip), true),
    ] {
        for agrees in [false, true] {
            let fixture = fixture();
            let (project, valuable) = (
                fixture.source_folder.join("project"),
                fixture.source_folder.join("valuable"),
            );
            let links = Arc::new(Links {
                silent: true,
                ..Links::default()
            });
            let (engine, _) = engine(&fixture, links);
            let asked = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&asked);
            let mut engine = engine.with_link_question(move |folder: &UncertainLinks| {
                seen.lock().unwrap().push(folder.clone());
                agrees
            });

            let result = fixture.run(&mut engine, &[&project, &valuable], request);

            let question = UncertainLinks {
                name: "project".to_owned(),
                moves,
            };
            assert_eq!(*asked.lock().unwrap(), [question], "asked once");
            assert_eq!(result.cancelled, !agrees, "{result:?}");
            if !agrees {
                assert!(result.done.is_empty() && result.errors.is_empty(), "{result:?}");
            }
            if !agrees {
                assert_eq!(read(&project.join("sub/b.txt")), "b");
                assert_eq!(read(&valuable.join("one.txt")), "precious");
            }
        }
    }
}

/// A single file, and a folder with nothing in it, lose nothing else. A
/// folder that only holds files may be a link itself. Where nobody can ask
/// the user, it stays.
///
/// parity: XFER-015
#[test]
fn only_what_is_certain_goes_without_a_question() {
    let fixture = fixture();
    let (project, valuable) = (
        fixture.source_folder.join("project"),
        fixture.source_folder.join("valuable"),
    );
    let empty = fixture.source_folder.join("empty");
    fs::create_dir(&empty).unwrap();
    write(&project.join("a.txt"), "a");
    let (engine, questions) = engine(&fixture, Arc::default());
    let mut engine = engine.with_folder_links(None);

    let sure = fixture.run(&mut engine, &[&project.join("a.txt"), &empty], Request::Delete);
    let link = fixture.run(&mut engine, &[&project.join("linked")], Request::Delete);

    assert_eq!(sure.done.len(), 2, "{sure:?}");
    assert!(link.done.is_empty(), "{link:?}");
    assert!(questions.lock().unwrap()[0].starts_with("“linked” was left as it is"));
    assert_eq!(read(&valuable.join("one.txt")), "precious");
}

/// A folder that merges into one of its name is emptied file by file, so a
/// link in it would lose what it leads to, also within one share.
///
/// parity: XFER-009, XFER-015
#[test]
fn a_merge_takes_nothing_out_of_a_linked_folder() {
    let fixture = fixture();
    let project = fixture.source_folder.join("project");
    fs::create_dir_all(fixture.destination_folder.join("project/linked")).unwrap();
    let mut engine = fixture
        .engine(Arc::new(MovingShare))
        .with_folder_links(Some(Arc::new(Links::default())));

    let result = fixture.run(&mut engine, &[&project], Request::Move(ConflictPolicy::Replace));

    assert!(result.done.is_empty(), "{result:?}");
    assert!(result.errors[0].contains("so nothing was moved"), "{result:?}");
    assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
}

/// Pasted into a link to its own folder, a cut file meets itself: replacing
/// it would delete the only one.
///
/// parity: XFER-009, XFER-013
#[test]
fn a_file_moved_onto_itself_through_a_link_stays() {
    let share: Arc<dyn Provider> = Arc::new(MovingShare);
    for provider in [share, Arc::new(Plain)] {
        let fixture = Fixture::new();
        let file = fixture.source_folder.join("only.txt");
        write(&file, "only");
        let link = fixture.root.join("link");
        symlink("source", &link).unwrap();
        let mut engine = fixture.engine(provider);

        let result = fixture.run(
            &mut engine,
            &[&file],
            Request::MoveInto(&link, ConflictPolicy::Replace),
        );

        assert_eq!(read(&file), "only", "{result:?}");
        assert!(result.done.is_empty(), "{result:?}");
        assert!(result.errors[0].contains("are the same file"), "{result:?}");
    }
}

/// This computer's own files.
struct Plain;

impl Provider for Plain {}

/// A share within which files are renamed.
struct MovingShare;

impl Provider for MovingShare {
    fn is_on_share(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        Share.info(node, cancel)
    }
}

/// An FTP or WebDAV server: with `follows` it shows its links as what they
/// lead to, else as links.
struct FileServer {
    follows: bool,
}

impl Provider for FileServer {
    fn may_hide_links(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        if self.follows {
            Share.info(node, cancel)
        } else {
            node.local_info(cancel)
        }
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        Share.move_native(node, target, cancel)
    }
}

/// Some FTP and WebDAV servers follow their links too, and nobody can ask
/// them which folders those are. One that shows a link shows them all, so
/// there nothing is asked.
///
/// parity: XFER-015
#[test]
fn a_server_that_may_hide_its_links_is_asked_about() {
    for follows in [true, false] {
        for request in [Request::Delete, Request::Move(ConflictPolicy::Skip)] {
            let fixture = fixture();
            let project = fixture.source_folder.join("project");
            let asked = Arc::new(Mutex::new(0));
            let count = Arc::clone(&asked);
            let mut engine = fixture
                .engine(Arc::new(FileServer { follows }))
                .with_move_by_copying_question(|_| true)
                .with_link_question(move |_| {
                    *count.lock().unwrap() += 1;
                    false
                });

            let result = fixture.run(&mut engine, &[&project], request);

            let case = format!("follows {follows}: {result:?}");
            assert_eq!(*asked.lock().unwrap(), usize::from(follows), "{case}");
            assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
            assert_eq!(project.join("sub/b.txt").exists(), follows, "{case}");
        }
    }
}
