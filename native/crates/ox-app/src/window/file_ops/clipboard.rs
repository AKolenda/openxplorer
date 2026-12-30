// SPDX-License-Identifier: AGPL-3.0-only
//! Cut, Copy and the desktop's clipboard (CLIP-001 to CLIP-011, CLIP-015,
//! CLIP-016).
//!
//! Ports `copySelection`, `refreshClipboard` and `clipboardConsume` of
//! `v2.0.0:desktop/ui/app.js` with the GTK half of `v2.0.0:desktop/file_clipboard.py`.
//! ox-core encodes and decodes the formats ([`ox_core::clipboard`]); this
//! module claims and reads the display's clipboard:
//!
//! - Copy and Cut publish the file formats at once as one clipboard owner,
//!   so Nautilus, Dolphin and other windows of this app can paste them.
//!   The items' paths as plain text, which terminals and editors paste, are
//!   published beside them while Settings' "Also copy paths as text" is
//!   on, as by default (CLIP-004); off, only the files are copied, as
//!   Windows 11 File Explorer copies them, leaving paths to Copy as path.
//! - Reading tries the app's own format, then GNOME's, then the URI
//!   list with the KDE cut marker, each asynchronously, so a slow owner
//!   never freezes the window. When none of them holds a file list and
//!   Settings' "Paste pictures as new files" is on, a paste reads the
//!   clipboard's picture and writes it as one new file (CLIP-015); it is
//!   on by default. With it off, a picture leaves Paste disabled, as in
//!   Windows 11 File Explorer. Plain text is neither a file list nor a
//!   file: as in Windows Explorer, it leaves Paste disabled.
//! - Only a paste fetches a picture ([`PictureUse::Read`]). For the state of
//!   Paste the formats the owner offers are enough: many applications encode
//!   the picture anew for every reader, so fetching it in each window at
//!   each change and focus kept them busy for a paste that may never come.
//! - An empty or failed conversion, an oversized payload or an owner
//!   change during the read all mean "no data" (fail closed, CLIP-005,
//!   CLIP-016).
//! - The window reads the clipboard again whenever it changes and when the
//!   window becomes active (CLIP-009), which enables Paste and dims the
//!   items a cut put on the clipboard (CLIP-002).
//! - Each read is a transfer the compositor writes into this process, and
//!   GNOME Shell writes it on its main thread, waiting for this process to
//!   take the bytes: while a transfer is open and nothing reads it, the
//!   whole desktop stops (GitHub issue #451). So the application runs one
//!   transfer at a time, a window that already waits for its turn does not
//!   queue a second read, and a read that gets nothing for
//!   [`TRANSFER_STALL`] gives up, closing its end, which ends the
//!   compositor's write.
//! - After a move-paste the moved items leave the clipboard, but only
//!   while it still holds the same cut (CLIP-008).
//! - The content is local and every format is storable, so GTK hands it
//!   to a clipboard manager when the application quits (`gtk_main_sync`
//!   stores the display's clipboard at shutdown), as
//!   `gtk_clipboard_set_can_store` did in Python (CLIP-010). Without a
//!   manager that keeps file lists, closing the last window does not end
//!   the application while it owns the clipboard: it keeps serving it, as
//!   Windows Explorer's process does, until another application copies
//!   something (`crate::app_context`'s clipboard keeper).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::clipboard::{
    decode, ClipboardFiles, ClipboardMode, FileListFormat, PastedImage, CUSTOM, IMAGE_MIME_TYPES, KDE_CUT,
    MAX_BYTES, TEXT, TEXTURE_EXTENSION,
};
use ox_core::location::{is_device_location, LocationContext};
use ox_core::ops::PreparedCopy;

use crate::window::folder_pane::FolderPane;
use crate::window::BrowserWindow;

/// How much of a payload one read takes.
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// How long a clipboard read waits for the owner's next answer before it
/// gives up, as no data. A transfer left open longer would keep GNOME
/// Shell waiting on it, with the whole desktop stopped (GitHub issue #451).
const TRANSFER_STALL: Duration = Duration::from_secs(5);

/// How long a stalled read waits after cancelling its transfer, so GIO
/// finishes the cancelled operation and closes this end before the read
/// gives its turn to the next one.
const STALL_CLOSE_GRACE: Duration = Duration::from_millis(100);

/// A weak reference never keeps a former clipboard owner alive.
struct LocalCopy {
    owner: glib::WeakRef<gdk::ContentProvider>,
    prepared: Arc<PreparedCopy>,
}

thread_local! {
    /// One selection shared by all windows on the GTK thread.
    static LOCAL_COPY: RefCell<Option<LocalCopy>> = const { RefCell::new(None) };

    /// The one turn to transfer from the clipboard, which the
    /// application's reads take one after the other: GNOME Shell writes
    /// transfers one at a time on its main thread, so with two open at once
    /// a read can wait on one while GNOME Shell blocks writing the other.
    static TRANSFER_TURN: (async_channel::Sender<()>, async_channel::Receiver<()>) = {
        let (give, take) = async_channel::bounded(1);
        give.try_send(()).expect("the new turn is free");
        (give, take)
    };
}

/// A clipboard manager may replace even a freshly published list.
/// Only the exact, still-local provider can bypass a new transfer.
pub(super) fn prepared_copy(clipboard: &gdk::Clipboard) -> Option<Arc<PreparedCopy>> {
    let current = clipboard.content();
    LOCAL_COPY.with_borrow_mut(|slot| {
        let copy = slot.as_ref()?;
        if current.is_some() && current == copy.owner.upgrade() {
            return Some(Arc::clone(&copy.prepared));
        }
        *slot = None;
        None
    })
}

/// This thread's turn to transfer from the clipboard, given back when
/// dropped.
struct TransferTurn(async_channel::Sender<()>);

impl Drop for TransferTurn {
    fn drop(&mut self) {
        // The turn was taken from this channel, so it has room for it.
        self.0.try_send(()).ok();
    }
}

/// Waits for the turn to transfer from the clipboard.
async fn transfer_turn() -> TransferTurn {
    let (give, take) = TRANSFER_TURN.with(|(give, take)| (give.clone(), take.clone()));
    // The channel never closes: this thread keeps both of its ends.
    take.recv().await.ok();
    TransferTurn(give)
}

/// A clipboard transfer got nothing for [`TRANSFER_STALL`]: the whole read
/// gives up, as no data, rather than open another transfer that would
/// stall as long.
#[derive(Debug)]
struct Stalled;

/// What `step`, a part of a clipboard transfer, gives: `None` when it
/// fails, and [`Stalled`] when the owner answers nothing within
/// [`TRANSFER_STALL`].
async fn without_stalling<T, E>(step: impl Future<Output = Result<T, E>>) -> Result<Option<T>, Stalled> {
    if let Ok(result) = glib::future_with_timeout(TRANSFER_STALL, step).await {
        return Ok(result.ok());
    }
    glib::timeout_future(STALL_CLOSE_GRACE).await;
    Err(Stalled)
}

/// The formats a paste reads, in priority order; the URI list's KDE
/// marker is read beside it.
const FILE_LIST_FORMATS: [FileListFormat<'static>; 3] = [
    FileListFormat::Custom,
    FileListFormat::Gnome,
    FileListFormat::UriList { kde_cut_marker: None },
];

/// What the desktop's clipboard offers Paste, as the window last read it:
/// enough to enable the command without keeping the payload in memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ClipboardKind {
    /// No files and no picture: Paste has nothing to write, as Windows
    /// Explorer has nothing to paste from text (CLIP-016).
    #[default]
    Empty,
    /// A file list, from this window, another window of this app, or
    /// another file manager.
    Files,
    /// A picture copied in another application, pasted as one image file
    /// (CLIP-015).
    Image,
    /// A picture a paste found larger than [`MAX_BYTES`], which is no data
    /// (CLIP-015); Paste says so, instead of doing nothing.
    TooLarge,
}

impl ClipboardKind {
    /// Whether Paste has something to write.
    pub(crate) fn is_pasteable(self) -> bool {
        matches!(self, Self::Files | Self::Image)
    }
}

/// What the desktop's clipboard holds for a paste (CLIP-005, CLIP-015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipboardContent {
    /// Nothing a paste could write: no files and no picture.
    Nothing,
    /// A picture over [`MAX_BYTES`], refused as no data.
    TooLarge,
    /// A file list, which paste copies or moves item by item.
    Files(ClipboardFiles),
    /// A picture, which paste writes as one new file (CLIP-015).
    Image(PastedImage),
    /// A picture the owner offers, which nobody has fetched
    /// ([`PictureUse::Offer`]): never what a paste is given.
    OfferedImage,
    /// A picture the owner offered but did not deliver when a paste asked
    /// for it: the conversion failed, was empty or never came.
    UnreadableImage,
}

/// What a read of the clipboard does with a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PictureUse {
    /// Says whether a paste could write one, from the formats alone.
    Offer,
    /// Fetches it, for a paste to write.
    Read,
}

impl ClipboardContent {
    /// What Paste makes of it.
    pub(crate) fn kind(&self) -> ClipboardKind {
        match self {
            Self::Nothing | Self::UnreadableImage => ClipboardKind::Empty,
            Self::TooLarge => ClipboardKind::TooLarge,
            Self::Files(_) => ClipboardKind::Files,
            Self::Image(_) | Self::OfferedImage => ClipboardKind::Image,
        }
    }

    /// The file list, when the clipboard holds one.
    fn files(&self) -> Option<&ClipboardFiles> {
        match self {
            Self::Files(files) => Some(files),
            _ => None,
        }
    }
}

/// What one read of a clipboard format gave.
#[derive(Debug)]
enum Payload {
    /// The owner's bytes, within [`MAX_BYTES`].
    Bytes(Vec<u8>),
    /// The owner offers the format, but its payload is over [`MAX_BYTES`].
    TooLarge,
    /// The owner does not offer it or the conversion failed: no data, and
    /// never a crash (CLIP-016).
    Unavailable,
    /// The transfer stalled, which ends the whole read.
    Stalled,
}

impl Payload {
    /// The bytes, when the read gave any within the limit.
    fn bytes(self) -> Result<Option<Vec<u8>>, Stalled> {
        match self {
            Self::Bytes(bytes) => Ok(Some(bytes)),
            Self::TooLarge | Self::Unavailable => Ok(None),
            Self::Stalled => Err(Stalled),
        }
    }
}

/// Reads the whole payload of `mime_type` from `clipboard`; `Unavailable`
/// when the owner does not offer it or the conversion fails, `Stalled` when
/// the owner stalls, and `TooLarge` when the payload is larger than
/// [`MAX_BYTES`]. Either way the transfer is closed on return.
async fn read_payload(clipboard: &gdk::Clipboard, mime_type: &str) -> Payload {
    if !clipboard.formats().contain_mime_type(mime_type) {
        return Payload::Unavailable;
    }
    let stream = match without_stalling(clipboard.read_future(&[mime_type], glib::Priority::DEFAULT)).await {
        Ok(Some((stream, _))) => stream,
        Ok(None) => return Payload::Unavailable,
        Err(Stalled) => return Payload::Stalled,
    };
    let mut payload = Vec::new();
    loop {
        let chunk =
            match without_stalling(stream.read_bytes_future(READ_CHUNK_BYTES, glib::Priority::DEFAULT)).await
            {
                Ok(Some(chunk)) => chunk,
                Ok(None) => return Payload::Unavailable,
                Err(Stalled) => return Payload::Stalled,
            };
        if chunk.is_empty() {
            return Payload::Bytes(payload);
        }
        payload.extend_from_slice(&chunk);
        if payload.len() > MAX_BYTES {
            return Payload::TooLarge;
        }
    }
}

/// Reads `format` from `clipboard` and decodes it; a URI list is read
/// with its KDE cut marker. A payload over the limit is no file list.
async fn read_file_list(
    clipboard: &gdk::Clipboard,
    format: FileListFormat<'static>,
) -> Result<Option<ClipboardFiles>, Stalled> {
    let Some(payload) = read_payload(clipboard, format.mime_type()).await.bytes()? else {
        return Ok(None);
    };
    let marker = if matches!(format, FileListFormat::UriList { .. }) {
        read_payload(clipboard, KDE_CUT).await.bytes()?
    } else {
        None
    };
    Ok(decode_in_background(format, payload, marker).await)
}

/// Decodes `payload`, read as `format` (a URI list with its KDE cut
/// `marker`), on a worker thread: a list of up to [`MAX_BYTES`] takes long
/// enough to parse that the window would freeze while it ran on the main
/// thread.
async fn decode_in_background(
    format: FileListFormat<'static>,
    payload: Vec<u8>,
    marker: Option<Vec<u8>>,
) -> Option<ClipboardFiles> {
    gio::spawn_blocking(move || {
        #[cfg(test)]
        tests::note_decoding_thread();
        let format = match format {
            FileListFormat::UriList { .. } => FileListFormat::UriList {
                kde_cut_marker: marker.as_deref(),
            },
            other => other,
        };
        decode(format, &payload)
    })
    .await
    .ok()
    .flatten()
}

/// The file list on `clipboard`, in the first format that holds one, and
/// whether that format is another application's: not this app's own
/// ([`CUSTOM`]), which only its windows publish.
async fn read_files(clipboard: &gdk::Clipboard) -> Result<Option<(ClipboardFiles, bool)>, Stalled> {
    for format in FILE_LIST_FORMATS {
        if let Some(files) = read_file_list(clipboard, format).await? {
            return Ok(Some((files, format != FileListFormat::Custom)));
        }
    }
    Ok(None)
}

/// The picture on `clipboard`, as the file a paste writes (CLIP-015).
///
/// The owner's own encoding is written as it is (PNG, JPEG, WebP, GIF or
/// BMP), under the extension of that format, so a pasted screenshot is the
/// screenshot and nothing re-encodes it. An owner that offers another
/// `image/*` format is asked for a texture instead, which GTK encodes as
/// PNG. An owner that offers a picture and delivers none, or stalls, gives
/// [`ClipboardContent::UnreadableImage`].
async fn read_image(clipboard: &gdk::Clipboard) -> ClipboardContent {
    if !offers_a_picture(&clipboard.formats()) {
        return ClipboardContent::Nothing;
    }
    let mut too_large = false;
    for (mime_type, extension) in IMAGE_MIME_TYPES {
        match read_payload(clipboard, mime_type).await {
            Payload::Bytes(bytes) if bytes.is_empty() => {}
            Payload::Bytes(bytes) => return ClipboardContent::Image(PastedImage { extension, bytes }),
            Payload::TooLarge => too_large = true,
            Payload::Unavailable => {}
            Payload::Stalled => return ClipboardContent::UnreadableImage,
        }
    }
    if too_large {
        return ClipboardContent::TooLarge;
    }
    let Ok(Some(Some(texture))) = without_stalling(clipboard.read_texture_future()).await else {
        return ClipboardContent::UnreadableImage;
    };
    let bytes = texture.save_to_png_bytes().to_vec();
    if bytes.is_empty() {
        return ClipboardContent::UnreadableImage;
    }
    // GTK's decoding is not bounded by the size of what the owner holds, so
    // the limit is enforced on what the paste would write: a picture of this
    // branch is as much "too large" as one whose own bytes were over it.
    if bytes.len() > MAX_BYTES {
        return ClipboardContent::TooLarge;
    }
    ClipboardContent::Image(PastedImage {
        extension: TEXTURE_EXTENSION,
        bytes,
    })
}

/// True when `formats` offer a picture [`read_image`] can read: one of the
/// formats it keeps, or another `image/*` one GTK makes a texture of. A
/// picture in a format neither knows, such as an office program's
/// `image/x-emf` alone, is nothing to paste.
fn offers_a_picture(formats: &gdk::ContentFormats) -> bool {
    let is_kept = |(mime_type, _): &(&str, &str)| formats.contain_mime_type(mime_type);
    if IMAGE_MIME_TYPES.iter().any(is_kept) {
        return true;
    }
    let textures = gdk::ContentFormats::for_type(gdk::Texture::static_type()).union_deserialize_mime_types();
    formats
        .mime_types()
        .iter()
        .any(|mime_type| mime_type.starts_with("image/") && textures.contain_mime_type(mime_type))
}

/// What `clipboard` holds that a paste could write, in the order a paste
/// reads it: the file list first, then, when `pictures` is true, a
/// picture (CLIP-005, CLIP-015), of which `picture_use` says whether it is
/// fetched. Text is neither: as in Windows Explorer, it leaves Paste
/// disabled.
///
/// With `pictures` false (Settings' "Paste pictures as new files" off) a
/// picture is not looked at at all, so a picture-only clipboard is no data:
/// Paste stays disabled and Ctrl+V does nothing, as in Windows 11 File
/// Explorer.
///
/// The second value is true for a file list in another application's
/// format, which may be a cut a clipboard manager put back
/// ([`AppContext::is_moved_cut`](crate::app_context::AppContext::is_moved_cut)).
async fn read_clipboard_content(
    clipboard: &gdk::Clipboard,
    pictures: bool,
    picture_use: PictureUse,
) -> Result<(ClipboardContent, bool), Stalled> {
    if let Some(copy) = prepared_copy(clipboard) {
        return Ok((ClipboardContent::Files(copy.files().clone()), false));
    }
    Ok(match read_files(clipboard).await? {
        Some((files, from_another_app)) => (ClipboardContent::Files(files), from_another_app),
        None if pictures && picture_use == PictureUse::Read => (read_image(clipboard).await, false),
        None if pictures && offers_a_picture(&clipboard.formats()) => (ClipboardContent::OfferedImage, false),
        None => (ClipboardContent::Nothing, false),
    })
}

/// The URIs of the items a cut put on the clipboard, which the views dim;
/// none for a copy or a picture (`state.clipboard?.mode==='move'` in
/// `renderRows`).
fn cut_uris(files: Option<&ClipboardFiles>) -> HashSet<String> {
    match files {
        Some(files) if files.mode() == ClipboardMode::Cut => files.uris().iter().cloned().collect(),
        _ => HashSet::new(),
    }
}

/// Makes `files` the clipboard's content, in every format at once.
/// `locations` names the devices and the home folder of the paths the text
/// format shows; that format is published only when `paths_as_text` is
/// true (CLIP-004), as Windows 11 File Explorer copies only the files.
///
/// Safety rule "a drive is never copied whole" (CLIP-001): `with_drives`,
/// a list that names a drive, is published in this app's own format and
/// as text alone, never as GNOME's or the standard file list, which other
/// file managers would paste as a folder, copying everything on the drive.
/// This app pastes it as a shortcut to each drive, as Windows Explorer
/// does ([`crate::window::drive_shortcuts`]).
fn publish(
    clipboard: &gdk::Clipboard,
    files: &ClipboardFiles,
    locations: &LocationContext,
    paths_as_text: bool,
    with_drives: bool,
) -> Result<(), glib::BoolError> {
    let providers: Vec<gdk::ContentProvider> = files
        .encode_exporting(locations, share_paths())
        .into_iter()
        .filter(|payload| paths_as_text || payload.mime_type != TEXT)
        .filter(|payload| !with_drives || is_for_this_app_or_text(payload.mime_type))
        .map(|payload| {
            gdk::ContentProvider::for_bytes(payload.mime_type, &glib::Bytes::from_owned(payload.bytes))
        })
        .collect();
    let content = gdk::ContentProvider::new_union(&providers);
    clipboard.set_content(Some(&content))?;
    let local = (!with_drives && clipboard.content().as_ref() == Some(&content))
        .then(|| PreparedCopy::start(files))
        .flatten()
        .map(|prepared| LocalCopy {
            owner: content.downgrade(),
            prepared,
        });
    LOCAL_COPY.set(local);
    Ok(())
}

/// Finds the local file of a mounted share's item for the URI list other
/// applications read (CLIP-004, NET-026), as a drag does (DND-004): in a
/// kernel CIFS mount or `GVfs`'s FUSE export, never mounting anything.
///
/// The selection of one folder asks about that folder once, whatever the
/// number of items, since each answer reads the mount table and the
/// export's folder; the item's own name is then joined to it.
fn share_paths() -> impl Fn(&str) -> Option<PathBuf> {
    let folders: RefCell<HashMap<String, Option<PathBuf>>> = RefCell::default();
    move |uri| {
        let file = gio::File::for_uri(uri);
        let name = file.basename()?;
        let folder = file.parent()?.uri().to_string();
        let mut folders = folders.borrow_mut();
        let path = folders
            .entry(folder)
            .or_insert_with_key(|folder| ox_core::network::local_path(folder));
        path.as_ref().map(|path| path.join(name))
    }
}

/// Whether `mime_type` is this app's own format or text, which no file
/// manager pastes as files.
fn is_for_this_app_or_text(mime_type: &str) -> bool {
    mime_type == CUSTOM || mime_type == TEXT
}

impl BrowserWindow {
    /// Copy (Ctrl+C) or Cut (Ctrl+X): puts the selection on the desktop's
    /// clipboard (`copySelection`). The keys run this even where the
    /// commands are disabled, so a share root or a previous version says
    /// why it cannot be copied or cut.
    pub(crate) fn copy_selection(&self, mode: ClipboardMode) {
        // A drive focused in the sidebar, or the drives selected on This
        // PC, are copied as Windows Explorer copies them, for a paste to
        // make a shortcut to each; a drive is never cut.
        let drives = match self.sidebar().focused_drive() {
            Some(drive) => vec![drive],
            None => self.selected_drive_tiles(),
        };
        if !drives.is_empty() {
            // A phone's or a camera's root has no path a shortcut could
            // point to, so it is not copied, as its Copy is greyed out.
            let copied: Vec<String> = drives
                .into_iter()
                .filter(|uri| !is_device_location(uri))
                .collect();
            if mode == ClipboardMode::Copy && !copied.is_empty() {
                self.copy_items(mode, &copied);
            }
            return;
        }
        // A row selected on Home stands for its file (HOME-036).
        if let Some(uri) = self.selected_home_file() {
            // A Recent row is never cut, as in Windows 11's Home.
            if mode == ClipboardMode::Copy || !self.selected_home_file_is_recent() {
                self.copy_items(mode, &[uri]);
            }
            return;
        }
        let items = self.folder_pane().model().selected_items();
        let command_facts = self.command_facts();
        // The Recycle Bin's items can only be restored or deleted, which is
        // why its Cut and Copy commands are off.
        if items.is_empty() || command_facts.folder.is_recycle_bin {
            return;
        }
        let facts = command_facts.selection;
        // A row of Recent files is never cut, and Ctrl+X on one says
        // nothing, as its Cut is greyed out.
        if mode == ClipboardMode::Cut && facts.has_recent {
            return;
        }
        if facts.has_inoperable {
            self.show_message(ox_core::i18n::gettext_static(
                "Open the share first, then select its files or folders.",
            ));
            return;
        }
        // Copy puts the file a row of Recent files stands for on the
        // clipboard; Cut keeps the row's own address, which the clipboard
        // refuses, so it never moves a file out of its folder from Recent.
        let uris: Vec<String> = items
            .iter()
            .map(|item| match mode {
                ClipboardMode::Copy => item.entry().item_uri().to_owned(),
                ClipboardMode::Cut => item.entry().uri.clone(),
            })
            .collect();
        // Inside a ZIP opened like a folder, copies are extracted first
        // (ARC-026).
        if let Some(inside) = crate::window::zip_copies::zip_items(&uris) {
            self.copy_zip_selection(mode, inside);
            return;
        }
        if mode == ClipboardMode::Cut && facts.has_read_only {
            self.show_message(ox_core::i18n::gettext_static(
                "Previous versions are read-only. Use Restore a copy.",
            ));
            return;
        }
        self.copy_items(mode, &uris);
    }

    /// Copy or Cut of the folder tree's folder at `uri` (SIDE-028).
    pub(crate) fn copy_folder_at(&self, mode: ClipboardMode, uri: &str) {
        self.copy_items(mode, &[uri.to_owned()]);
    }

    /// Puts `uris` on the desktop's clipboard and says so.
    pub(in crate::window) fn copy_items(&self, mode: ClipboardMode, uris: &[String]) {
        let validated = ClipboardFiles::new(mode, uris, &self.imp().locations.borrow());
        let files = match validated {
            Ok(files) => files,
            Err(error) => {
                self.show_message(&error.to_string());
                return;
            }
        };
        self.put_files_on_clipboard(files);
    }

    /// Makes `files` the desktop's clipboard, without a message, as
    /// Windows Explorer.
    pub(crate) fn put_files_on_clipboard(&self, files: ClipboardFiles) {
        self.put_files_on_clipboard_noting(files, None);
    }

    /// Makes `files` the desktop's clipboard and shows `note`, such as
    /// what was left out, when there is one.
    pub(crate) fn put_files_on_clipboard_noting(&self, files: ClipboardFiles, note: Option<&str>) {
        let with_drives = !self.split_drives(files.uris()).drives.is_empty();
        let published = publish(
            &self.clipboard(),
            &files,
            &self.imp().locations.borrow(),
            self.copies_paths_as_text(),
            with_drives,
        );
        if published.is_err() {
            self.show_message(ox_core::i18n::gettext_static(
                "The desktop clipboard could not be claimed.",
            ));
            return;
        }
        self.serve_clipboard();
        self.remember_clipboard(&ClipboardContent::Files(files));
        if let Some(note) = note {
            self.show_message(note);
        }
    }

    /// Recheck ownership at paste time. Our prepared selection requires
    /// no clipboard transfer. All other reads wait for their turn.
    ///
    /// A clipboard that changes while the read waits for its turn is not
    /// the one the caller asked about, such as the one a Paste was pressed
    /// for, so the read holds no data.
    pub(crate) async fn refresh_file_clipboard(&self) -> ClipboardContent {
        self.recheck_file_clipboard(PictureUse::Read).await
    }

    /// [`Self::refresh_file_clipboard`], fetching a picture only when
    /// `picture_use` says so.
    async fn recheck_file_clipboard(&self, picture_use: PictureUse) -> ClipboardContent {
        if let Some(copy) = prepared_copy(&self.clipboard()) {
            let content = ClipboardContent::Files(copy.files().clone());
            self.remember_clipboard(&content);
            return content;
        }
        let generation = self.clipboard_generation();
        let _turn = transfer_turn().await;
        self.read_file_clipboard(generation, picture_use).await
    }

    /// Reads the desktop's clipboard and returns what it holds, in the
    /// caller's turn to transfer from it; no data when it changed since
    /// `generation`.
    async fn read_file_clipboard(&self, generation: u64, picture_use: PictureUse) -> ClipboardContent {
        let clipboard = self.clipboard();
        let pictures = self.pastes_pictures_as_files();
        self.imp().file_operations.borrow_mut().pictures_read = pictures;
        let read = read_clipboard_content(&clipboard, pictures, picture_use).await;
        // Safety rule (one owner per read, CLIP-006, CLIP-016): formats
        // read before and after an owner change could mix two clipboards,
        // such as one owner's URI list with another's cut marker, so such a
        // read holds no data. It is not remembered either: the change
        // started a read of its own, which a stale answer must not undo.
        // The same holds when "Paste pictures as new files" changed during
        // the read (CLIP-015): the owner is the same,
        // but the read looked, or did not look, for a picture under the old
        // setting, and the change started a read under the new one
        // (follow_picture_paste_preference).
        if self.clipboard_generation() != generation || self.pastes_pictures_as_files() != pictures {
            return ClipboardContent::Nothing;
        }
        // A stalled read learned nothing about the owner: Paste goes off,
        // but the items a cut moved stay known (CLIP-008).
        let Ok((content, from_another_app)) = read else {
            self.remember_clipboard(&ClipboardContent::Nothing);
            return ClipboardContent::Nothing;
        };
        let content = self.without_a_moved_cut(content, from_another_app);
        self.remember_clipboard(&content);
        content
    }

    /// `content`, unless it is a cut this application's pastes already
    /// moved in full, which a clipboard manager put back (CLIP-008).
    ///
    /// A paste that moves the last items of a cut empties the clipboard,
    /// as Windows leaves nothing to paste after a cut is pasted. KDE's
    /// Klipper, with its default "Prevent empty clipboard", answers an
    /// empty clipboard by putting its newest entry back: the cut just
    /// pasted, as a URI list with KDE's cut marker, naming items that are
    /// not there any more. Pasting it again would ask whether to replace
    /// the moved files with themselves, then find nothing to move. Such a
    /// cut is no data: Paste stays disabled and nothing is dimmed. Only
    /// another application's format can be one, and only when every item
    /// is one a paste moved; any other file list or picture is new and
    /// makes the application forget the moved items. So does anything else
    /// another application puts there, such as text it copied: the cut was
    /// replaced, and a later cut of the same paths (after Undo moved them
    /// back) is a new cut, not one put back. An empty clipboard, as the
    /// paste leaves it just before a manager puts the cut back, forgets
    /// nothing.
    fn without_a_moved_cut(&self, content: ClipboardContent, from_another_app: bool) -> ClipboardContent {
        let context = self.context();
        match &content {
            ClipboardContent::Files(files) if from_another_app && context.is_moved_cut(files) => {
                ClipboardContent::Nothing
            }
            ClipboardContent::Files(_) if from_another_app => {
                context.forget_moved_cut();
                content
            }
            ClipboardContent::Image(_)
            | ClipboardContent::OfferedImage
            | ClipboardContent::UnreadableImage => {
                context.forget_moved_cut();
                content
            }
            ClipboardContent::Nothing if self.another_app_holds_something() => {
                context.forget_moved_cut();
                content
            }
            _ => content,
        }
    }

    /// Whether another application owns the clipboard and offers anything
    /// at all on it, which this window may not paste.
    fn another_app_holds_something(&self) -> bool {
        let clipboard = self.clipboard();
        if clipboard.is_local() {
            return false;
        }
        let formats = clipboard.formats();
        !formats.mime_types().is_empty() || !formats.types().is_empty()
    }

    /// Removes the items a move-paste of `pasted` moved from the clipboard,
    /// when it still holds that cut; clears it once nothing is left
    /// (`clipboardConsume`).
    pub(crate) async fn consume_cut(&self, pasted: &ClipboardFiles, moved: &[String]) {
        let ClipboardContent::Files(mut current) = self.recheck_file_clipboard(PictureUse::Offer).await
        else {
            return;
        };
        // Safety rule (cut identity, CLIP-008): only the same cut, by its
        // token, loses items; ClipboardFiles::consume refuses any other.
        if !current.consume(pasted.token(), moved) {
            return;
        }
        // A clipboard manager may put the cut back as the URI list other
        // applications read, where a mounted share's item is its local
        // file (`exported_uri`): those addresses are the moved items too.
        let local_path = share_paths();
        let mut moved_names = moved.to_vec();
        for uri in moved {
            let exported = ox_core::clipboard::exported_uri(uri, &local_path);
            if exported != *uri {
                moved_names.push(exported);
            }
        }
        self.context().remember_moved_cut(pasted.token(), &moved_names);
        let clipboard = self.clipboard();
        if current.uris().is_empty() {
            // Clearing fails only when another owner took the clipboard
            // meanwhile, and then there is nothing of this cut to clear.
            clipboard.set_content(None::<&gdk::ContentProvider>).ok();
            self.remember_clipboard(&ClipboardContent::Nothing);
        } else if publish(
            &clipboard,
            &current,
            &self.imp().locations.borrow(),
            self.copies_paths_as_text(),
            !self.split_drives(current.uris()).drives.is_empty(),
        )
        .is_ok()
        {
            self.serve_clipboard();
            self.remember_clipboard(&ClipboardContent::Files(current));
        }
    }

    /// Keeps the application running while it owns the clipboard this
    /// window has just filled, so it outlives the last window (CLIP-010).
    pub(crate) fn serve_clipboard(&self) {
        if let Some(application) = self.application() {
            self.context().serve_clipboard(&application, &self.clipboard());
        }
    }

    /// Keeps `content` as what the clipboard holds, dims the items it cut
    /// and updates Paste.
    fn remember_clipboard(&self, content: &ClipboardContent) {
        let cut_uris = cut_uris(content.files());
        for pane in self.folder_panes() {
            pane.owners().show_cut_items(cut_uris.clone());
        }
        {
            let mut operations = self.imp().file_operations.borrow_mut();
            operations.clipboard = content.kind();
            operations.cut_uris = cut_uris;
        }
        self.update_file_commands();
    }

    /// Dims the items the clipboard holds as cut in `pane`, made after they
    /// were cut.
    pub(in crate::window) fn show_cut_items_in(&self, pane: &FolderPane) {
        let cut_uris = self.imp().file_operations.borrow().cut_uris.clone();
        pane.owners().show_cut_items(cut_uris);
    }

    /// Whether Settings' "Paste pictures as new files" is on (CLIP-015), as by
    /// default; off, Paste is unavailable for a picture, as in Windows 11 File
    /// Explorer.
    fn pastes_pictures_as_files(&self) -> bool {
        self.context().settings_data().preferences.paste_pictures_as_files
    }

    /// Whether Settings' "Also copy paths as text" is on (CLIP-004), as by
    /// default; off, only the files are copied, as Windows 11 File Explorer
    /// copies them.
    fn copies_paths_as_text(&self) -> bool {
        self.context().settings_data().preferences.copy_paths_as_text
    }

    /// Reads the clipboard again when "Paste pictures as new files" changed
    /// since the last read was scheduled, so Paste follows the setting at
    /// once.
    pub(crate) fn follow_picture_paste_preference(&self) {
        let pictures_read = self.imp().file_operations.borrow().pictures_read;
        if pictures_read != self.pastes_pictures_as_files() {
            self.schedule_clipboard_read();
        }
    }

    /// How many times the clipboard has changed while the window watched.
    pub(crate) fn clipboard_generation(&self) -> u64 {
        self.imp().file_operations.borrow().clipboard_generation
    }

    /// Reads the clipboard now, whenever it changes, and whenever the
    /// window becomes active (CLIP-009). Returns the handler on the
    /// display's clipboard, which outlives the window.
    pub(crate) fn follow_file_clipboard(&self) -> glib::SignalHandlerId {
        self.connect_is_active_notify(|window| {
            if window.is_active() {
                window.schedule_clipboard_read();
            }
        });
        self.schedule_clipboard_read();
        self.clipboard().connect_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |clipboard| {
                // Release the old list even when a read is still queued.
                let _ = prepared_copy(clipboard);
                window.imp().file_operations.borrow_mut().clipboard_generation += 1;
                window.schedule_clipboard_read();
            }
        ))
    }

    /// Reads the clipboard in the background, so opening, activating or
    /// changing a clipboard with a large file list never holds up the
    /// window. A picture is not fetched ([`PictureUse::Offer`]).
    ///
    /// The setting the read will follow is noted now, not when the read
    /// starts, so a window that applies its preferences right after
    /// queueing its first read does not queue a second one
    /// ([`Self::follow_picture_paste_preference`]).
    ///
    /// A read that still waits for its turn reads what the clipboard holds
    /// when it starts, so another one is not queued beside it: activating
    /// a window on Wayland both changes its clipboard and activates it,
    /// which would otherwise open two transfers.
    fn schedule_clipboard_read(&self) {
        let pictures = self.pastes_pictures_as_files();
        let mut operations = self.imp().file_operations.borrow_mut();
        operations.pictures_read = pictures;
        if std::mem::replace(&mut operations.clipboard_read_waiting, true) {
            return;
        }
        drop(operations);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let _turn = transfer_turn().await;
                window.imp().file_operations.borrow_mut().clipboard_read_waiting = false;
                window
                    .read_file_clipboard(window.clipboard_generation(), PictureUse::Offer)
                    .await;
            }
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread::ThreadId;

    use gtk::glib;
    use ox_core::clipboard::{ClipboardMode, FileListFormat};

    use super::decode_in_background;

    #[gtk::test]
    fn prepared_files_belong_only_to_the_exact_provider() {
        use gtk::prelude::*;
        use ox_core::clipboard::ClipboardFiles;
        use ox_core::location::LocationContext;

        let clipboard = gtk::gdk::Display::default().expect("private display").clipboard();
        let locations = LocationContext::default();
        let files = ClipboardFiles::new(
            ClipboardMode::Copy,
            &["file:///example/photo.jpg".to_owned()],
            &locations,
        )
        .expect("file");
        super::publish(&clipboard, &files, &locations, true, false).expect("publish");
        let owner = clipboard.content().expect("local provider");
        assert_eq!(
            super::prepared_copy(&clipboard).expect("prepared").files(),
            &files
        );
        clipboard.set_text("a different provider");
        assert!(super::prepared_copy(&clipboard).is_none());
        drop(owner);
    }

    /// Paste is offered for the pictures a paste reads, whatever else the
    /// owner offers beside them, and for no other clipboard.
    #[gtk::test]
    fn a_picture_is_offered_by_the_formats_a_paste_reads() {
        let offers =
            |mime_types: &[&str]| super::offers_a_picture(&gtk::gdk::ContentFormats::new(mime_types));
        for (mime_type, _) in ox_core::clipboard::IMAGE_MIME_TYPES {
            assert!(offers(&[mime_type]), "{mime_type}");
        }
        assert!(offers(&["image/tiff"]), "GTK reads it");
        assert!(offers(&["text/html", "text/plain", "image/png"]), "a browser");
        assert!(
            offers(&["image/x-emf", "image/x-wmf", "image/png"]),
            "an office program"
        );
        for nothing in [
            &["text/plain;charset=utf-8", "text/html", "UTF8_STRING"][..],
            &["image/x-emf", "image/x-wmf"],
            &["application/x-qt-image", "image/x-unknown-to-everyone"],
            &["video/mp4"],
            &[],
        ] {
            assert!(!offers(nothing), "{nothing:?}");
        }
    }

    /// The thread the last decode ran on.
    static DECODED_ON: Mutex<Option<ThreadId>> = Mutex::new(None);

    /// Notes the thread a decode runs on.
    pub(super) fn note_decoding_thread() {
        *DECODED_ON.lock().expect("the note is never poisoned") = Some(std::thread::current().id());
    }

    #[test]
    fn a_large_file_list_is_decoded_off_the_main_thread() {
        let uris: Vec<String> = (0..50_000)
            .map(|n| format!("file:///srv/example/item-{n}.txt"))
            .collect();
        let payload = format!("cut\n{}", uris.join("\n")).into_bytes();
        let context = glib::MainContext::new();
        let files = context
            .block_on(decode_in_background(FileListFormat::Gnome, payload, None))
            .expect("the list decodes");
        assert_eq!(files.mode(), ClipboardMode::Cut);
        assert_eq!(files.uris().len(), uris.len());
        let decoded_on = DECODED_ON.lock().expect("the note is never poisoned").take();
        assert_ne!(decoded_on, Some(std::thread::current().id()));
        assert!(decoded_on.is_some(), "the decode ran");
    }

    #[test]
    fn a_uri_list_keeps_its_kde_cut_marker_off_the_main_thread() {
        let context = glib::MainContext::new();
        let files = context
            .block_on(decode_in_background(
                FileListFormat::UriList { kde_cut_marker: None },
                b"file:///srv/example/a.txt\r\n".to_vec(),
                Some(b"1".to_vec()),
            ))
            .expect("the list decodes");
        assert_eq!(files.mode(), ClipboardMode::Cut);
    }
}
