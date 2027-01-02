// SPDX-License-Identifier: AGPL-3.0-only
//! Moves the backend cannot do natively, finished by a staged copy and the
//! removal of the copied source items (XFER-013). The Python app refused
//! these moves; Dolphin (KIO) copies and then deletes what it copied.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ox_core::transfer::{
    Cancellation, ConflictPolicy, FilesystemInfo, ItemIdentity, Node, NodeInfo, TransferEngine,
    TransferError, UnstorableAnswer,
};

use crate::transfer_support::{
    local::{LocalNode, Provider},
    *,
};

/// What happens while the source is being copied or removed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Event {
    /// Nothing unusual.
    None,
    /// Another program saves a new file into the source folder.
    FileAppears,
    /// The user cancels.
    Cancel,
    /// Removing a source item fails.
    RemovalFails,
    /// An editor saves `album/one.jpg` over its old version, by writing a
    /// new file and renaming it over the name, after the copy was built and
    /// before the source is removed.
    SavedOver,
    /// An editor changes a photo in place at that moment, without changing
    /// its size, on a drive that keeps dates in steps of two seconds.
    EditedInPlace,
    /// As [`Event::EditedInPlace`], but the photo was changed once before,
    /// just when the step of its first date was over: both changes have one
    /// date, being a moment apart.
    EditedTwice,
    /// The drive cannot write out what it holds in memory (the USB stick
    /// was pulled after the copy was published).
    FlushFails,
    /// The published copy is no longer at its place, another folder of its
    /// name is, as when the drive went and its mount point leads onto the
    /// disk below.
    ReplacedBeforeFlush,
}

/// A destination on another file system: the user's items cannot be moved
/// there natively, only the engine's staged copy is published.
struct OtherFilesystem {
    event: Event,
    /// The fixture's source folder.
    source_folder: PathBuf,
    cancel: Cancellation,
    /// The destination is FAT, which stores no links.
    fat: bool,
    /// What reached the destination's drive and left the source, in order.
    log: std::sync::Mutex<Vec<String>>,
    /// The first change of [`Event::EditedTwice`] is made.
    is_edited: AtomicBool,
}

impl OtherFilesystem {
    fn new(fixture: &Fixture, event: Event) -> Self {
        Self {
            event,
            source_folder: fixture.source_folder.clone(),
            cancel: fixture.cancel.clone(),
            fat: false,
            log: std::sync::Mutex::default(),
            is_edited: AtomicBool::new(false),
        }
    }
}

/// True for an item inside the engine's staging, which it publishes with a
/// rename in the destination's own file system.
fn is_staged(node: &LocalNode) -> bool {
    node.local_path().ancestors().skip(1).any(is_staging_path)
}

impl Provider for OtherFilesystem {
    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        let appearing = self.source_folder.join("album").join("new.jpg");
        match self.event {
            Event::FileAppears if !appearing.exists() => write(&appearing, "new photo"),
            Event::Cancel => self.cancel.cancel(),
            _ => {}
        }
        node.local_copy_file(target, cancel, progress)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if !is_staged(node) {
            return Err(TransferError::NotSupported("Native move unsupported.".into()));
        }
        if self.event == Event::SavedOver {
            let saved = self.source_folder.join("one.jpg.save");
            write(&saved, "one, edited");
            fs::rename(&saved, self.source_folder.join("album").join("one.jpg")).unwrap();
        }
        if matches!(self.event, Event::EditedInPlace | Event::EditedTwice) {
            for photo in [
                self.source_folder.join("album/one.jpg"),
                self.source_folder.join("one.jpg"),
            ] {
                if photo.exists() {
                    write(&photo, "ONE");
                }
            }
        }
        node.local_move_native(target, cancel)
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let step_of = |date: SystemTime| {
            let seconds = date.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
            SystemTime::UNIX_EPOCH + Duration::from_secs(seconds / 2 * 2)
        };
        let mut info = node.local_info(cancel)?;
        let is_photo =
            node.local_path().starts_with(&self.source_folder) && node.local_path().ends_with("one.jpg");
        if self.event == Event::EditedTwice && is_photo && !self.is_edited.load(Ordering::SeqCst) {
            let is_over = step_of(info.modified.unwrap()) + Duration::from_secs(2) <= SystemTime::now();
            if is_over && !self.is_edited.swap(true, Ordering::SeqCst) {
                write(node.local_path(), "One");
                info = node.local_info(cancel)?;
            }
        }
        if matches!(self.event, Event::EditedInPlace | Event::EditedTwice) {
            info.modified = info.modified.map(step_of);
        }
        Ok(info)
    }

    fn delete(&self, node: &LocalNode) -> Result<(), TransferError> {
        if self.event == Event::RemovalFails && node.local_path().starts_with(&self.source_folder) {
            return Err(TransferError::failed("Permission denied."));
        }
        if node.local_path().starts_with(&self.source_folder) {
            let name = node
                .local_path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            self.log.lock().unwrap().push(format!("delete {name}"));
        }
        node.local_delete()
    }

    fn flush(&self, node: &LocalNode, published: &[ItemIdentity]) -> Result<(), TransferError> {
        if node.local_path().starts_with(&self.source_folder) {
            return Ok(());
        }
        if self.event == Event::FlushFails {
            return Err(TransferError::failed("Input/output error."));
        }
        if self.event == Event::ReplacedBeforeFlush {
            // The published folder goes, and another of its name is there.
            let path = node.local_path();
            fs::rename(path, path.with_file_name("album, published")).unwrap();
            fs::create_dir(path).unwrap();
            write(&path.join("other.jpg"), "another photo");
        }
        node.local_flush(published)?;
        let name = node
            .local_path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        self.log.lock().unwrap().push(format!("flush {name}"));
        Ok(())
    }

    fn filesystem(&self, _node: &LocalNode) -> Option<FilesystemInfo> {
        self.fat.then(|| FilesystemInfo {
            kind: Some("msdos".into()),
            free: None,
            id: None,
        })
    }
}

/// An engine over `provider` whose user agrees to finish moves by copying.
fn consenting(fixture: &Fixture, provider: Arc<dyn Provider>) -> TransferEngine {
    fixture.engine(provider).with_move_by_copying_question(|_| true)
}

/// A folder `album` holding two photos.
fn album(fixture: &Fixture) -> PathBuf {
    let album = fixture.source_folder.join("album");
    fs::create_dir(&album).unwrap();
    write(&album.join("one.jpg"), "one");
    write(&album.join("two.jpg"), "two");
    album
}

/// A file saved into the source folder during the copy was never copied,
/// so it is kept where it is, and the user is told; everything that was
/// copied is removed from the source.
///
/// parity: XFER-013
#[test]
fn a_file_saved_into_the_source_during_the_move_is_kept() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(
        &fixture,
        Arc::new(OtherFilesystem::new(&fixture, Event::FileAppears)),
    );

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert_eq!(
        list(&fixture.destination_folder.join("album")),
        ["one.jpg", "two.jpg"]
    );
    assert_eq!(list(&source), ["new.jpg"]);
    assert_eq!(result.done.len(), 1, "{result:?}");
    let notice = format!(
        "album: 1 item appeared in the source during the move and was kept at {}.",
        file_uri(&source)
    );
    assert_eq!(result.errors, [notice]);
    fixture.assert_no_staging();
}

/// A cancel during the copy keeps the whole source and leaves nothing in
/// the destination; a removal that fails after publication names the copy.
///
/// parity: XFER-013
#[test]
fn a_cancelled_copy_or_a_failed_removal_keeps_the_source() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(&fixture, Arc::new(OtherFilesystem::new(&fixture, Event::Cancel)));

    let cancelled = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert!(cancelled.cancelled && cancelled.done.is_empty(), "{cancelled:?}");
    assert_eq!(list(&source), ["one.jpg", "two.jpg"]);
    assert!(list(&fixture.destination_folder).is_empty());

    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(
        &fixture,
        Arc::new(OtherFilesystem::new(&fixture, Event::RemovalFails)),
    );

    let failed = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    let copy = fixture.destination_folder.join("album");
    assert_eq!(list(&copy), ["one.jpg", "two.jpg"]);
    assert_eq!(list(&source), ["one.jpg", "two.jpg"]);
    assert!(failed.errors[0].contains(&file_uri(&copy)), "{failed:?}");
    assert!(failed.errors[0].contains("could not be removed"), "{failed:?}");
    // The copy is known to Undo as an item that moved, not as done.
    assert!(failed.done.is_empty());
    assert_eq!(failed.landed.len(), 1);
    assert_eq!(failed.landed[0].source, file_uri(&source));
    assert_eq!(failed.landed[0].destination, file_uri(&copy));
    fixture.assert_no_staging();
}

/// A copy that left out a link FAT cannot store is not the whole item, so
/// the source is kept and the error names the copy.
///
/// parity: XFER-013
#[test]
fn a_copy_that_left_items_out_keeps_the_source() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    symlink("one.jpg", source.join("cover")).unwrap();
    let provider = OtherFilesystem {
        fat: true,
        ..OtherFilesystem::new(&fixture, Event::None)
    };
    let mut engine =
        consenting(&fixture, Arc::new(provider)).with_unstorable_question(|_| UnstorableAnswer::Skip);

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    let copy = fixture.destination_folder.join("album");
    assert_eq!(list(&copy), ["one.jpg", "two.jpg"]);
    assert_eq!(list(&source), ["cover", "one.jpg", "two.jpg"]);
    assert!(result.errors[0].contains("the original was kept"), "{result:?}");
    assert!(result.errors[0].contains(&file_uri(&copy)), "{result:?}");
    fixture.assert_no_staging();
}

/// A copied file that an editor saves over before the source is removed is
/// a different file now: it is kept with its new content, and the user is
/// told; the unchanged photo is removed.
///
/// parity: XFER-013
#[test]
fn a_file_saved_over_after_its_copy_is_kept_with_its_new_content() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(
        &fixture,
        Arc::new(OtherFilesystem::new(&fixture, Event::SavedOver)),
    );

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    let copy = fixture.destination_folder.join("album");
    assert_eq!(list(&copy), ["one.jpg", "two.jpg"]);
    assert_eq!(read(&copy.join("one.jpg")), "one");
    assert_eq!(list(&source), ["one.jpg"]);
    assert_eq!(read(&source.join("one.jpg")), "one, edited");
    let notice = format!(
        "album: 1 item changed during the move and was kept at {}.",
        file_uri(&source)
    );
    assert_eq!(result.errors, [notice]);
    fixture.assert_no_staging();
}

/// A photo saved a moment ago and changed again during the move is kept,
/// also where the drive gives both the same date: it is read only once a
/// change gets another one. Alone and in a folder.
///
/// parity: XFER-013
#[test]
fn a_change_a_drive_of_coarse_dates_hides_is_never_lost() {
    for is_alone in [false, true] {
        let fixture = Fixture::new();
        let source = if is_alone {
            let photo = fixture.source_folder.join("one.jpg");
            write(&photo, "one");
            photo
        } else {
            album(&fixture)
        };
        let provider = OtherFilesystem::new(&fixture, Event::EditedInPlace);
        let mut engine = consenting(&fixture, Arc::new(provider));

        let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

        let (kept, copy) = if is_alone {
            (source.clone(), fixture.destination_folder.join("one.jpg"))
        } else {
            let copy = fixture.destination_folder.join("album/one.jpg");
            (source.join("one.jpg"), copy)
        };
        assert!(kept.exists(), "alone {is_alone}: {result:?}");
        assert_eq!(read(&kept), "ONE", "alone {is_alone}");
        assert_eq!(read(&copy), "one", "alone {is_alone}");
        assert!(
            result.errors[0].contains("1 item changed during the move"),
            "{result:?}"
        );
        fixture.assert_no_staging();
    }
}

/// A photo changed right after the wait for its date, so that its new date
/// hides the next change, is kept with the last one, whether the folder is
/// copied one by one or several files at once.
///
/// parity: XFER-013
#[test]
fn a_change_after_the_wait_for_a_date_hides_no_other() {
    for (photos, workers) in [(0, 1), (8, 16)] {
        let fixture = Fixture::new();
        let source = album(&fixture);
        for index in 0..photos {
            write(&source.join(format!("{index}.jpg")), "other");
        }
        let provider = Arc::new(OtherFilesystem::new(&fixture, Event::EditedTwice));
        let mut engine = consenting(&fixture, provider.clone()).with_copy_workers(workers);

        let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

        assert!(provider.is_edited.load(Ordering::SeqCst), "the test itself");
        let kept = source.join("one.jpg");
        let case = format!("{photos} others: {result:?}");
        assert!(kept.exists(), "{case}");
        assert_eq!(read(&kept), "ONE", "{case}");
        assert!(result.errors[0].contains("changed during the move"), "{case}");
        fixture.assert_no_staging();
    }
}

/// A move that leaves out an entry it cannot copy moves the rest and keeps
/// that entry, with the folders it is in, where it was, as Windows
/// Explorer does; the user is told why, not that it "appeared".
///
/// parity: XFER-013, OPS-047
#[test]
fn a_move_keeps_the_entries_it_could_not_copy() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    fs::create_dir(source.join("extras")).unwrap();
    write(&source.join("extras").join("three.jpg"), "three");
    make_fifo(&source.join("extras").join("pipe"));
    let mut engine = consenting(&fixture, Arc::new(OtherFilesystem::new(&fixture, Event::None)));

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    let copy = fixture.destination_folder.join("album");
    assert_eq!(list(&copy), ["extras", "one.jpg", "two.jpg"]);
    assert_eq!(list(&copy.join("extras")), ["three.jpg"]);
    assert_eq!(
        list(&source),
        ["extras"],
        "only the folder of what was left out stays"
    );
    assert_eq!(list(&source.join("extras")), ["pipe"]);
    assert!(
        result
            .errors
            .iter()
            .any(|error| error.starts_with("album/extras/pipe: ")),
        "{result:?}"
    );
    assert!(
        result
            .errors
            .iter()
            .any(|error| error.contains("1 item could not be moved and was kept")),
        "{result:?}"
    );
    assert!(
        !result.errors.iter().any(|error| error.contains("appeared")),
        "{result:?}"
    );
    fixture.assert_no_staging();
}

/// The copy of a move is written out to its drive before any original is
/// removed: a USB stick pulled, or the power lost, right after the move
/// otherwise loses both, as the originals are gone and the copy was only
/// in memory. A drive that cannot write it out keeps every original.
///
/// parity: XFER-013
#[test]
fn the_copy_reaches_its_drive_before_an_original_is_removed() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    let provider = Arc::new(OtherFilesystem::new(&fixture, Event::None));
    let mut engine = consenting(&fixture, provider.clone());

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert!(!source.exists());
    let log = provider.log.lock().unwrap().clone();
    let flushed = log.iter().position(|step| step == "flush album");
    let first_removal = log.iter().position(|step| step.starts_with("delete "));
    assert!(
        flushed.is_some() && flushed < first_removal,
        "the copy is written out first: {log:?}"
    );
    fixture.assert_no_staging();

    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(
        &fixture,
        Arc::new(OtherFilesystem::new(&fixture, Event::FlushFails)),
    );

    let failed = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert_eq!(list(&source), ["one.jpg", "two.jpg"], "every original is kept");
    let copy = fixture.destination_folder.join("album");
    assert_eq!(failed.errors.len(), 1, "{failed:?}");
    assert!(failed.errors[0].contains(&file_uri(&copy)), "{failed:?}");
    assert!(failed.errors[0].contains("the original was kept"), "{failed:?}");
    fixture.assert_no_staging();
}

/// What is written out before an original goes is the copy the move
/// published, by the device and inode recorded before publication: when
/// another folder of its name is at its place by then, as the disk below
/// a mount point of a drive that went can hold, nothing is taken as
/// written out and every original is kept.
///
/// parity: XFER-013
#[test]
fn an_original_is_kept_when_another_item_took_the_copys_place() {
    let fixture = Fixture::new();
    let source = album(&fixture);
    let mut engine = consenting(
        &fixture,
        Arc::new(OtherFilesystem::new(&fixture, Event::ReplacedBeforeFlush)),
    );

    let failed = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert_eq!(list(&source), ["one.jpg", "two.jpg"], "every original is kept");
    assert_eq!(failed.errors.len(), 1, "{failed:?}");
    assert!(failed.errors[0].contains("the original was kept"), "{failed:?}");
}

/// One folder under two addresses of its server, which tell no file numbers:
/// nothing but the staging shows that they are one. One that `remembers`
/// answers from the listing of the folder it made before.
#[derive(Default)]
struct TwoAddresses {
    remembers: bool,
    is_listed_again: AtomicBool,
}

impl Provider for TwoAddresses {
    fn is_remembered(&self) -> bool {
        self.remembers
    }

    fn refresh_listing(
        &self,
        _node: &LocalNode,
        _cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        self.is_listed_again.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn exists(&self, node: &LocalNode, _cancel: Option<&Cancellation>) -> bool {
        // The old listing has nothing of the staging under the first address.
        let path = node.local_path();
        let is_staging = path.to_string_lossy().contains("/source/.winspace-transfer-");
        let knows = !self.remembers || self.is_listed_again.swap(false, Ordering::SeqCst);
        (knows || !is_staging) && node.local_exists()
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let info = node.local_info(cancel)?;
        Ok(NodeInfo {
            identity: None,
            modified: None,
            ..info
        })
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
            Err(TransferError::NotSupported("Another server.".into()))
        }
    }

    fn flush(&self, _node: &LocalNode, _published: &[ItemIdentity]) -> Result<(), TransferError> {
        Ok(())
    }

    fn replace_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains(".winspace-transfer-") {
            node.local_replace_native(target, cancel)
        } else {
            Err(TransferError::NotSupported("Another server.".into()))
        }
    }
}

/// An FTP server as `GVfs` shows it: what an item is comes from the last
/// listing of its folder. Another program saves over each file as soon as
/// it is copied, unless it is `quiet`.
#[derive(Default)]
struct Remembering {
    listings: Mutex<HashMap<PathBuf, NodeInfo>>,
    quiet: bool,
    /// How long the server takes to list a folder.
    takes: Duration,
    /// The folders listed again, one for each time.
    listed: Mutex<Vec<PathBuf>>,
}

impl Provider for Remembering {
    fn is_remembered(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let mut listings = self.listings.lock().unwrap();
        if let Some(remembered) = listings.get(node.local_path()) {
            return Ok(remembered.clone());
        }
        let info = NodeInfo {
            identity: None,
            ..node.local_info(cancel)?
        };
        listings.insert(node.local_path().to_path_buf(), info.clone());
        Ok(info)
    }

    fn refresh_listing(&self, node: &LocalNode, _cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        std::thread::sleep(self.takes);
        let mut listings = self.listings.lock().unwrap();
        listings.retain(|path, _| path.parent() != Some(node.local_path()));
        self.listed.lock().unwrap().push(node.local_path().to_path_buf());
        Ok(())
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        node.local_copy_file(target, cancel, progress)?;
        if !self.quiet {
            write(node.local_path(), "a newer and longer version");
        }
        Ok(())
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
            Err(TransferError::NotSupported("Another server.".into()))
        }
    }

    fn flush(&self, _node: &LocalNode, _published: &[ItemIdentity]) -> Result<(), TransferError> {
        Ok(())
    }

    fn replace_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains(".winspace-transfer-") {
            node.local_replace_native(target, cancel)
        } else {
            Err(TransferError::NotSupported("Another server.".into()))
        }
    }
}

/// Moved onto itself under the server's other address and told to replace,
/// an item stays: its copy took its place and then went as the original.
///
/// parity: XFER-013
#[test]
fn an_item_moved_onto_itself_under_another_address_stays() {
    for remembers in [false, true] {
        let fixture = Fixture::new();
        let file = fixture.source_folder.join("only.txt");
        let folder = fixture.source_folder.join("Plans");
        write(&file, "only");
        fs::create_dir(&folder).unwrap();
        write(&folder.join("roof.txt"), "roof");
        let other_address = fixture.root.join("other-address");
        symlink("source", &other_address).unwrap();
        let mut engine = fixture
            .engine(Arc::new(TwoAddresses {
                remembers,
                ..TwoAddresses::default()
            }))
            .with_move_by_copying_question(|_| true);

        let result = fixture.run(
            &mut engine,
            &[&file, &folder],
            Request::MoveInto(&other_address, ConflictPolicy::Replace),
        );

        assert_eq!(read(&file), "only", "{result:?}");
        assert_eq!(read(&folder.join("roof.txt")), "roof", "{result:?}");
        assert!(result.done.is_empty(), "{result:?}");
        assert!(result.errors[0].contains("are the same file"), "{result:?}");
        assert_eq!(
            list(&fixture.source_folder),
            ["Plans", "only.txt"],
            "no staging stays"
        );
    }
}

/// A file somebody else saves while it is moved off an FTP server stays,
/// alone and in a folder, though the old listing still tells what it was. A
/// change from before the move is no reason to keep it.
///
/// parity: XFER-013
#[test]
fn a_file_saved_during_a_move_off_ftp_stays() {
    for item in ["plan.txt", "Plans"] {
        let fixture = Fixture::new();
        let source = fixture.source_folder.join(item);
        let file = if item == "Plans" {
            source.join("roof.txt")
        } else {
            source.clone()
        };
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write(&file, "v1");
        let mut engine = fixture
            .engine(Arc::new(Remembering::default()))
            .with_move_by_copying_question(|_| true);

        let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

        assert_eq!(read(&file), "a newer and longer version", "{result:?}");
        let copy = fixture.destination_folder.join(item);
        let copy = if item == "Plans" {
            copy.join("roof.txt")
        } else {
            copy
        };
        assert_eq!(read(&copy), "v1");
        assert!(result.errors[0].contains("changed during the move"), "{result:?}");
    }
}

/// Many files of one FTP folder are moved with one listing for each, which
/// has to be made after its copy, and none for the look before the copy: the
/// one before it will do.
///
/// parity: XFER-013
#[test]
fn many_files_moved_off_ftp_share_their_listings() {
    const COUNT: usize = 40;
    let fixture = Fixture::new();
    let files: Vec<PathBuf> = (0..COUNT)
        .map(|number| fixture.source_folder.join(format!("{number}.txt")))
        .collect();
    for file in &files {
        write(file, "text");
    }
    let provider = Arc::new(Remembering {
        quiet: true,
        ..Remembering::default()
    });
    let mut engine = fixture
        .engine(Arc::clone(&provider) as Arc<dyn Provider>)
        .with_move_by_copying_question(|_| true);
    let sources: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();

    let result = fixture.run(&mut engine, &sources, Request::Move(ConflictPolicy::Skip));

    assert_eq!(result.done.len(), COUNT, "{result:?}");
    assert!(list(&fixture.source_folder).is_empty());
    let listed = provider.listed.lock().unwrap();
    let of_the_source = listed.iter().filter(|folder| **folder == fixture.source_folder);
    let count = of_the_source.count();
    assert!((COUNT..COUNT + 8).contains(&count), "{count} listings");
}

/// A folder that takes longer to list than a listing counts as new is not
/// listed once for each of its files.
///
/// parity: XFER-013
#[test]
fn a_folder_slow_to_list_is_not_listed_for_each_file() {
    let fixture = Fixture::new();
    let folder = fixture.source_folder.join("Plans");
    fs::create_dir(&folder).unwrap();
    for number in 0..10 {
        write(&folder.join(format!("{number}.txt")), "text");
    }
    let provider = Arc::new(Remembering {
        quiet: true,
        takes: Duration::from_millis(1100),
        ..Remembering::default()
    });
    let mut engine = fixture
        .engine(Arc::clone(&provider) as Arc<dyn Provider>)
        .with_move_by_copying_question(|_| true);

    let result = fixture.run(&mut engine, &[&folder], Request::Move(ConflictPolicy::Skip));

    assert_eq!(result.done.len(), 1, "{result:?}");
    assert!(!folder.exists());
    let listed = provider.listed.lock().unwrap();
    let count = listed.iter().filter(|listed| **listed == folder).count();
    assert!(count <= 2, "{count} listings");
}

/// What the destination holds is asked of an FTP server again before a taken
/// name is decided about: the old listing would tell the size and date of a
/// version that somebody else has long saved over.
///
/// parity: OPS-028
#[test]
fn a_taken_name_on_ftp_is_looked_at_again() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("plan.txt");
    let there = fixture.destination_folder.join("plan.txt");
    write(&source, "mine");
    write(&there, "old");
    let provider = Arc::new(Remembering::default());
    let known_size = || {
        let nodes = LocalNode::factory(Arc::clone(&provider) as Arc<dyn Provider>);
        nodes(&file_uri(&there)).unwrap().info(None).unwrap().size
    };
    assert_eq!(known_size(), 3);
    write(&there, "a newer and longer version");
    assert_eq!(known_size(), 3, "the listing is remembered");
    let mut engine = fixture.engine(Arc::clone(&provider) as Arc<dyn Provider>);

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(result.skipped.len(), 1, "{result:?}");
    assert_eq!(known_size(), 26, "{result:?}");
}
