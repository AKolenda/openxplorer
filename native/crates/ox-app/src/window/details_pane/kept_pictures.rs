// SPDX-License-Identifier: AGPL-3.0-only
//! The photos and document covers kept by the Details pane, and how it
//! reads a photo for its preview and its Details rows together.
//!
//! On a share, reading a photo is a download. The pane therefore keeps the
//! last few pictures it decoded, with the details read from them, in memory
//! only ([`KeptPictures`]): going back to one asks for the file's
//! [`Version`] and reads nothing else while that is unchanged. A version is
//! always asked for before the file's bytes are read, so bytes written
//! meanwhile are never kept as the version before them.
//!
//! A photo on a share that is read is downloaded once: its first bytes go
//! to the reader of its details too ([`DetailsStart`]). A local file is
//! read by each on its own, at the same time, as reading it again costs
//! nothing.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::glib::thread_guard::ThreadGuard;
use gtk::prelude::*;
use gtk::{gdk, gio};

use super::contents::{
    allowed, open_plain_file, picture_source, preview_source, PictureSource, PreviewSource,
};
use super::preview_page::PreviewFile;
use crate::media_details::{HeadReader, MediaDetails};
use crate::picture_guard::{self, Limits, Refusal};
use crate::thumbnails::documents::Format;

/// The most memory the kept pictures take, in decoded bytes: over a hundred
/// at the pane's usual size, a few in a very wide pane at 2x.
const KEPT_BYTES: usize = 32 * 1024 * 1024;

/// The most pictures, and the most files' details, kept.
const KEPT_COUNT: usize = 64;

/// A file changed more recently than this may change again without its time
/// showing it, on a file system that counts in steps of up to two seconds:
/// its picture is not kept.
const SETTLED: Duration = Duration::from_secs(2);

/// What a [`Version`] is made of.
const VERSION_ATTRIBUTES: &str = "standard::type,standard::size,etag::value,unix::device,unix::inode,\
    time::modified,time::modified-usec,time::changed,time::changed-usec";

/// What tells a file from the same file edited, rotated or replaced: its
/// size and dates, and where the file system gives them its number and tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Version {
    size: u64,
    /// Seconds and microseconds.
    modified: (u64, u32),
    changed: (u64, u32),
    file: (u32, u64),
    tag: Option<String>,
}

impl Version {
    /// The version `info` gives; `None` without a size or a date, which
    /// could not tell an edited file.
    fn of(info: &gio::FileInfo) -> Option<Self> {
        let has = |attribute| info.has_attribute(attribute);
        if !has("standard::size") || !has("time::modified") {
            return None;
        }
        let time = |seconds, micros| (info.attribute_uint64(seconds), info.attribute_uint32(micros));
        Some(Self {
            size: u64::try_from(info.size()).ok()?,
            modified: time("time::modified", "time::modified-usec"),
            changed: time("time::changed", "time::changed-usec"),
            file: (
                info.attribute_uint32("unix::device"),
                info.attribute_uint64("unix::inode"),
            ),
            tag: info.etag().map(String::from),
        })
    }

    /// The version of `file` now, after its links. Blocks.
    fn read(file: &gio::File, cancel: &gio::Cancellable) -> Option<Self> {
        let info = file.query_info(VERSION_ATTRIBUTES, gio::FileQueryInfoFlags::NONE, Some(cancel));
        Self::of(&info.ok()?)
    }

    /// This version, just read, to keep what is now read of the file as:
    /// none unless the file was last changed long enough ago ([`SETTLED`])
    /// that another change shows in its dates.
    fn settled(self) -> Option<Self> {
        self.settled_at(SystemTime::now())
    }

    fn settled_at(self, started: SystemTime) -> Option<Self> {
        let changed = UNIX_EPOCH.checked_add(Duration::from_secs(self.modified.0.max(self.changed.0)))?;
        let age = started.duration_since(changed);
        age.is_ok_and(|age| age > SETTLED).then_some(self)
    }
}

/// A picture kept, decoded to fit `fit`.
#[derive(Debug, Clone)]
struct Picture {
    uri: String,
    version: Version,
    fit: (i32, i32),
    texture: gdk::Texture,
    /// The picture's own size, from its header.
    size: (i32, i32),
}

impl Picture {
    /// The memory it takes, at four bytes a pixel.
    fn bytes(&self) -> usize {
        let side = |side: i32| usize::try_from(side).unwrap_or(0);
        side(self.texture.width())
            .saturating_mul(side(self.texture.height()))
            .saturating_mul(4)
    }
}

/// The last pictures and details a pane read, the latest last.
#[derive(Debug, Default)]
pub(super) struct KeptPictures {
    pictures: Vec<Picture>,
    details: Vec<(String, Version, MediaDetails)>,
}

/// What is kept of one file, to use only once its version is found to be
/// the same.
#[derive(Debug, Default)]
pub(super) struct Kept {
    picture: Option<Picture>,
    details: Option<(Version, MediaDetails)>,
}

impl KeptPictures {
    /// What is kept of the file at `uri` for a preview of `fit`.
    pub(super) fn of(&mut self, uri: &str, fit: (i32, i32)) -> Kept {
        let at = self
            .pictures
            .iter()
            .position(|kept| kept.uri == uri && kept.fit == fit);
        // The latest used is dropped last.
        let picture = at.map(|at| {
            let picture = self.pictures.remove(at);
            self.pictures.push(picture.clone());
            picture
        });
        let details = self.details.iter().find(|(kept, _, _)| kept == uri);
        Kept {
            picture,
            details: details.map(|(_, version, details)| (version.clone(), details.clone())),
        }
    }

    /// Keeps `read`, the picture of the file at `uri` for a preview of
    /// `fit`, in place of the one before.
    pub(super) fn keep(&mut self, uri: &str, fit: (i32, i32), read: &ReadPicture) {
        self.pictures.retain(|kept| kept.uri != uri);
        let Some(version) = read.version.clone() else {
            return;
        };
        self.pictures.push(Picture {
            uri: uri.to_owned(),
            version,
            fit,
            texture: read.texture.clone(),
            size: read.size,
        });
        while self.pictures.len() > KEPT_COUNT || self.bytes() > KEPT_BYTES {
            self.pictures.remove(0);
        }
    }

    /// Keeps the `details` read of the file at `uri` as it was at
    /// `version`.
    pub(super) fn keep_details(&mut self, uri: &str, version: Version, details: MediaDetails) {
        self.details.retain(|(kept, _, _)| kept != uri);
        if self.details.len() >= KEPT_COUNT {
            self.details.remove(0);
        }
        self.details.push((uri.to_owned(), version, details));
    }

    /// Forgets everything.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The memory the pictures take.
    fn bytes(&self) -> usize {
        self.pictures.iter().map(Picture::bytes).sum()
    }

    /// How many pictures are kept, for tests.
    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.pictures.len()
    }
}

/// Where a photo's details come from.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum DetailsSource {
    /// They are kept, and shown with the picture.
    Preview,
    /// They are read from these first bytes of the file.
    Head(Vec<u8>),
    /// The file is read for them on its own.
    File,
}

/// Where a photo's details come from, and the version they are kept for.
pub(super) type DetailsFound = (DetailsSource, Option<Version>);

/// Tells the reader of a photo's details where to begin, once, while the
/// photo is read for its preview. Dropped without a word (the photo could
/// not be read, or enough of it was not), the reader reads the file on its
/// own.
#[derive(Debug)]
pub(super) struct DetailsStart(async_channel::Sender<DetailsFound>);

/// Receives what a [`DetailsStart`] tells.
pub(super) type DetailsWait = async_channel::Receiver<DetailsFound>;

impl DetailsStart {
    pub(super) fn new() -> (Self, DetailsWait) {
        let (sender, wait) = async_channel::bounded(1);
        (Self(sender), wait)
    }

    fn tell(self, source: DetailsSource, version: Option<Version>) {
        // Nobody waits once the selection moved on.
        let _ = self.0.try_send((source, version));
    }
}

/// A picture read for the preview.
#[derive(Debug)]
pub(super) struct ReadPicture {
    pub(super) texture: gdk::Texture,
    /// The picture's own size, from its header.
    pub(super) size: (i32, i32),
    /// The version it was read of; `None` when it must not be kept.
    pub(super) version: Option<Version>,
    /// The file's details, when they were kept with the picture.
    pub(super) details: Option<MediaDetails>,
}

/// A document cover, kept only in this pane. On a cache hit the file
/// server answers a metadata query without having to send the file again.
/// Only a successfully rendered page is kept, never a fallback icon.
pub(super) fn read_cover(
    file: &PreviewFile,
    format: Format,
    pixels: i32,
    kept: &Kept,
    cancel: &gio::Cancellable,
) -> Result<Option<ReadPicture>, Refusal> {
    // A long download must not make a file still being written look settled.
    let started = SystemTime::now();
    let render = |path: &Path, version: Option<Version>| {
        let version = version.and_then(|version| version.settled_at(started));
        let page = format.cover(path, pixels, cancel)?;
        Some(ReadPicture {
            texture: gdk::Texture::for_pixbuf(&page),
            size: (page.width(), page.height()),
            version,
            details: None,
        })
    };
    match preview_source(&file.uri, file.local_only, cancel).ok_or(Refusal::Unreadable)? {
        PreviewSource::Path(path) => {
            if !allowed(&path, file.local_only) {
                return Err(Refusal::Unreadable);
            }
            // Check the file type and version in the same request. A pipe
            // or device must never be passed to the renderer.
            let info = gio::File::for_path(&path)
                .query_info(VERSION_ATTRIBUTES, gio::FileQueryInfoFlags::NONE, Some(cancel))
                .map_err(|_| Refusal::Unreadable)?;
            if info.file_type() != gio::FileType::Regular {
                return Err(Refusal::Unreadable);
            }
            let version = Version::of(&info);
            Ok(unchanged(kept, version.as_ref(), &mut None).or_else(|| render(&path, version)))
        }
        PreviewSource::Unmounted => {
            if kept.picture.is_some() {
                let version = Version::read(&gio::File::for_uri(&file.uri), cancel);
                if let Some(page) = unchanged(kept, version.as_ref(), &mut None) {
                    return Ok(Some(page));
                }
            }
            let (download, info) = format
                .download(&file.uri, VERSION_ATTRIBUTES, cancel)
                .ok_or(Refusal::Unreadable)?;
            Ok(render(&download.path, info.as_ref().and_then(Version::of)))
        }
    }
}

/// The picture of `file` for a preview of `fit`: the one in `kept` while
/// the file is unchanged, else read and decoded. The reader of the file's
/// details is told through `start`. Blocks.
pub(super) fn read(
    file: &PreviewFile,
    fit: (i32, i32),
    kept: &Kept,
    start: Option<DetailsStart>,
    cancel: &gio::Cancellable,
) -> Result<ReadPicture, Refusal> {
    match picture_source(file)? {
        // As before: an archive's member is unpacked each time.
        PictureSource::Archive(inside) => {
            drop(start);
            let decoded = crate::archive_view::decode_archive_picture(&inside, file.local_only, fit, cancel)?;
            Ok(ReadPicture {
                texture: gdk::Texture::for_pixbuf(&decoded.pixbuf),
                size: (decoded.width, decoded.height),
                version: None,
                details: None,
            })
        }
        PictureSource::Share(share) => read_share(&share, fit, kept, start, cancel),
        PictureSource::Local(path) => read_local(&path, fit, kept, start, cancel),
    }
}

/// The picture kept, with the details kept, if it is of `version`; the
/// reader of the details is told whether it has anything to read.
fn unchanged(
    kept: &Kept,
    version: Option<&Version>,
    start: &mut Option<DetailsStart>,
) -> Option<ReadPicture> {
    let version = version?;
    let picture = kept
        .picture
        .as_ref()
        .filter(|picture| picture.version == *version)?;
    let details = kept.details.as_ref().filter(|(read_of, _)| read_of == version);
    if let Some(start) = start.take() {
        let source = match details {
            Some(_) => DetailsSource::Preview,
            None => DetailsSource::File,
        };
        start.tell(source, Some(version.clone()));
    }
    Some(ReadPicture {
        texture: picture.texture.clone(),
        size: picture.size,
        version: Some(version.clone()),
        details: details.map(|(_, details)| details.clone()),
    })
}

/// The picture of the plain file at `path`, whose details are read beside
/// it.
fn read_local(
    path: &Path,
    fit: (i32, i32),
    kept: &Kept,
    mut start: Option<DetailsStart>,
    cancel: &gio::Cancellable,
) -> Result<ReadPicture, Refusal> {
    let version = Version::read(&gio::File::for_path(path), cancel);
    if let Some(picture) = unchanged(kept, version.as_ref(), &mut start) {
        return Ok(picture);
    }
    let version = version.and_then(Version::settled);
    if let Some(start) = start {
        start.tell(DetailsSource::File, version.clone());
    }
    let failed = Arc::new(AtomicBool::new(false));
    let source = Watched {
        inner: open_plain_file(path).ok_or(Refusal::Unreadable)?,
        failed: Arc::clone(&failed),
    };
    decoded(source, fit, cancel, &failed, || version)
}

/// The picture of the file `share` on a share, whose first bytes the reader
/// of its details is given too.
fn read_share(
    share: &gio::File,
    fit: (i32, i32),
    kept: &Kept,
    mut start: Option<DetailsStart>,
    cancel: &gio::Cancellable,
) -> Result<ReadPicture, Refusal> {
    // Asked only when there is a picture to show for the answer: a file
    // that is read tells its version once it is open.
    if kept.picture.is_some() {
        let version = Version::read(share, cancel);
        if let Some(picture) = unchanged(kept, version.as_ref(), &mut start) {
            return Ok(picture);
        }
    }
    let version = Arc::new(Mutex::new(None));
    let failed = Arc::new(AtomicBool::new(false));
    let source = Watched {
        inner: Download {
            file: share.clone(),
            cancel: cancel.clone(),
            stream: None,
            size: None,
            version: Arc::clone(&version),
            start,
            head: HeadReader::default(),
        },
        failed: Arc::clone(&failed),
    };
    decoded(source, fit, cancel, &failed, || {
        version.lock().unwrap_or_else(PoisonError::into_inner).take()
    })
}

/// The picture `source` gives, decoded, with the `version` it is kept as:
/// none for one whose reading `failed`, as a picture cut short can still be
/// shown.
fn decoded(
    source: impl Read + Send + 'static,
    fit: (i32, i32),
    cancel: &gio::Cancellable,
    failed: &AtomicBool,
    version: impl FnOnce() -> Option<Version>,
) -> Result<ReadPicture, Refusal> {
    let decoded = picture_guard::decode_file_to_fit(source, fit.0, fit.1, Limits::DISPLAY, Some(cancel))?;
    let whole = !failed.load(Ordering::Acquire);
    Ok(ReadPicture {
        texture: gdk::Texture::for_pixbuf(&decoded.pixbuf),
        size: (decoded.width, decoded.height),
        version: version().filter(|_| whole),
        details: None,
    })
}

/// A file being read, which notes that a read failed.
struct Watched<R> {
    inner: R,
    failed: Arc<AtomicBool>,
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer);
        if read.is_err() {
            self.failed.store(true, Ordering::Release);
        }
        read
    }
}

/// A photo on a share being downloaded for its preview. Opened by the
/// first read, on the thread that feeds the decoder, so a share that
/// stopped answering holds only that thread.
struct Download {
    file: gio::File,
    cancel: gio::Cancellable,
    /// Read and dropped by the thread that opened it.
    stream: Option<ThreadGuard<gio::FileInputStream>>,
    size: Option<u64>,
    /// The version to keep the picture as.
    version: Arc<Mutex<Option<Version>>>,
    /// The reader of the details, while it waits.
    start: Option<DetailsStart>,
    /// The file's first bytes, while it waits.
    head: HeadReader,
}

impl Download {
    /// Opens the file and finds its version, before any byte is read.
    fn open(&mut self) -> std::io::Result<gio::FileInputStream> {
        let stream = self
            .file
            .read(Some(&self.cancel))
            .map_err(std::io::Error::other)?;
        let version = stream
            .query_info(VERSION_ATTRIBUTES, Some(&self.cancel))
            .ok()
            .and_then(|info| Version::of(&info));
        self.size = version.as_ref().map(|version| version.size);
        *self.version.lock().unwrap_or_else(PoisonError::into_inner) = version.and_then(Version::settled);
        Ok(stream)
    }

    /// Takes `bytes`, the next ones read, for the reader of the details,
    /// and hands them over once they are all it needs.
    fn share_head(&mut self, bytes: &[u8]) {
        if self.start.is_none() || !self.head.take(bytes, self.size) {
            return;
        }
        if let Some(start) = self.start.take() {
            let version = self.version.lock().unwrap_or_else(PoisonError::into_inner);
            let head = std::mem::take(&mut self.head).bytes();
            start.tell(DetailsSource::Head(head), version.clone());
        }
    }
}

impl Read for Download {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.stream.is_none() {
            self.stream = Some(ThreadGuard::new(self.open()?));
        }
        let stream = self.stream.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        let read = stream
            .get_ref()
            .read(&mut *buffer, Some(&self.cancel))
            .map_err(std::io::Error::other)?;
        self.share_head(buffer.get(..read).unwrap_or_default());
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_details::tests::{camera_exif, jpeg_with_exif};

    fn version(size: u64) -> Version {
        Version {
            size,
            modified: (1_700_000_000, 0),
            changed: (1_700_000_000, 0),
            file: (1, size),
            tag: None,
        }
    }

    fn picture(width: i32, height: i32, version: Option<Version>) -> ReadPicture {
        let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, width, height)
            .expect("pixels");
        ReadPicture {
            texture: gdk::Texture::for_pixbuf(&pixbuf),
            size: (width, height),
            version,
            details: None,
        }
    }

    /// The kept pictures never take more than their share of memory, and
    /// the ones used longest ago go first.
    ///
    /// parity: PROP-011
    #[gtk::test]
    fn the_kept_pictures_stay_within_their_memory() {
        let mut kept = KeptPictures::default();
        // Eight megabytes each.
        for number in 0..6 {
            kept.keep(
                &format!("file:///{number}"),
                (1, 1),
                &picture(2048, 1024, Some(version(number))),
            );
            assert!(kept.bytes() <= KEPT_BYTES);
            assert!(kept.of("file:///0", (1, 1)).picture.is_some(), "used each time");
        }
        assert_eq!(kept.count(), 4);
        assert!(kept.of("file:///1", (1, 1)).picture.is_none());
        assert!(kept.of("file:///5", (1, 1)).picture.is_some());
        assert!(kept.of("file:///5", (2, 2)).picture.is_none(), "another size");

        kept.keep("file:///huge", (1, 1), &picture(4096, 4096, Some(version(9))));
        assert!(kept.bytes() <= KEPT_BYTES, "larger than all the room");
        for number in 0..200 {
            let uri = format!("file:///small/{number}");
            kept.keep(&uri, (1, 1), &picture(4, 4, Some(version(number))));
            kept.keep_details(&uri, version(number), MediaDetails::default());
        }
        assert_eq!((kept.count(), kept.details.len()), (KEPT_COUNT, KEPT_COUNT));
        kept.keep("file:///small/199", (1, 1), &picture(4, 4, None));
        assert!(
            kept.of("file:///small/199", (1, 1)).picture.is_none(),
            "one not to be kept takes the old one with it"
        );
        kept.clear();
        assert_eq!((kept.count(), kept.details.len()), (0, 0));
    }

    /// A photo on a share is read once: the reader of its details gets the
    /// bytes read for the preview. Read again it comes from memory, with
    /// its details, unless the file is another.
    ///
    /// parity: PROP-011, PROP-034
    #[gtk::test]
    fn a_shares_photo_is_read_once_and_again_only_when_it_changed() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("Harbour.jpg");
        let photo = jpeg_with_exif(64, 48, &camera_exif());
        std::fs::write(&path, &photo).expect("the photo");
        let share = gio::File::for_path(&path);
        let cancel = gio::Cancellable::new();
        let read = |kept| {
            let (start, wait) = DetailsStart::new();
            let read = read_share(&share, (32, 32), &kept, Some(start), &cancel).expect("a picture");
            (read, wait.try_recv().ok())
        };

        let (first, told) = read(Kept::default());
        assert_eq!(first.size, (64, 48));
        let Some((DetailsSource::Head(head), None)) = told else {
            panic!("the first bytes are handed over: {told:?}");
        };
        assert!(photo.starts_with(&head));
        assert_eq!(first.version, None, "written just now, it may change unseen");
        let at_open = Version::read(&share, &cancel).expect("a version");

        let mut pictures = KeptPictures::default();
        let first = ReadPicture {
            version: Some(at_open.clone()),
            ..first
        };
        pictures.keep("smb://nas/a", (32, 32), &first);
        let details = MediaDetails {
            title: Some("Harbour".to_owned()),
            ..MediaDetails::default()
        };
        pictures.keep_details("smb://nas/a", at_open, details.clone());
        let (again, told) = read(pictures.of("smb://nas/a", (32, 32)));
        assert_eq!(again.texture, first.texture, "from memory");
        assert_eq!(again.details, Some(details), "with its details");
        assert!(matches!(told, Some((DetailsSource::Preview, _))), "{told:?}");

        // Another photo of the same length and date in its place.
        let date = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .expect("a date");
        let mut turned = photo.clone();
        let last = turned.len() - 3;
        turned[last] ^= 0x10;
        let other = folder.path().join("Other.jpg");
        std::fs::write(&other, &turned).expect("the other photo");
        std::fs::File::options()
            .write(true)
            .open(&other)
            .and_then(|file| file.set_modified(date))
            .expect("the same date");
        std::fs::rename(&other, &path).expect("replaced");
        let (replaced, told) = read(pictures.of("smb://nas/a", (32, 32)));
        assert_ne!(replaced.texture, first.texture, "read again");
        assert_eq!(replaced.details, None);
        assert!(matches!(told, Some((DetailsSource::Head(_), _))), "{told:?}");
    }

    /// A read that fails part way leaves no picture to keep, though what
    /// came may still be shown.
    ///
    /// parity: PROP-011
    #[gtk::test]
    fn a_photo_cut_short_by_the_network_is_not_kept() {
        struct Cut(std::io::Cursor<Vec<u8>>);
        impl Read for Cut {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                match self.0.read(buffer)? {
                    0 => Err(std::io::ErrorKind::ConnectionReset.into()),
                    read => Ok(read),
                }
            }
        }
        let failed = Arc::new(AtomicBool::new(false));
        let mut photo = jpeg_with_exif(640, 480, &camera_exif());
        photo.truncate(photo.len() - 200);
        let source = Watched {
            inner: Cut(std::io::Cursor::new(photo)),
            failed: Arc::clone(&failed),
        };
        let cancel = gio::Cancellable::new();
        let read = decoded(source, (32, 32), &cancel, &failed, || Some(version(1)));
        assert!(failed.load(Ordering::Acquire));
        assert!(read.is_err() || read.is_ok_and(|picture| picture.version.is_none()));
    }
}
