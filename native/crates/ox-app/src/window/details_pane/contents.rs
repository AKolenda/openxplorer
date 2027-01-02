// SPDX-License-Identifier: AGPL-3.0-only
//! The Preview pane's file contents (VIEW-070), drawn in the pane's own
//! place as Windows 11 File Explorer's Preview pane draws them: the
//! beginning of a text file as read-only, selectable text in a fixed-width
//! font that wraps, a PDF's pages one under the other, a picture as large
//! as the pane allows and never stretched, or a message in the middle of
//! the pane. What it shows is [`super::preview_page`]'s choice.
//!
//! Nothing is read on the main thread. A file selected after a pause is
//! read at once; otherwise a new selection waits [`SETTLE`] before anything
//! is read, so arrowing through a folder reads only the file it stops on
//! ([`super::super::selection_rest`]). It cancels the read of the one
//! before, and anything that arrives for an earlier selection is dropped.
//! A text file is read up to [`TEXT_LIMIT`]; a picture is decoded within
//! the app's limits for pictures ([`picture_guard`]); a PDF's pages are
//! drawn by `pdftoppm` in the thumbnailers' sandbox and limits a few at a
//! time, at most [`PDF_PAGE_LIMIT`] and [`PDF_PIXEL_BUDGET`]. An office
//! document is converted to PDF by `LibreOffice` in the same sandbox
//! ([`documents`]), whose PDF is kept, so it is drawn as a PDF; its first
//! pages stay in memory for the last few documents ([`KEPT_DOCUMENTS`]),
//! so selecting one again shows it at once. Without `LibreOffice` the pane
//! says "No preview available." under the document's icon. With network
//! previews off, a file on a network file system is not read.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};

use crate::icons::{Art, ArtImage};
use crate::picture_guard::{self, Decoded, Limits, Refusal};
use crate::thumbnails::documents;

use super::preview_page::{decode_text, shown_text, PreviewPage, NO_PREVIEW, TEXT_LIMIT};
use super::rich_text::{is_rtf, rtf_text};
use super::DetailsPane;
use crate::window::selection_rest::Pace;

/// How long a selection must stay before its file is read.
const SETTLE: Duration = Duration::from_millis(90);

/// The most pages of a PDF drawn.
const PDF_PAGE_LIMIT: u32 = 30;

/// The most pixels of PDF pages kept: 24 megapixels, about 96 MB, which
/// is about 40 pages at 2x and every one of [`PDF_PAGE_LIMIT`] at 1x.
const PDF_PIXEL_BUDGET: u64 = 24 * 1024 * 1024;

/// How many PDF pages each run of `pdftoppm` draws: the first show soon,
/// and a long document goes on in the background.
const PDF_BATCH: u32 = 4;

/// How many documents' first pages are kept in memory, so selecting one
/// of them again shows it at once.
const KEPT_DOCUMENTS: usize = 8;

/// The size of the icon above "No preview available." for a document
/// nothing converts, in pixels.
const MESSAGE_ICON_SIZE: i32 = 96;

/// The room around the contents, in pixels.
const MARGIN: i32 = 12;

/// The room between a text preview's edges and its text, in pixels, as
/// Windows 11's text preview leaves it.
const TEXT_PADDING: i32 = 6;

/// The pages of the Preview pane's stack.
const MESSAGE: &str = "message";
const TEXT: &str = "text";
const PICTURE: &str = "picture";
const PDF: &str = "pdf";
/// The pages of [`DetailsPane`]'s own stack.
const DETAILS: &str = "details";
const PREVIEW: &str = "preview";

/// The widgets of the Preview pane's contents.
#[derive(Debug)]
pub(super) struct Contents {
    stack: gtk::Stack,
    message: gtk::Label,
    /// Holds the document's icon above [`Self::message`] when nothing
    /// converts it, made for each message so that no hidden icon stays in
    /// the pane.
    message_icon_room: gtk::Box,
    text: gtk::TextView,
    text_scroller: gtk::ScrolledWindow,
    /// Holds the picture shown, made for each picture so that no empty
    /// picture stays in the pane.
    picture_room: gtk::ScrolledWindow,
    pdf_pages: gtk::Box,
    pdf_scroller: gtk::ScrolledWindow,
}

impl Contents {
    /// The contents' widgets, as a page of `pages` named [`PREVIEW`].
    fn new(pages: &gtk::Stack) -> Self {
        let stack = gtk::Stack::builder()
            .hhomogeneous(false)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::None)
            .css_classes(["preview-contents"])
            .build();
        let message = gtk::Label::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .justify(gtk::Justification::Center)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(28)
            .css_classes(["preview-message"])
            .build();
        let message_icon_room = gtk::Box::builder().halign(gtk::Align::Center).build();
        let message_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(MARGIN)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        message_box.append(&message_icon_room);
        message_box.append(&message);
        stack.add_named(&message_box, Some(MESSAGE));

        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(TEXT_PADDING)
            .right_margin(TEXT_PADDING)
            .top_margin(TEXT_PADDING)
            .bottom_margin(TEXT_PADDING)
            .css_classes(["preview-text"])
            .build();
        // The text box stands off the pane's edges as a document's pages
        // do, rather than starting at its top-left corner.
        let text_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&text)
            .vexpand(true)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .build();
        stack.add_named(&text_scroller, Some(TEXT));

        // In a scroller that never scrolls, so the picture's own size
        // never widens the pane: it takes the room the pane has.
        let picture_room = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::External)
            .hexpand(true)
            .vexpand(true)
            .build();
        stack.add_named(&picture_room, Some(PICTURE));

        let pdf_pages = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(MARGIN)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .css_classes(["preview-pages"])
            .build();
        let pdf_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&pdf_pages)
            .vexpand(true)
            .build();
        stack.add_named(&pdf_scroller, Some(PDF));

        let label = ox_core::i18n::gettext("Preview");
        for widget in [text.upcast_ref::<gtk::Widget>(), pdf_pages.upcast_ref()] {
            widget.update_property(&[gtk::accessible::Property::Label(&label)]);
        }
        pages.add_named(&stack, Some(PREVIEW));
        Self {
            stack,
            message,
            message_icon_room,
            text,
            text_scroller,
            picture_room,
            pdf_pages,
            pdf_scroller,
        }
    }

    /// Shows `words`, translated, in the middle of the pane.
    fn show_message(&self, words: &str) {
        self.remove_message_icon();
        self.message.set_text(&ox_core::i18n::gettext(words));
        self.stack.set_visible_child_name(MESSAGE);
    }

    /// Shows `words`, translated, under `art`, the item's icon, in the
    /// middle of the pane.
    fn show_message_with_icon(&self, words: &str, art: Art) {
        self.show_message(words);
        let icon = ArtImage::new(art, MESSAGE_ICON_SIZE);
        icon.add_css_class("preview-message-icon");
        self.message_icon_room.append(&icon);
    }

    /// Removes the icon above the message, if there is one.
    fn remove_message_icon(&self) {
        while let Some(icon) = self.message_icon_room.first_child() {
            self.message_icon_room.remove(&icon);
        }
    }

    /// Empties every page, so nothing of the item before shows while the
    /// next one is read.
    fn clear(&self) {
        self.message.set_text("");
        self.remove_message_icon();
        self.stack.set_visible_child_name(MESSAGE);
        self.text.buffer().set_text("");
        self.picture_room.set_child(gtk::Widget::NONE);
        while let Some(page) = self.pdf_pages.first_child() {
            self.pdf_pages.remove(&page);
        }
    }
}

/// Whether both pages show the text of the same file, changed or not.
fn is_same_text(before: &PreviewPage, page: &PreviewPage) -> bool {
    match (before, page) {
        (PreviewPage::Text(before), PreviewPage::Text(page))
        | (PreviewPage::RichText(before), PreviewPage::RichText(page)) => before.uri == page.uri,
        _ => false,
    }
}

/// Makes `buffer` hold `text`, changing only what lies between their common
/// beginning and end, so that the view stays where it is.
fn change_text(buffer: &gtk::TextBuffer, text: &str) {
    let held = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let same = |(held, new): &(char, char)| held == new;
    let head = held.chars().zip(text.chars()).take_while(same).count();
    let (held_count, count) = (held.chars().count(), text.chars().count());
    let most = held_count.min(count) - head;
    let ends = held.chars().rev().zip(text.chars().rev());
    let tail = ends.take(most).take_while(same).count();
    let at = |offset: usize| buffer.iter_at_offset(i32::try_from(offset).unwrap_or(i32::MAX));
    buffer.delete(&mut at(head), &mut at(held_count - tail));
    let new: String = text.chars().skip(head).take(count - tail - head).collect();
    buffer.insert(&mut at(head), &new);
}

impl DetailsPane {
    /// Builds the Preview pane's contents beside the Details column.
    pub(super) fn build_contents(&self) {
        let imp = self.imp();
        let contents = Contents::new(&imp.pages);
        imp.contents.set(contents).expect("the contents are built once");
    }

    fn contents(&self) -> &Contents {
        self.imp().contents.get().expect("built in constructed")
    }

    /// Shows `page` in the Preview pane, or the Details column for `None`
    /// and for [`PreviewPage::Media`], whose player the column holds. The
    /// same page as before stays as it is; another one cancels whatever
    /// is being read for the one before. Nothing is read while the pane
    /// is hidden; it is read as soon as the pane is shown again.
    pub(super) fn show_page(&self, page: Option<&PreviewPage>) {
        let imp = self.imp();
        imp.wanted_page.replace(page.cloned());
        let page = page.filter(|_| self.is_visible());
        let uses_contents = page.is_some_and(|page| *page != PreviewPage::Media);
        imp.pages
            .set_visible_child_name(if uses_contents { PREVIEW } else { DETAILS });
        if imp.shown_page.borrow().as_ref() == page {
            return;
        }
        let before = imp.shown_page.replace(page.cloned());
        let pace = imp.page_rest.next();
        self.stop_reading();
        let generation = imp.page_generation.get().wrapping_add(1);
        imp.page_generation.set(generation);
        let contents = self.contents();
        // A text that changed stays, where the user reads it, until it is
        // read again: a log may change every second.
        if !before
            .zip(page)
            .is_some_and(|(before, page)| is_same_text(&before, page))
        {
            contents.clear();
        }
        let Some(page) = page.filter(|_| uses_contents) else {
            return;
        };
        if let PreviewPage::Message(words) = page {
            contents.show_message(words);
            return;
        }
        let at_once = match page {
            PreviewPage::Text(_) | PreviewPage::RichText(_) | PreviewPage::Pdf(_) => pace != Pace::Passing,
            // Read for the room the pane has, once it is laid out.
            PreviewPage::Picture(_) => pace == Pace::Chosen,
            // A conversion takes another program a second.
            PreviewPage::Document(..) | PreviewPage::Message(_) | PreviewPage::Media => false,
        };
        let wait = if at_once { Duration::ZERO } else { SETTLE };
        #[cfg(test)]
        imp.page_wait.set(wait);
        let cancellation = gio::Cancellable::new();
        imp.page_cancellation.replace(Some(cancellation.clone()));
        let pane = self.downgrade();
        let page = page.clone();
        let timer = glib::timeout_add_local_once(wait, move || {
            let Some(pane) = pane.upgrade() else {
                return;
            };
            pane.imp().page_timer.replace(None);
            pane.read_page(generation, &page, cancellation);
        });
        imp.page_timer.replace(Some(timer));
    }

    /// The next page is of an item the user steps past.
    pub(in crate::window) fn pass_next_page(&self) {
        self.imp().page_rest.pass();
    }

    /// Stops the wait and the read for the page shown.
    pub(super) fn stop_reading(&self) {
        let imp = self.imp();
        if let Some(timer) = imp.page_timer.take() {
            timer.remove();
        }
        if let Some(cancellation) = imp.page_cancellation.take() {
            cancellation.cancel();
        }
    }

    /// Stops the wait and the read for the page shown and drops what
    /// arrives for it, keeping the page it was asked for
    /// ([`super::imp::DetailsPane::wanted_page`]) to read again later.
    pub(super) fn forget_page(&self) {
        let imp = self.imp();
        self.stop_reading();
        imp.page_generation.set(imp.page_generation.get().wrapping_add(1));
        imp.shown_page.replace(None);
    }

    /// Whether `generation` is still the page shown.
    fn is_current(&self, generation: u64) -> bool {
        self.imp().page_generation.get() == generation
    }

    /// Reads `page`, the selection of `generation`, off the main thread
    /// and shows it if the selection is still the same.
    fn read_page(&self, generation: u64, page: &PreviewPage, cancellation: gio::Cancellable) {
        let file = match page {
            PreviewPage::Text(file)
            | PreviewPage::RichText(file)
            | PreviewPage::Picture(file)
            | PreviewPage::Pdf(file)
            | PreviewPage::Document(file, _) => file,
            PreviewPage::Message(_) | PreviewPage::Media => return,
        };
        #[cfg(test)]
        self.imp().page_reads.set(self.imp().page_reads.get() + 1);
        let local_only = file.local_only;
        let uri = file.uri.clone();
        let pane = self.downgrade();
        let scale = self.scale_factor().max(1);
        let (width, height) = self.contents_size();
        self.imp().page_read_size.set(page_read_size(page, width, height));
        let page = page.clone();
        glib::spawn_future_local(async move {
            if let PreviewPage::Picture(ref file) = page {
                let edge = width.max(height) * scale;
                let file = file.clone();
                let decoded = gio::spawn_blocking(move || {
                    decode_picture(&file, edge, edge, &cancellation)
                        .map(|picture| gdk::Texture::for_pixbuf(&picture.pixbuf))
                })
                .await;
                if let Some(pane) = pane.upgrade().filter(|pane| pane.is_current(generation)) {
                    match decoded {
                        Ok(Ok(texture)) => {
                            crate::crash_guard::guarded("the Preview pane", || pane.show_picture(&texture));
                        }
                        _ => pane.contents().show_message(NO_PREVIEW),
                    }
                }
                return;
            }
            // Keep an unmounted SMB document's private copy until the
            // last batch of pages has been drawn.
            let format = page.document().map(|(_, format)| format);
            let cancel = cancellation.clone();
            let source = gio::spawn_blocking(move || preview_path(&uri, local_only, format, &cancel))
                .await
                .ok()
                .flatten();
            let Some((path, _download)) = source else {
                if let Some(pane) = pane.upgrade().filter(|pane| pane.is_current(generation)) {
                    match page {
                        PreviewPage::Document(_, art) => {
                            pane.contents().show_message_with_icon(NO_PREVIEW, art);
                        }
                        _ => pane.contents().show_message(NO_PREVIEW),
                    }
                }
                return;
            };
            match page {
                PreviewPage::Text(_) | PreviewPage::RichText(_) => {
                    let rich = matches!(page, PreviewPage::RichText(_));
                    let read = gio::spawn_blocking(move || {
                        allowed(&path, local_only)
                            .then(|| read_text(&path, rich, &cancellation))
                            .flatten()
                    })
                    .await;
                    let Some(pane) = pane.upgrade().filter(|pane| pane.is_current(generation)) else {
                        return;
                    };
                    match read {
                        Ok(Some(text)) => {
                            crate::crash_guard::guarded("the Preview pane", || pane.show_text(&text));
                        }
                        _ => pane.contents().show_message(NO_PREVIEW),
                    }
                }
                PreviewPage::Pdf(_) => {
                    let pages = Pages {
                        local_only,
                        width: width * scale,
                        document: None,
                    };
                    pdf_pages(pane, generation, path, pages, cancellation).await;
                }
                PreviewPage::Document(_, art) => {
                    document_pages(
                        pane,
                        generation,
                        path,
                        local_only,
                        width * scale,
                        art,
                        cancellation,
                    )
                    .await;
                }
                PreviewPage::Message(_) | PreviewPage::Media | PreviewPage::Picture(_) => {}
            }
        });
    }

    /// Reads the Preview pane's picture again when the pane has grown
    /// wider than it was read for, so it is not drawn from a smaller one;
    /// called once the pane's edge is let go or another window's width is
    /// taken. A document is left as it is, at the page it was scrolled to.
    pub(super) fn read_page_again_if_wider(&self) {
        let imp = self.imp();
        let Some(page) = imp.shown_page.borrow().clone() else {
            return;
        };
        let (width, height) = self.contents_size();
        if page_read_size(&page, width, height) <= imp.page_read_size.get() {
            return;
        }
        let wanted = imp.wanted_page.borrow().clone();
        self.forget_page();
        self.show_page(wanted.as_ref());
    }

    /// The room the contents have, in logical pixels, inside the margins.
    fn contents_size(&self) -> (i32, i32) {
        // As wide as the pane is laid out, or as it is about to be once
        // its edge was moved; a pane in Quick Preview is laid out wider
        // than it asks.
        let inside = self.width().max(self.picture_width() + 1);
        let width = (inside - 2 * MARGIN).max(super::PANE_WIDTH - 2 * MARGIN);
        let height = (self.height() - 2 * MARGIN).max(width);
        (width, height)
    }

    /// Shows `text` from its top, or in place of what the same file held
    /// before, where the user is in it.
    fn show_text(&self, text: &str) {
        let contents = self.contents();
        let buffer = contents.text.buffer();
        if contents.stack.visible_child_name().as_deref() == Some(TEXT) {
            change_text(&buffer, text);
            return;
        }
        buffer.set_text(text);
        buffer.place_cursor(&buffer.start_iter());
        contents.text_scroller.vadjustment().set_value(0.0);
        contents.stack.set_visible_child_name(TEXT);
    }

    /// Shows `texture`, as large as the pane allows and never larger than
    /// it is.
    fn show_picture(&self, texture: &gdk::Texture) {
        let contents = self.contents();
        let picture = gtk::Picture::builder()
            .paintable(texture)
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .css_classes(["preview-picture"])
            .build();
        picture.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Preview",
        ))]);
        contents.picture_room.set_child(Some(&picture));
        contents.stack.set_visible_child_name(PICTURE);
    }

    /// Adds `page` under the PDF pages shown.
    fn add_pdf_page(&self, page: &gdk::Texture) {
        let contents = self.contents();
        let picture = gtk::Picture::builder()
            .paintable(page)
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .css_classes(["preview-page"])
            .build();
        // As tall as its shape needs at the pane's width.
        let (width, _) = self.contents_size();
        let height = i64::from(width) * i64::from(page.height()) / i64::from(page.width().max(1));
        picture.set_size_request(-1, i32::try_from(height).unwrap_or(i32::MAX).max(1));
        contents.pdf_pages.append(&picture);
        if contents.stack.visible_child_name().as_deref() != Some(PDF) {
            contents.pdf_scroller.vadjustment().set_value(0.0);
            contents.stack.set_visible_child_name(PDF);
        }
    }

    /// How many pages were read, and how long the last one waited, for
    /// tests.
    #[cfg(test)]
    pub(in crate::window) fn page_reads(&self) -> (u32, Duration) {
        (self.imp().page_reads.get(), self.imp().page_wait.get())
    }

    /// The text page's text, for tests.
    #[cfg(test)]
    pub(in crate::window) fn preview_text(&self) -> Option<String> {
        let contents = self.contents();
        (self.imp().pages.visible_child_name().as_deref() == Some(PREVIEW)
            && contents.stack.visible_child_name().as_deref() == Some(TEXT))
        .then(|| {
            let buffer = contents.text.buffer();
            buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string()
        })
    }

    /// The message in the middle of the pane, for tests.
    #[cfg(test)]
    pub(in crate::window) fn preview_message(&self) -> Option<String> {
        let contents = self.contents();
        (self.imp().pages.visible_child_name().as_deref() == Some(PREVIEW)
            && contents.stack.visible_child_name().as_deref() == Some(MESSAGE))
        .then(|| contents.message.text().to_string())
        .filter(|text| !text.is_empty())
    }

    /// The number of PDF or document pages shown, for tests.
    #[cfg(test)]
    pub(in crate::window) fn preview_page_count(&self) -> usize {
        let contents = self.contents();
        let shown = self.imp().pages.visible_child_name().as_deref() == Some(PREVIEW)
            && contents.stack.visible_child_name().as_deref() == Some(PDF);
        if !shown {
            return 0;
        }
        let mut count = 0;
        let mut page = contents.pdf_pages.first_child();
        while let Some(child) = page {
            count += 1;
            page = child.next_sibling();
        }
        count
    }

    /// The icon shown above the message in the middle of the pane, for
    /// tests.
    #[cfg(test)]
    pub(in crate::window) fn preview_message_icon(&self) -> Option<Art> {
        let contents = self.contents();
        self.preview_message()?;
        contents
            .message_icon_room
            .first_child()
            .and_downcast::<ArtImage>()?
            .art()
    }

    /// The size of the picture shown, for tests.
    #[cfg(test)]
    pub(in crate::window) fn preview_picture_size(&self) -> Option<(i32, i32)> {
        let contents = self.contents();
        let shown = self.imp().pages.visible_child_name().as_deref() == Some(PREVIEW)
            && contents.stack.visible_child_name().as_deref() == Some(PICTURE);
        let picture = contents.picture_room.child().filter(|_| shown)?;
        let picture = picture
            .downcast::<gtk::Viewport>()
            .ok()?
            .child()
            .and_downcast::<gtk::Picture>()?;
        let paintable = picture.paintable()?;
        Some((paintable.intrinsic_width(), paintable.intrinsic_height()))
    }

    /// Whether the Preview pane shows the Details column (the player of
    /// a recording), for tests.
    #[cfg(test)]
    pub(in crate::window) fn shows_details_column(&self) -> bool {
        self.imp().pages.visible_child_name().as_deref() == Some(DETAILS)
    }
}

/// The first pages of a document's PDF drawn at a width, by the PDF and
/// the width.
type KeptPages = ((std::path::PathBuf, i32), Vec<gdk::Texture>);

thread_local! {
    /// The first pages drawn of the last [`KEPT_DOCUMENTS`] documents'
    /// PDFs, by the PDF and the width they were drawn at. A document's PDF
    /// is named after its version, so a changed document is never shown
    /// from here.
    static DOCUMENT_PAGES: std::cell::RefCell<Vec<KeptPages>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// How [`pdf_pages`] draws a PDF.
#[derive(Debug, Clone)]
struct Pages {
    /// Network previews are off: a PDF on a network file system is not
    /// read.
    local_only: bool,
    /// The pages' width, in pixels.
    width: i32,
    /// The PDF is an office document's, made by this converter, which
    /// draws its pages: its first pages are kept in memory
    /// ([`DOCUMENT_PAGES`]), and the pane says "No preview available."
    /// under the document's icon, its `Art`, when none is drawn.
    document: Option<(Art, std::sync::Arc<documents::Converter>)>,
}

/// The office document at `path`, converted to PDF by `LibreOffice` in its
/// sandbox (or found in the cache of PDFs made), drawn by [`pdf_pages`]
/// for `pane`'s selection `generation`; "No preview available." under the
/// document's icon `art` when nothing converts documents here, or it
/// could not be converted. With `local_only`, not on a network file
/// system.
async fn document_pages(
    pane: glib::WeakRef<DetailsPane>,
    generation: u64,
    path: std::path::PathBuf,
    local_only: bool,
    width: i32,
    art: Art,
    cancellation: gio::Cancellable,
) {
    let cancel = cancellation.clone();
    let converted = gio::spawn_blocking(move || {
        if !allowed(&path, local_only) {
            return Err(documents::Failure::Refused);
        }
        let converter = documents::converter().ok_or(documents::Failure::Unavailable)?;
        let pdf = converter.pdf(&path, documents::Priority::Preview, &cancel)?;
        Ok((pdf, converter))
    })
    .await
    .unwrap_or(Err(documents::Failure::Failed));
    let Some(shown) = pane.upgrade().filter(|pane| pane.is_current(generation)) else {
        return;
    };
    match converted {
        Ok((pdf, converter)) => {
            let pages = Pages {
                local_only: false,
                width,
                document: Some((art, converter)),
            };
            pdf_pages(pane, generation, pdf, pages, cancellation).await;
        }
        Err(_) => shown.contents().show_message_with_icon(NO_PREVIEW, art),
    }
}

/// The kept first pages of the document PDF at `path` drawn `width`
/// pixels wide, if any, marked as just used.
fn kept_document_pages(path: &Path, width: i32) -> Option<Vec<gdk::Texture>> {
    DOCUMENT_PAGES.with_borrow_mut(|kept| {
        let at = kept
            .iter()
            .position(|((kept_path, kept_width), _)| kept_path == path && *kept_width == width)?;
        let entry = kept.remove(at);
        let pages = entry.1.clone();
        kept.push(entry);
        Some(pages)
    })
}

/// Keeps `pages`, the first ones of the document PDF at `path` drawn
/// `width` pixels wide, dropping the ones used longest ago.
fn keep_document_pages(path: &Path, width: i32, pages: &[gdk::Texture]) {
    DOCUMENT_PAGES.with_borrow_mut(|kept| {
        kept.retain(|((kept_path, kept_width), _)| !(kept_path == path && *kept_width == width));
        if kept.len() >= KEPT_DOCUMENTS {
            kept.remove(0);
        }
        kept.push(((path.to_path_buf(), width), pages.to_vec()));
    });
}

/// Draws the PDF at `path` page by page for `pane`'s selection
/// `generation`, as `how` says, until it ends, [`PDF_PAGE_LIMIT`]
/// pages or [`PDF_PIXEL_BUDGET`] pixels are shown, or the selection
/// changes; only a plain file, and with `local_only` not on a network
/// file system.
async fn pdf_pages(
    pane: glib::WeakRef<DetailsPane>,
    generation: u64,
    path: std::path::PathBuf,
    how: Pages,
    cancellation: gio::Cancellable,
) {
    let Pages {
        local_only,
        width,
        document,
    } = how;
    let mut first = 1;
    let mut pixels = 0_u64;
    while first <= PDF_PAGE_LIMIT && pixels < PDF_PIXEL_BUDGET {
        // Show the first page of a PDF without waiting for another three
        // pages over a share. Keep the existing batch cache for conversions.
        let last = if first == 1 && document.is_none() {
            1
        } else {
            (first + PDF_BATCH - 1).min(PDF_PAGE_LIMIT)
        };
        let kept = (first == 1 && document.is_some())
            .then(|| kept_document_pages(&path, width))
            .flatten();
        let (path, cancel) = (path.clone(), cancellation.clone());
        let drawn = if let Some(kept) = kept {
            Some(kept)
        } else {
            let keep = first == 1 && document.is_some();
            let kept_path = path.clone();
            let converter = document
                .as_ref()
                .map(|(_, converter)| std::sync::Arc::clone(converter));
            let drawn = gio::spawn_blocking(move || {
                // Only a plain file reaches pdftoppm, which would wait on a
                // pipe until its time limit ([`open_plain_file`]).
                let plain = || fs::metadata(&path).is_ok_and(|metadata| metadata.is_file());
                if first == 1 && !(plain() && allowed(&path, local_only)) {
                    return None;
                }
                let drawn = match &converter {
                    Some(converter) => converter.pages(&path, first, last, width, &cancel),
                    None => crate::thumbnails::pdf_pages(&path, first, last, width, &cancel),
                };
                drawn.map(|pages| pages.iter().map(gdk::Texture::for_pixbuf).collect::<Vec<_>>())
            })
            .await
            .ok()
            .flatten();
            if let (true, Some(pages)) = (keep, &drawn) {
                keep_document_pages(&kept_path, width, pages);
            }
            drawn
        };
        let Some(pane) = pane.upgrade().filter(|pane| pane.is_current(generation)) else {
            return;
        };
        let Some(pages) = drawn else {
            if first == 1 {
                match &document {
                    Some((art, _)) => pane.contents().show_message_with_icon(NO_PREVIEW, *art),
                    None => pane.contents().show_message(NO_PREVIEW),
                }
            }
            return;
        };
        for page in &pages {
            crate::crash_guard::guarded("the Preview pane", || pane.add_pdf_page(page));
            let size = |side: i32| u64::try_from(side).unwrap_or_default();
            pixels += size(page.width()) * size(page.height());
        }
        if u32::try_from(pages.len()).unwrap_or(0) < last - first + 1 {
            return;
        }
        first = last + 1;
    }
}

/// Resolve the selection before opening it, so Details can check for a
/// reusable first page before downloading a document from a share.
pub(super) enum PreviewSource {
    Path(std::path::PathBuf),
    Unmounted,
}

pub(super) fn preview_source(
    uri: &str,
    local_only: bool,
    cancel: &gio::Cancellable,
) -> Option<PreviewSource> {
    let smb = ox_core::location::is_smb_location(uri);
    if cancel.is_cancelled() || (local_only && smb) || ox_core::entry::is_silent(uri) {
        return None;
    }
    if let Some(path) = ox_core::network::local_path(uri) {
        return Some(PreviewSource::Path(path));
    }
    smb.then_some(PreviewSource::Unmounted)
}

/// For an SMB document without a path, hold the private download for as
/// long as its pages are being drawn.
fn preview_path(
    uri: &str,
    local_only: bool,
    format: Option<documents::Format>,
    cancel: &gio::Cancellable,
) -> Option<(std::path::PathBuf, Option<documents::Download>)> {
    match preview_source(uri, local_only, cancel)? {
        PreviewSource::Path(path) => Some((path, None)),
        PreviewSource::Unmounted => {
            let (download, _) = format?.download(uri, "standard::size", cancel)?;
            Some((download.path.clone(), Some(download)))
        }
    }
}

/// Whether the file at `path` may be read: with `local_only` (network
/// previews off), only when the file system it is on, after its links,
/// is no network one, as its thumbnail ([`crate::thumbnails`]). Blocks.
pub(super) fn allowed(path: &Path, local_only: bool) -> bool {
    !local_only || !crate::thumbnails::is_on_network_filesystem(path)
}

/// The plain file at `path`, opened for reading: a link is followed, but
/// a pipe or a device is never opened (opening some devices does
/// something, as a tape rewinds), nor waited on when one is swapped in
/// after that check (the open does not block), and it is refused by the
/// opened descriptor's own type, so nothing swapped in is read. Blocks.
pub(super) fn open_plain_file(path: &Path) -> Option<fs::File> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// The text the Preview pane shows of the file at `path`: its first
/// [`TEXT_LIMIT`] bytes, decoded by [`decode_text`]; `None` for a binary
/// file, one that is not a plain file ([`open_plain_file`]), or a
/// cancelled read. With `rich`, an RTF document's text without its
/// markup ([`rtf_text`]); one that is not RTF after all is read as text.
/// Blocks.
fn read_text(path: &Path, rich: bool, cancellation: &gio::Cancellable) -> Option<String> {
    let file = open_plain_file(path)?;
    let mut bytes = Vec::with_capacity(64 * 1024);
    let mut chunk = vec![0; 64 * 1024];
    let mut reader = file.take(u64::try_from(TEXT_LIMIT).unwrap_or(u64::MAX) + 1);
    loop {
        if cancellation.is_cancelled() {
            return None;
        }
        let read = reader.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    let truncated = bytes.len() > TEXT_LIMIT;
    bytes.truncate(TEXT_LIMIT);
    if rich && is_rtf(&bytes) {
        return Some(shown_text(&rtf_text(&bytes)));
    }
    decode_text(&bytes, truncated)
}

/// The room `page` is read for in contents `width` by `height` logical
/// pixels: a picture's longest side, as it is decoded to fit that square;
/// nothing for a page that is not read again for a wider pane.
fn page_read_size(page: &PreviewPage, width: i32, height: i32) -> i32 {
    match page {
        PreviewPage::Picture(_) => width.max(height),
        _ => 0,
    }
}

/// Where a picture is read from ([`picture_source`]).
pub(super) enum PictureSource {
    /// Inside an archive, by the archive reader.
    Archive(ox_core::location::ArchiveLocation),
    /// A share, streamed through GIO, without requiring a FUSE export.
    Share(gio::File),
    /// A path of this computer, opened by [`open_plain_file`].
    Local(std::path::PathBuf),
}

/// Where both panes read the picture `file` from; a local path keeps the
/// network check. Blocks.
pub(super) fn picture_source(file: &super::preview_page::PreviewFile) -> Result<PictureSource, Refusal> {
    if let Some(inside) = ox_core::location::ArchiveLocation::from_uri(&file.uri) {
        return Ok(PictureSource::Archive(inside));
    }
    if !file.local_only && ox_core::location::is_smb_location(&file.uri) {
        return Ok(PictureSource::Share(gio::File::for_uri(&file.uri)));
    }
    ox_core::network::local_path(&file.uri)
        .filter(|path| allowed(path, file.local_only))
        .map(PictureSource::Local)
        .ok_or(Refusal::Unreadable)
}

/// The Preview pane's picture of `file`, decoded. Blocks.
fn decode_picture(
    file: &super::preview_page::PreviewFile,
    width: i32,
    height: i32,
    cancellation: &gio::Cancellable,
) -> Result<Decoded, Refusal> {
    let (limits, cancel) = (Limits::DISPLAY, Some(cancellation));
    match picture_source(file)? {
        PictureSource::Archive(inside) => {
            let fit = (width, height);
            crate::archive_view::decode_archive_picture(&inside, file.local_only, fit, cancellation)
        }
        PictureSource::Share(file) => picture_guard::decode_to_fit(&file, width, height, limits, cancel),
        PictureSource::Local(path) => {
            let source = open_plain_file(&path).ok_or(Refusal::Unreadable)?;
            picture_guard::decode_file_to_fit(source, width, height, limits, cancel)
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::super::content::{pane_content, PaneFacts};
    use super::super::preview_page::PreviewRules;
    use super::super::{DetailsPane, PaneMode};
    use crate::folder_view::item::FileItem;
    use crate::test_support::harness::{wait_until, Fixture};
    use ox_core::location::LocationContext;

    /// A Preview pane hidden while it reads (closed, or a narrow window)
    /// stops reading, and reads again once it is shown.
    ///
    /// parity: VIEW-070
    #[gtk::test]
    fn a_pane_hidden_while_it_reads_stops_and_reads_again_when_shown() {
        let fixture = Fixture::standard();
        let (window, pane) = preview_pane_with(&fixture, "Notes 2.txt");
        pane.set_visible(true);
        assert!(pane.imp().page_timer.borrow().is_some(), "about to read");

        pane.set_visible(false);

        assert!(pane.imp().page_timer.borrow().is_none(), "the wait is stopped");
        crate::test_support::harness::wait_for(std::time::Duration::from_millis(400));
        assert_eq!(pane.preview_text(), None, "nothing was read for a hidden pane");
        pane.set_visible(true);
        wait_until("the text", || {
            pane.preview_text().as_deref() == Some("Synthetic test data\n")
        });
        window.destroy();
    }

    /// A Preview pane, hidden, in a window of its own, given the content
    /// of the fixture's file `name`.
    fn preview_pane_with(fixture: &Fixture, name: &str) -> (gtk::Window, DetailsPane) {
        let pane: DetailsPane = gtk::glib::Object::new();
        let window = gtk::Window::builder().child(&pane).build();
        window.present();
        pane.set_mode(PaneMode::Preview);
        pane.set_visible(false);
        let mut entry = crate::test_support::file_entry(name);
        entry.uri = fixture.uri_of(name);
        entry.content_type = Some("text/plain".to_owned());
        let selection = [FileItem::new(entry)];
        let locations = LocationContext::default();
        let content = pane_content(&PaneFacts {
            selection: &selection,
            folder_uri: &fixture.uri(),
            folder_item_count: 1,
            locations: &locations,
            network: &[],
            known_folders: &[],
            condensed_dates: false,
            preview_rules: PreviewRules {
                remote: false,
                remote_previews: false,
            },
        });
        pane.set_content(&content);
        (window, pane)
    }

    /// A Preview pane given its content while hidden reads it once it is
    /// shown, without waiting for the window to ask again.
    ///
    /// parity: VIEW-070
    #[gtk::test]
    fn a_pane_shown_again_reads_the_page_it_was_given_while_hidden() {
        let fixture = Fixture::standard();
        let pane: DetailsPane = gtk::glib::Object::new();
        let window = gtk::Window::builder().child(&pane).build();
        window.present();
        pane.set_mode(PaneMode::Preview);
        pane.set_visible(false);
        let mut entry = crate::test_support::file_entry("Notes 2.txt");
        entry.uri = fixture.uri_of("Notes 2.txt");
        entry.content_type = Some("text/plain".to_owned());
        let selection = [FileItem::new(entry)];
        let locations = LocationContext::default();
        let content = pane_content(&PaneFacts {
            selection: &selection,
            folder_uri: &fixture.uri(),
            folder_item_count: 1,
            locations: &locations,
            network: &[],
            known_folders: &[],
            condensed_dates: false,
            preview_rules: PreviewRules {
                remote: false,
                remote_previews: false,
            },
        });
        pane.set_content(&content);

        pane.set_visible(true);

        wait_until("the text", || {
            pane.preview_text().as_deref() == Some("Synthetic test data\n")
        });
        window.destroy();
    }
}
