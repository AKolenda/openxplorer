// SPDX-License-Identifier: AGPL-3.0-only
//! The content preview of the details pane (PROP-011), as Dolphin's
//! Information panel and Explorer's Preview pane show it: a scaled picture
//! of an image, the first page of a PDF or office document, the cached
//! thumbnail of another document, and an inline
//! player for audio and video, which never starts on its own. An image's
//! dimensions and a recording's length join the Properties rows
//! (PROP-013).
//!
//! Everything is read off the main thread: a photo chosen after a pause at
//! once, anything else once the selection has rested for [`MEDIA_SETTLE`],
//! so arrowing through a folder of photos decodes only the one it stops on; a new selection stops the wait and cancels
//! the decoding for the one before, and a preview that still arrives
//! after the selection changed is dropped. The last photos shown are kept
//! ([`super::kept_pictures`]). Pictures are decoded through
//! [`picture_guard`]: one over its pixel limit, damaged, slow or
//! animated keeps the type icon (an animation shows its first frame), as
//! Explorer's Preview pane does, and a picture too large to preview
//! still lists its dimensions, read from its header.

use std::path::PathBuf;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::entry::{thumbnail_path, THUMBNAIL_ATTRIBUTES};

use super::content::MediaPreview;
use super::kept_pictures::{self, DetailsStart, Kept};
use super::{DetailsPane, PaneMode};
use crate::folder_view::cells::CUSTOM_ICON;
use crate::icons::Art;
use crate::picture_guard::{self, Limits, Refusal};
use crate::thumbnails::documents::Format;
use crate::window::selection_rest::Pace;

/// How long the selection rests before its content preview is read: as
/// long as the Preview pane's pages wait, short enough not to be seen. A
/// photo read at once keeps the item's icon away for as long instead.
const MEDIA_SETTLE: std::time::Duration = std::time::Duration::from_millis(90);

/// A selected picture, a folder picture, or a document preview.
enum PictureRequest {
    Image(super::preview_page::PreviewFile),
    Folder(PathBuf),
    FirstPage {
        file: super::preview_page::PreviewFile,
        format: Format,
        fallback: Option<PathBuf>,
    },
    Thumbnail {
        uri: String,
        fallback: Option<PathBuf>,
    },
}

impl PictureRequest {
    /// Reads the picture, an image's from `kept` while it is unchanged,
    /// telling the reader of its details through `start`.
    fn read(
        &self,
        (width, height): (i32, i32),
        kept: &Kept,
        start: Option<DetailsStart>,
        cancel: &gio::Cancellable,
    ) -> Result<kept_pictures::ReadPicture, Refusal> {
        let (path, limits) = match self {
            Self::Image(file) => return kept_pictures::read(file, (width, height), kept, start, cancel),
            Self::Folder(path) => (path.clone(), Limits::DISPLAY),
            Self::FirstPage {
                file,
                format,
                fallback,
            } => {
                let (path, _download) =
                    super::contents::preview_path(&file.uri, file.local_only, Some(*format), cancel)
                        .ok_or(Refusal::Unreadable)?;
                if !super::contents::allowed(&path, file.local_only) {
                    return Err(Refusal::Unreadable);
                }
                if let Some(page) = format.cover(&path, width.max(height), cancel) {
                    return Ok(kept_pictures::ReadPicture {
                        texture: gdk::Texture::for_pixbuf(&page),
                        size: (page.width(), page.height()),
                        version: None,
                        details: None,
                    });
                }
                if !file.uri.starts_with("file:") || cancel.is_cancelled() {
                    return Err(Refusal::Unreadable);
                }
                thumbnail_or_icon(&file.uri, fallback.as_ref(), cancel)?
            }
            Self::Thumbnail { uri, fallback } => thumbnail_or_icon(uri, fallback.as_ref(), cancel)?,
        };
        let file = gio::File::for_path(path);
        let decoded = picture_guard::decode_to_fit(&file, width, height, limits, Some(cancel))?;
        Ok(kept_pictures::ReadPicture {
            texture: gdk::Texture::for_pixbuf(&decoded.pixbuf),
            size: (decoded.width, decoded.height),
            version: None,
            details: None,
        })
    }
}

/// A document without a renderer keeps its cached thumbnail or custom icon.
fn thumbnail_or_icon(
    uri: &str,
    fallback: Option<&PathBuf>,
    cancel: &gio::Cancellable,
) -> Result<(PathBuf, Limits), Refusal> {
    match cached_thumbnail(uri, cancel) {
        Some(path) => Ok((path, Limits::THUMBNAIL_FILE)),
        None => Ok((fallback.cloned().ok_or(Refusal::Unreadable)?, Limits::DISPLAY)),
    }
}

/// Images larger than this are not decoded for the pane.
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// The art above the controls of an audio file.
pub(super) const AUDIO_ART_SIZE: i32 = 64;
/// The largest picture or player the preview area holds: the width of
/// the widest pane inside its padding, and a height that leaves room for
/// the Details rows, as Windows' pane does, until the user moves the
/// divider under the preview ([`super::preview_divider`]).
pub(super) const PREVIEW_WIDTH: i32 = super::PANE_WIDTH - 1;
pub(super) const PREVIEW_HEIGHT: i32 = 180;

impl DetailsPane {
    /// Shows `media` in the preview area, or the item's art without one.
    /// The same media as before stays as it is, so a player keeps playing
    /// and a picture is not decoded again when the pane is redrawn for
    /// another reason; nothing is read while the pane is hidden.
    pub(super) fn show_media(&self, media: Option<&MediaPreview>) {
        let imp = self.imp();
        let media = media.filter(|_| self.is_visible());
        if imp.shown_media.borrow().as_ref() == media {
            // The rows it found stay with the Details rows.
            return;
        }
        imp.shown_media.replace(media.cloned());
        let pace = imp.media_rest.next();
        if !imp.media_rows.borrow().is_empty() {
            imp.media_rows.borrow_mut().clear();
            self.redraw_properties();
        }
        let generation = imp.media_generation.get().wrapping_add(1);
        imp.media_generation.set(generation);
        // The selection changed: the player of the last recording is
        // stopped and dropped before anything else is shown, and what was
        // being read for it stops.
        self.stop_media_reading();
        self.stop_player();
        self.set_preview_widget(None);
        imp.details_wait.replace(None);
        let Some(media) = media.cloned() else {
            return;
        };
        // The reader of a photo's details, which starts later, waits for
        // what this read finds.
        let start = match &media {
            MediaPreview::Image { file, .. } => {
                let (start, wait) = DetailsStart::new();
                imp.details_wait.replace(Some((file.uri.clone(), wait)));
                Some(start)
            }
            _ => None,
        };
        // Read only once the selection rests, as the Preview pane's pages
        // are: arrowing through a folder of large photos decodes only the
        // one it stops on, not each one passed on the way. Recordings
        // always wait, as the double-click that opens one in its own program
        // must not start a player here first.
        let at_once = pace == Pace::Chosen && matches!(media, MediaPreview::Image { .. });
        if at_once {
            imp.preview.set_opacity(0.0);
        }
        let wait = if at_once {
            std::time::Duration::ZERO
        } else {
            MEDIA_SETTLE
        };
        let cancellation = gio::Cancellable::new();
        imp.media_cancellation.replace(Some(cancellation.clone()));
        let pane = self.downgrade();
        let timer = glib::timeout_add_local_once(wait, move || {
            let Some(pane) = pane.upgrade() else {
                return;
            };
            pane.imp().media_timer.replace(None);
            if pane.imp().media_generation.get() == generation {
                if at_once {
                    pane.show_art_later();
                }
                pane.read_media(generation, &media, start, &cancellation);
            }
        });
        imp.media_timer.replace(Some(timer));
    }

    /// Reads `media`, the content preview of `generation`'s selection, and
    /// tells the reader of an image's details through `start`.
    fn read_media(
        &self,
        generation: u64,
        media: &MediaPreview,
        start: Option<DetailsStart>,
        cancellation: &gio::Cancellable,
    ) {
        #[cfg(test)]
        self.imp().media_reads.set(self.imp().media_reads.get() + 1);
        match media {
            MediaPreview::Image { file, size } => {
                let request = if *size <= MAX_IMAGE_BYTES {
                    PictureRequest::Image(file.clone())
                } else {
                    PictureRequest::Thumbnail {
                        uri: file.uri.clone(),
                        fallback: None,
                    }
                };
                self.load_picture(generation, request, start, cancellation.clone());
            }
            MediaPreview::FirstPage { file, format, chosen } => {
                let request = PictureRequest::FirstPage {
                    file: file.clone(),
                    format: *format,
                    fallback: chosen.as_deref().and_then(local_picture_path),
                };
                self.load_picture(generation, request, None, cancellation.clone());
            }
            MediaPreview::Document { uri, chosen } => {
                let request = PictureRequest::Thumbnail {
                    uri: uri.clone(),
                    fallback: chosen.as_deref().and_then(local_picture_path),
                };
                self.load_picture(generation, request, None, cancellation.clone());
            }
            MediaPreview::Folder { uri, chosen } => {
                self.load_folder_picture(generation, uri.clone(), chosen.clone(), cancellation.clone());
            }
            MediaPreview::Recording {
                uri,
                local_only,
                is_video,
                art,
            } => self.load_player(generation, uri.clone(), *local_only, *is_video, *art),
        }
    }

    /// Shows the item's icon, kept away so far, if its picture takes longer
    /// than [`MEDIA_SETTLE`]: for a picture that is there sooner, it would
    /// only flash up.
    fn show_art_later(&self) {
        let pane = self.downgrade();
        let timer = glib::timeout_add_local_once(MEDIA_SETTLE, move || {
            if let Some(pane) = pane.upgrade() {
                pane.imp().media_timer.replace(None);
                pane.imp().preview.set_opacity(1.0);
            }
        });
        self.imp().media_timer.replace(Some(timer));
    }

    /// Stops the wait before a read, or before the item's icon shows, and
    /// shows the icon where nothing else is shown.
    fn stop_media_timer(&self) {
        if let Some(timer) = self.imp().media_timer.take() {
            timer.remove();
        }
        self.imp().preview.set_opacity(1.0);
    }

    /// Stops the wait for the selection to rest and the read of the
    /// content preview shown.
    pub(super) fn stop_media_reading(&self) {
        let imp = self.imp();
        self.stop_media_timer();
        if let Some(cancellation) = imp.media_cancellation.take() {
            cancellation.cancel();
        }
    }

    /// Whether the pane shows the content preview of the item at `uri`,
    /// for tests.
    #[cfg(test)]
    pub(in crate::window) fn shows_media_of(&self, uri: &str) -> bool {
        self.imp()
            .shown_media
            .borrow()
            .as_ref()
            .is_some_and(|media| media.is_of(uri))
    }

    /// The size of the picture of the content shown under the preview,
    /// as decoded, for tests.
    #[cfg(test)]
    pub(in crate::window) fn shown_picture_size(&self) -> Option<(i32, i32)> {
        let shown = self.imp().preview_area.center_widget()?;
        let paintable = shown.downcast::<gtk::Picture>().ok()?.paintable()?;
        Some((paintable.intrinsic_width(), paintable.intrinsic_height()))
    }

    /// How wide the picture of the content under the preview is drawn,
    /// for tests.
    #[cfg(test)]
    pub(in crate::window) fn shown_picture_width(&self) -> Option<i32> {
        let shown = self.imp().preview_area.center_widget()?;
        Some(shown.downcast::<gtk::Picture>().ok()?.width())
    }

    /// How many photos the pane keeps, for tests.
    #[cfg(test)]
    pub(in crate::window) fn kept_pictures(&self) -> usize {
        self.imp().kept_pictures.borrow().count()
    }

    /// Whether the item's icon is kept away for now, for tests.
    #[cfg(test)]
    pub(in crate::window) fn keeps_icon_away(&self) -> bool {
        self.imp().preview.opacity() < 1.0
    }

    /// How many content previews the pane has read, for tests.
    #[cfg(test)]
    pub(in crate::window) fn media_reads(&self) -> u32 {
        self.imp().media_reads.get()
    }

    /// Puts `widget` in the preview area in place of the art, or the art
    /// back for `None`.
    pub(super) fn set_preview_widget(&self, widget: Option<&gtk::Widget>) {
        let imp = self.imp();
        let art = imp.preview.upcast_ref::<gtk::Widget>();
        let widget = widget.unwrap_or(art);
        if imp.preview_area.center_widget().as_ref() != Some(widget) {
            imp.preview_area.set_center_widget(Some(widget));
        }
        // In the middle of the preview's box, as Windows 11 centers it.
        widget.set_valign(gtk::Align::Center);
        // A picture of the content takes the height its shape needs; the
        // art keeps the area's own height.
        let is_picture = widget.is::<gtk::Picture>();
        crate::window::widget_tree::toggle_class(&*imp.preview_area, "has-picture", is_picture);
    }

    /// Reads the picture of the folder at `uri` ([`folder_picture`]) and
    /// shows it, or else the picture `chosen` for folders in File icons
    /// (LOOK-029), if the selection is still `generation`'s; the folder
    /// keeps its art without either.
    fn load_folder_picture(
        &self,
        generation: u64,
        uri: String,
        chosen: Option<String>,
        cancellation: gio::Cancellable,
    ) {
        let pane = self.downgrade();
        glib::spawn_future_local(async move {
            let picture = folder_picture(&uri).await;
            let Some(pane) = pane.upgrade() else {
                return;
            };
            let path = picture
                .and_then(|picture| local_picture_path(&picture))
                .or_else(|| chosen.as_deref().and_then(local_picture_path));
            if let Some(path) = path.filter(|_| pane.imp().media_generation.get() == generation) {
                pane.load_picture(generation, PictureRequest::Folder(path), None, cancellation);
            }
        });
    }

    /// Reads again the picture of the item at `uri`, if the pane shows
    /// it: its custom icon or folder picture changed. True when it did.
    /// Reads the picture of the folder the pane shows again, as after
    /// "Keep custom folder icons in the folder" changed what it is.
    pub(in crate::window) fn reread_shown_folder(&self) {
        let imp = self.imp();
        let is_folder = matches!(*imp.shown_media.borrow(), Some(MediaPreview::Folder { .. }));
        if is_folder {
            let shown = imp.shown_media.take();
            self.show_media(shown.as_ref());
        }
    }

    pub(in crate::window) fn reread_picture_of(&self, uri: &str) -> bool {
        let imp = self.imp();
        let shown = imp.shown_media.borrow().clone();
        let Some(media) = shown.filter(|media| media.is_of(uri)) else {
            return false;
        };
        imp.shown_media.replace(None);
        self.show_media(Some(&media));
        true
    }

    /// Decodes `request`'s picture scaled to the preview area, and shows
    /// it if the selection is still `generation`'s; an image's own size,
    /// from its header, joins the rows when the request names it.
    fn load_picture(
        &self,
        generation: u64,
        request: PictureRequest,
        start: Option<DetailsStart>,
        cancellation: gio::Cancellable,
    ) {
        let pane = self.downgrade();
        let image = match &request {
            PictureRequest::Image(file) => Some(file.uri.clone()),
            _ => None,
        };
        let scale = self.scale_factor().max(1);
        // As tall as the preview's room now, so a picture is never drawn
        // larger than it was decoded.
        let room = self.picture_room();
        // And as wide as the pane now, so a wider pane is not drawn from
        // a smaller picture.
        let shown_width = self.picture_width();
        let preview = (shown_width * scale, room * scale);
        let kept = image.as_deref().map_or_else(Kept::default, |uri| {
            self.imp().kept_pictures.borrow_mut().of(uri, preview)
        });
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || {
                match request.read(preview, &kept, start, &cancellation) {
                    Ok(picture) => Some(Ok(picture)),
                    // Too large to decode: the thumbnail a desktop
                    // thumbnailer made of it for the views, when there is
                    // one, else the type icon; the header's size is still
                    // listed.
                    Err(Refusal::TooLarge { width, height }) if width > 0 && height > 0 => {
                        let PictureRequest::Image(file) = &request else {
                            return None;
                        };
                        let thumbnail = cached_thumbnail(&file.uri, &cancellation).and_then(|thumbnail| {
                            let file = gio::File::for_path(thumbnail);
                            picture_guard::decode_to_fit(
                                &file,
                                preview.0,
                                preview.1,
                                Limits::THUMBNAIL_FILE,
                                Some(&cancellation),
                            )
                            .ok()
                        });
                        let texture = thumbnail.map(|thumbnail| gdk::Texture::for_pixbuf(&thumbnail.pixbuf));
                        Some(Err((texture, (width, height))))
                    }
                    Err(_) => None,
                }
            })
            .await;
            let current = pane.upgrade();
            let Some(pane) = current.filter(|pane| pane.imp().media_generation.get() == generation) else {
                return;
            };
            // Read, or not to be read: nothing is waited for any more.
            pane.stop_media_timer();
            let Ok(Some(read)) = read else {
                return;
            };
            if let (Some(uri), Ok(picture), true) = (&image, &read, pane.keeps_pictures()) {
                pane.imp().kept_pictures.borrow_mut().keep(uri, preview, picture);
            }
            let (texture, size) = match read {
                Ok(picture) => {
                    if let (Some(uri), Some(details)) = (&image, &picture.details) {
                        pane.show_kept_details(uri, details);
                    }
                    (Some(picture.texture), picture.size)
                }
                Err(too_large) => too_large,
            };
            if image.is_some() {
                pane.add_media_property(
                    "Dimensions",
                    ox_core::i18n::format_message(
                        "{width} × {height} pixels",
                        &[("width", &size.0.to_string()), ("height", &size.1.to_string())],
                    ),
                );
            }
            let Some(texture) = texture else {
                return;
            };
            pane.imp().decoded_room.set(room);
            pane.imp().decoded_width.set(shown_width);
            let picture = gtk::Picture::for_paintable(&texture);
            picture.set_can_shrink(true);
            picture.set_hexpand(true);
            pane.fit_picture(&picture);
            picture.add_css_class("detail-picture");
            picture.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
                "Preview",
            ))]);
            pane.set_preview_widget(Some(picture.upcast_ref()));
            // The divider or the pane's edge moved while it was decoded:
            // read it again for the room it has now.
            pane.read_picture_again();
        });
    }

    /// Sizes `picture`, a picture of the content, for the preview: edge to
    /// edge across the pane, as Windows 11 draws an image's preview, as
    /// tall as the pane's width (inside its border) needs for the
    /// picture's shape, so filling it crops nothing but a rounding pixel;
    /// at most [`Self::picture_room`] tall, inside Windows' bands.
    pub(super) fn fit_picture(&self, picture: &gtk::Picture) {
        let Some(paintable) = picture.paintable() else {
            return;
        };
        let width = self.picture_width();
        let room = self.picture_room();
        let height = preview_height_at(
            width,
            paintable.intrinsic_width(),
            paintable.intrinsic_height(),
            room,
        );
        // A picture taller than the preview's room is shown whole,
        // narrower, rather than cropped.
        let fits = height < room;
        picture.set_content_fit(if fits {
            gtk::ContentFit::Cover
        } else {
            gtk::ContentFit::Contain
        });
        // The pane's whole width, not the decoded picture's; in a pane the
        // user widened, by expanding across it, as a request would keep the
        // window from narrowing.
        let across = fits && self.chosen_width().is_none();
        picture.set_size_request(if across { width } else { -1 }, height);
        // With a height the user chose, the bands are the picture's own,
        // inside that height, rather than the preview's padding.
        let chosen = self.preview_height().is_some();
        picture.set_margin_top(if chosen {
            super::preview_divider::PICTURE_BAND_ABOVE
        } else {
            0
        });
        picture.set_margin_bottom(if chosen {
            super::preview_divider::PICTURE_BAND_BELOW
        } else {
            0
        });
    }

    /// How wide a picture of the content is drawn: across the pane inside
    /// its border, less the rounding pixel it always kept, at the width the
    /// window gives the pane or is about to, so a picture never holds the
    /// pane at its old width.
    pub(super) fn picture_width(&self) -> i32 {
        let inside = match self.target_width() {
            asked if asked > 0 => asked - super::PANE_BORDER,
            _ => self.width(),
        };
        match inside - 1 {
            shown if shown > 1 => shown,
            _ => PREVIEW_WIDTH,
        }
    }

    /// Decodes the picture shown again when the preview's room changed
    /// since it was decoded, or the pane grew wider than it was decoded
    /// for, so a larger preview is not drawn from a smaller picture, and
    /// the preview as tall as its content needs looks as it did. Not while
    /// the pane's edge is dragged: it is read once the edge is let go. The
    /// picture shown stays until the new one is read.
    pub(super) fn read_picture_again(&self) {
        let imp = self.imp();
        let shows_picture = imp
            .preview_area
            .center_widget()
            .is_some_and(|shown| shown.has_css_class("detail-picture"));
        let same_room =
            imp.decoded_room.get() == self.picture_room() && imp.decoded_width.get() >= self.picture_width();
        if !shows_picture || same_room || imp.width_drag.get().is_some() {
            return;
        }
        let media = imp.shown_media.borrow().clone();
        let Some(media) = media.filter(|media| !matches!(media, MediaPreview::Recording { .. })) else {
            return;
        };
        self.stop_media_reading();
        let cancellation = gio::Cancellable::new();
        imp.media_cancellation.replace(Some(cancellation.clone()));
        self.read_media(imp.media_generation.get(), &media, None, &cancellation);
    }

    /// Whether what is read now is kept: while the Details pane is open.
    pub(super) fn keeps_pictures(&self) -> bool {
        self.is_visible() && self.mode() == PaneMode::Details
    }

    /// Finds the path of the recording at `uri` off the main thread, as
    /// the Preview pane's pages find theirs (a share's through its mount,
    /// and with `local_only` none on a network file system), and shows its
    /// player if the selection is still `generation`'s; the item keeps its
    /// art without one.
    fn load_player(&self, generation: u64, uri: String, local_only: bool, is_video: bool, art: Art) {
        let pane = self.downgrade();
        glib::spawn_future_local(async move {
            let source = uri.clone();
            let path = gio::spawn_blocking(move || {
                ox_core::network::local_path(&uri).filter(|path| super::contents::allowed(path, local_only))
            })
            .await
            .ok()
            .flatten();
            let Some(pane) = pane.upgrade() else {
                return;
            };
            if let Some(path) = path.filter(|_| pane.imp().media_generation.get() == generation) {
                pane.show_player(&path, source, is_video, art);
            }
        });
    }
}

impl DetailsPane {
    /// Adds the row `name` that the media shown says, unless the reader
    /// gave it already, and keeps it for when the rows are drawn again.
    pub(super) fn add_media_property(&self, name: &'static str, value: String) {
        {
            let mut rows = self.imp().media_rows.borrow_mut();
            // A picture read again at another size names its size again.
            if rows.iter().any(|(shown, said)| *shown == name && *said == value) {
                return;
            }
            rows.retain(|(shown, _)| *shown != name);
            rows.push((name, value));
        }
        self.redraw_properties();
    }
}

/// The picture the pane shows for the local folder at `uri` in place of
/// its art, as Windows' Details pane shows a customized folder: its
/// custom icon (PROP-016, `metadata::custom-icon`, which the file list
/// draws too), read at low priority.
///
/// Shared hook (PROP-037): the Customize tab's folder picture, read by
/// `folder_view::cells::folder_picture_of` on the customize-tab branch,
/// comes first once both branches are merged:
/// `if let Some(picture) = folder_picture_of(uri).await { return Some(picture); }`.
/// Both are announced the same way: OK or Apply on the Customize tab
/// calls `BrowserWindow::refresh_item_icon` in every window, which has
/// the pane read its picture again ([`DetailsPane::reread_picture_of`]).
///
/// After it, with "Keep custom folder icons in the folder" on, the icon
/// the folder's `.directory` names, as the file list draws it.
async fn folder_picture(uri: &str) -> Option<String> {
    if ox_core::entry::is_silent(uri) {
        return None;
    }
    let own = gio::File::for_uri(uri)
        .query_info_future(CUSTOM_ICON, gio::FileQueryInfoFlags::NONE, glib::Priority::LOW)
        .await
        .ok()
        .and_then(|info| info.attribute_string(CUSTOM_ICON))
        .filter(|picture| !picture.is_empty())
        .map(|picture| picture.to_string());
    match own {
        Some(picture) => Some(picture),
        None => crate::folder_view::directory_icon::icon_uri(uri).await,
    }
}

/// The local file a picture's location names: a `file:` URI or a path.
fn local_picture_path(picture: &str) -> Option<PathBuf> {
    if picture.starts_with('/') {
        return Some(PathBuf::from(picture));
    }
    gio::File::for_uri(picture)
        .path()
        .filter(|_| picture.starts_with("file:"))
}

/// The valid cached thumbnail of the item at `uri`.
fn cached_thumbnail(uri: &str, cancel: &gio::Cancellable) -> Option<PathBuf> {
    let info = gio::File::for_uri(uri)
        .query_info(THUMBNAIL_ATTRIBUTES, gio::FileQueryInfoFlags::NONE, Some(cancel))
        .ok()?;
    thumbnail_path(&info)
}

/// The height of a picture `width` by `height` pixels shown as wide as
/// the preview allows, at most [`PREVIEW_HEIGHT`]: a wide photo takes no
/// more room than it needs, as in Windows' pane.
#[cfg(test)]
fn preview_height(width: i32, height: i32) -> i32 {
    preview_height_at(PREVIEW_WIDTH, width, height, PREVIEW_HEIGHT)
}

/// The height of a picture `width` by `height` pixels shown `shown`
/// pixels wide, at most `room`.
fn preview_height_at(shown: i32, width: i32, height: i32, room: i32) -> i32 {
    if width <= 0 || height <= 0 {
        return room;
    }
    let scaled = i64::from(shown) * i64::from(height) / i64::from(width);
    i32::try_from(scaled.clamp(1, i64::from(room))).unwrap_or(room)
}

/// A length in microseconds as `1:02:03` or `2:03`.
pub(super) fn length_text(micros: i64) -> String {
    let seconds = micros / 1_000_000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_as_tall_as_its_shape_needs() {
        assert_eq!(preview_height(4000, 3000), PREVIEW_HEIGHT);
        assert_eq!(preview_height(320, 200), 163);
        assert_eq!(
            preview_height(1000, 3000),
            PREVIEW_HEIGHT,
            "a tall picture is held"
        );
        assert_eq!(preview_height(0, 0), PREVIEW_HEIGHT);
    }

    #[test]
    fn a_length_reads_as_a_clock() {
        assert_eq!(length_text(125_000_000), "2:05");
        assert_eq!(length_text(3_723_000_000), "1:02:03");
    }
}
