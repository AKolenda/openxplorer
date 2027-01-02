// SPDX-License-Identifier: AGPL-3.0-only
//! Quick preview: Space in the file list shows the item with keyboard
//! focus in a card over the window, as Quick Look and Dolphin's and Files'
//! previewers do. Windows 11 File Explorer has none; the owner keeps it
//! on in Pure Windows mode (`native/docs/ui-spec.md` §1.2, rule 2), and
//! Settings > Files & folders > "Press Space to quick-preview files"
//! turns it off, leaving Space selecting the item.
//!
//! Space opens it only when no type-to-select prefix is active: with one,
//! Space is part of the typed name (SEL-035). Ctrl+Space still toggles the
//! selection and Shift+Space still selects. While it is open, Space or Esc
//! closes it, the arrow keys show the item before or after in the list
//! (selecting it, as the list's own arrows do), and Enter opens the item
//! and closes it. A click on the dimmed window around the card closes it
//! too. Its header names the item, says its type and size, and has Open
//! and Close.
//!
//! What it shows is [`kind::kind_of`]'s choice, made from the name and
//! type alone, and nothing is read on the main thread. The Preview pane's
//! own pages show text, rich text, PDFs and office documents: a
//! [`DetailsPane`] in Preview mode, whose reading and limits this module
//! only calls. A picture is decoded within the app's limits for pictures
//! ([`crate::picture_guard`]), or, for a type the app cannot read (HEIC,
//! AVIF or a camera's raw file without a gdk-pixbuf loader), taken from the
//! desktop's thumbnailer ([`crate::thumbnails`]). A recording plays in a
//! player process of its own ([`crate::media_player`]). Code ([`code`]),
//! tables ([`table`]), fonts ([`font`]) and archives ([`archive`]) have
//! readers here. A file on a network share, a phone or a camera is not
//! read while Settings' network previews are off, as thumbnails and the
//! Preview pane decide (VIEW-058).

mod archive;
mod code;
mod font;
mod kind;
mod layer;
mod table;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::i18n::gettext;
use ox_core::location::{is_smb_location, ArchiveLocation};

use crate::folder_view::item::FileItem;
use crate::icons::{self, Art, ArtImage, Icon};
use crate::picture_guard::{self, Limits};

use super::details_pane::{self, DetailsPane, PaneFacts, PaneMode};
use super::selection_rest::{Pace, SelectionRest};
use super::session::TabId;
use super::{BrowserWindow, ButtonStyle};

pub(super) use kind::Kind;
pub(super) use layer::QuickPreviewLayer;

/// How long an item must stay shown before it is read, so stepping
/// through a folder reads only the item it stops on. One that is read at
/// once shows no icon for as long instead.
const SETTLE: Duration = Duration::from_millis(90);

/// The icon in the header.
const HEADER_ICON: i32 = 32;

/// The large icon of an item without a preview.
const LARGE_ICON: i32 = 96;

/// The header's buttons' glyphs.
const GLYPH: i32 = 16;

/// The edge the thumbnailer's picture is asked at, in device pixels:
/// freedesktop's largest thumbnail size.
const THUMBNAIL_EDGE: i32 = 1024;

/// The room around the contents, in logical pixels.
const MARGIN: i32 = 12;

/// The lines of code whose colours are put on before it shows: more than
/// fit on a screen.
const FIRST_LINES: i32 = 100;

/// How long code is coloured at a stretch, so the window keeps answering.
const COLOUR_TURN: Duration = Duration::from_millis(4);

/// When code is coloured: after a frame is drawn (`GDK_PRIORITY_REDRAW`,
/// 120), before a text view lays out its text off screen (125).
const COLOUR_PRIORITY: i32 = 122;

/// The pages of the body.
const PANE: &str = "pane";
const ROOM: &str = "room";

/// What the body's room shows, for tests and the accessible description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shows {
    /// The item's large icon and, for a file, "No preview available."
    Icon,
    /// A picture.
    Picture,
    /// A player.
    Player,
    /// Coloured code.
    Code,
    /// A table.
    Table,
    /// A font's specimen.
    Font,
    /// An archive's members.
    Archive,
    /// The Preview pane's own page.
    Pane,
}

/// The quick preview of a window: its layer, card and what it shows.
#[derive(Debug)]
pub(super) struct QuickPreview {
    layer: QuickPreviewLayer,
    art: ArtImage,
    title: gtk::Label,
    subtitle: gtk::Label,
    open: gtk::Button,
    close: gtk::Button,
    body: gtk::Stack,
    pane: DetailsPane,
    room: gtk::Box,
    state: RefCell<State>,
    /// Whether the user stops on the items shown.
    rest: SelectionRest,
}

/// What the quick preview shows now.
#[derive(Debug, Default)]
struct State {
    /// The item's display position in the list.
    position: Option<u32>,
    /// The item.
    item: Option<FileItem>,
    /// The tab and folder it was opened in: going elsewhere closes it.
    place: Option<(Option<TabId>, Option<String>)>,
    /// What it shows.
    kind: Option<Kind>,
    /// What the room shows.
    shows: Option<Shows>,
    /// The type and size, which a read adds to.
    subtitle: String,
    /// Counts the items shown, so a read for an earlier one is dropped.
    generation: u64,
    /// Cancels the read of the item shown.
    cancellable: Option<gio::Cancellable>,
    /// Cancels the listing of the archive shown.
    listing: Option<ox_core::transfer::Cancellation>,
    /// The wait before the item is read, or before its icon shows.
    timer: Option<glib::SourceId>,
    /// The player of the recording shown, in its own process.
    player: Option<crate::media_player::PlayerStream>,
}

/// The plain file at `path`, opened for reading: a link is followed, but
/// a pipe or a device is never opened, nor waited on when one is swapped
/// in after that check (the open does not block), and it is refused by
/// the opened descriptor's own type, as the Preview pane opens a file.
/// Blocks.
fn open_plain_file(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// The path the file at `uri` is read through, if it may be read: its
/// own, or for an SMB file a kernel mount's or `GVfs`'s FUSE export's; with
/// `local_only` (network previews off) only one on no network file system.
async fn readable_path(uri: String, local_only: bool) -> Option<PathBuf> {
    gio::spawn_blocking(move || {
        ox_core::network::local_path(&uri)
            .filter(|path| !local_only || !crate::thumbnails::is_on_network_filesystem(path))
    })
    .await
    .ok()
    .flatten()
}

impl QuickPreview {
    /// The card and its layer over `overlay`'s content.
    fn new(overlay: &gtk::Overlay) -> Self {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["quick-preview-card"])
            .focusable(true)
            .overflow(gtk::Overflow::Hidden)
            .build();
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .css_classes(["quick-preview-header"])
            .build();
        let art = ArtImage::new(Art::Folder, HEADER_ICON);
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["quick-preview-title"])
            .build();
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["quick-preview-subtitle"])
            .build();
        words.append(&title);
        words.append(&subtitle);
        let open = gtk::Button::builder()
            .label(gettext("Open"))
            .valign(gtk::Align::Center)
            .css_classes([ButtonStyle::Bordered.css_class()])
            .build();
        let close = gtk::Button::builder()
            .child(&icons::image(Icon::Dismiss, GLYPH))
            .valign(gtk::Align::Center)
            .tooltip_text(gettext("Close (Esc)"))
            .css_classes(["flat", "quick-preview-close"])
            .build();
        close.update_property(&[gtk::accessible::Property::Label(&gettext("Close"))]);
        header.append(&art);
        header.append(&words);
        header.append(&open);
        header.append(&close);
        card.append(&header);

        let body = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::None)
            .css_classes(["quick-preview-body"])
            .build();
        let pane: DetailsPane = glib::Object::new();
        pane.set_mode(PaneMode::Preview);
        // The card's preview is a page, not the Details pane: a right-click
        // on it opens no pane options.
        pane.set_offers_options_menu(false);
        pane.set_hexpand(true);
        pane.set_vexpand(true);
        pane.set_visible(false);
        body.add_named(&pane, Some(PANE));
        let room = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .build();
        body.add_named(&room, Some(ROOM));
        card.append(&body);
        let layer = QuickPreviewLayer::install_over(overlay, &card);
        Self {
            layer,
            art,
            title,
            subtitle,
            open,
            close,
            body,
            pane,
            room,
            state: RefCell::default(),
            rest: SelectionRest::default(),
        }
    }

    /// Puts `widget` alone in the room, and says what it shows.
    fn fill_room(&self, widget: &impl IsA<gtk::Widget>, shows: Shows) {
        while let Some(child) = self.room.first_child() {
            self.room.remove(&child);
        }
        self.room.append(widget);
        self.body.set_visible_child_name(ROOM);
        self.state.borrow_mut().shows = Some(shows);
    }

    /// Shows `art` large in the room, with `message` under it, if any.
    fn show_icon(&self, art: Art, message: Option<&str>) {
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(MARGIN)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        column.append(&ArtImage::new(art, LARGE_ICON));
        if let Some(message) = message {
            column.append(
                &gtk::Label::builder()
                    .label(gettext(message))
                    .wrap(true)
                    .justify(gtk::Justification::Center)
                    .css_classes(["quick-preview-note"])
                    .build(),
            );
        }
        self.fill_room(&column, Shows::Icon);
    }

    /// The room's size in logical pixels, once laid out; before that, the
    /// card's own size less its header.
    fn room_size(&self) -> (i32, i32) {
        let (width, height) = (self.room.width(), self.room.height());
        // The layer is as large as the window's content it lies over, but
        // just shown it still has the size it had when last shown.
        let layer = (self.layer.width(), self.layer.height());
        let over = self
            .layer
            .parent()
            .map_or(layer, |over| (over.width(), over.height()));
        if width > 1 && height > 1 && layer == over {
            return (width, height);
        }
        let (width, height) = layer::card_size(over.0, over.1);
        ((width - 2 * MARGIN).max(1), (height - 64 - 2 * MARGIN).max(1))
    }

    /// Whether the window is dark: its text is light.
    fn is_dark(&self) -> bool {
        let colour = self.title.color();
        colour.red() + colour.green() + colour.blue() > 1.5
    }

    /// The text colour, as bytes.
    fn text_colour(&self) -> (u8, u8, u8) {
        let colour = self.title.color();
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0 to 255")]
        let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        (byte(colour.red()), byte(colour.green()), byte(colour.blue()))
    }

    /// Shows what the room holds, or keeps it away.
    fn set_room_shown(&self, shown: bool) {
        if let Some(held) = self.room.first_child() {
            held.set_opacity(if shown { 1.0 } else { 0.0 });
        }
    }

    /// Adds `detail` to the subtitle, after the type and size.
    fn add_detail(&self, detail: &str) {
        let mut state = self.state.borrow_mut();
        if detail.is_empty() {
            return;
        }
        state.subtitle = format!("{} · {detail}", state.subtitle);
        self.subtitle.set_text(&state.subtitle);
    }

    /// Stops reading and playing what is shown.
    fn stop(&self) {
        let mut state = self.state.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        if let Some(timer) = state.timer.take() {
            timer.remove();
        }
        if let Some(cancellable) = state.cancellable.take() {
            cancellable.cancel();
        }
        if let Some(listing) = state.listing.take() {
            listing.cancel();
        }
        if let Some(player) = state.player.take() {
            player.end();
        }
    }

    /// Whether `generation` is still the item shown.
    fn is_current(&self, generation: u64) -> bool {
        self.state.borrow().generation == generation
    }
}

impl BrowserWindow {
    /// Puts the quick preview's layer over the window's content, above
    /// the in-window dialogs' layer.
    pub(super) fn install_quick_preview(&self) {
        let Some(overlay) = self.dialog_layer().parent().and_downcast::<gtk::Overlay>() else {
            return;
        };
        let preview = QuickPreview::new(&overlay);
        self.connect_quick_preview(&preview);
        self.imp()
            .quick_preview
            .set(preview)
            .expect("the quick preview is installed once");
    }

    fn quick_preview(&self) -> Option<&QuickPreview> {
        self.imp().quick_preview.get()
    }

    /// Connects the card's keys, buttons and the click around it.
    fn connect_quick_preview(&self, preview: &QuickPreview) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| window.quick_preview_key(key, modifiers)
        ));
        preview.layer.add_controller(keys);
        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |gesture, _, x, y| {
                let outside = window
                    .quick_preview()
                    .is_some_and(|preview| preview.layer.is_outside_card(x, y));
                if outside {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    window.close_quick_preview();
                }
            }
        ));
        preview.layer.add_controller(click);
        preview.close.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.close_quick_preview()
        ));
        preview.open.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.open_quick_previewed()
        ));
    }

    /// A key pressed while the quick preview is shown: Space or Esc
    /// closes it, the arrows step through the list, Enter opens the item,
    /// Tab moves between the card's buttons. No other key reaches the
    /// items behind it, which a dialog in front shields too
    /// ([`Self::dialog_in_front`]).
    fn quick_preview_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let held =
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK;
        if matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab | gdk::Key::KP_Tab) {
            return glib::Propagation::Proceed;
        }
        if modifiers.intersects(held) {
            return glib::Propagation::Stop;
        }
        if key != gdk::Key::Escape && self.quick_preview_control_takes(key) {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::space | gdk::Key::KP_Space | gdk::Key::Escape => self.close_quick_preview(),
            gdk::Key::Left | gdk::Key::Up | gdk::Key::KP_Left | gdk::Key::KP_Up => {
                self.step_quick_preview(-1);
            }
            gdk::Key::Right | gdk::Key::Down | gdk::Key::KP_Right | gdk::Key::KP_Down => {
                self.step_quick_preview(1);
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => self.open_quick_previewed(),
            gdk::Key::Page_Up
            | gdk::Key::Page_Down
            | gdk::Key::Home
            | gdk::Key::End
            | gdk::Key::KP_Page_Up
            | gdk::Key::KP_Page_Down
            | gdk::Key::KP_Home
            | gdk::Key::KP_End => self.scroll_quick_preview(key),
            _ => {}
        }
        glib::Propagation::Stop
    }

    /// Whether the control with keyboard focus inside the card takes `key`
    /// itself: a button (Open, Close, a player's Play or Mute) its
    /// activation keys, a slider (a player's position or volume) its
    /// arrow, page and end keys. The card's own keys wait for them.
    fn quick_preview_control_takes(&self, key: gdk::Key) -> bool {
        let Some(card) = self.quick_preview().and_then(|preview| preview.layer.card()) else {
            return false;
        };
        let Some(focus) =
            GtkWindowExt::focus(self).filter(|focus| *focus != card && focus.is_ancestor(&card))
        else {
            return false;
        };
        let is_a = |kind: glib::Type| focus.type_().is_a(kind) || focus.ancestor(kind).is_some();
        let activates = matches!(
            key,
            gdk::Key::Return
                | gdk::Key::KP_Enter
                | gdk::Key::ISO_Enter
                | gdk::Key::space
                | gdk::Key::KP_Space
        );
        let moves = matches!(
            key,
            gdk::Key::Left
                | gdk::Key::Right
                | gdk::Key::Up
                | gdk::Key::Down
                | gdk::Key::KP_Left
                | gdk::Key::KP_Right
                | gdk::Key::KP_Up
                | gdk::Key::KP_Down
                | gdk::Key::Page_Up
                | gdk::Key::Page_Down
                | gdk::Key::Home
                | gdk::Key::End
                | gdk::Key::KP_Page_Up
                | gdk::Key::KP_Page_Down
                | gdk::Key::KP_Home
                | gdk::Key::KP_End
        );
        let button = is_a(gtk::Button::static_type()) || is_a(gtk::ScaleButton::static_type());
        (button && activates) || (is_a(gtk::Range::static_type()) && moves)
    }

    /// The list position of the item the quick preview shows, found by its
    /// address: files added, removed or renamed in the folder since it was
    /// shown move it. `None` once it is gone.
    fn quick_preview_position(&self) -> Option<u32> {
        let uri = self
            .quick_preview()?
            .state
            .borrow()
            .item
            .as_ref()
            .map(|item| item.entry().uri.clone())?;
        self.folder_pane().model().position_of_uri(&uri)
    }

    /// Page Up, Page Down, Home and End scroll what the card shows: a long
    /// text, code, table or archive.
    fn scroll_quick_preview(&self, key: gdk::Key) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let Some(shown) = preview.body.visible_child() else {
            return;
        };
        let scroller = super::widget_tree::descendants::<gtk::ScrolledWindow>(&shown)
            .into_iter()
            .find(WidgetExt::is_mapped);
        let Some(scroller) = scroller else {
            return;
        };
        let adjustment = scroller.vadjustment();
        let page = adjustment.page_size();
        let value = match key {
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => adjustment.value() - page,
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => adjustment.value() + page,
            gdk::Key::Home | gdk::Key::KP_Home => adjustment.lower(),
            _ => adjustment.upper() - page,
        };
        adjustment.set_value(value.clamp(
            adjustment.lower(),
            (adjustment.upper() - page).max(adjustment.lower()),
        ));
    }

    /// Tab and Shift+Tab while the quick preview is shown go round the
    /// card's controls, as in a dialog (ACC-004). Whether it was shown.
    pub(super) fn tab_round_quick_preview(&self, direction: gtk::DirectionType) -> bool {
        let Some(card) = self
            .quick_preview()
            .filter(|preview| preview.layer.is_visible())
            .and_then(|preview| preview.layer.card())
        else {
            return false;
        };
        // The card itself takes the keyboard when it opens, so its keys
        // reach it, but it is no stop of the Tab ring: while it is
        // focusable GTK would land on it again and never reach its
        // controls.
        card.set_focusable(false);
        let inside = GtkWindowExt::focus(self).is_some_and(|focus| focus != card && focus.is_ancestor(&card));
        let moved = inside && card.child_focus(direction);
        if !moved {
            // Start again from the card's first control (its last).
            GtkWindowExt::set_focus(self, None::<&gtk::Widget>);
            if !card.child_focus(direction) {
                card.set_focusable(true);
                card.grab_focus();
            }
        }
        card.set_focusable(true);
        true
    }

    /// Space in the file list, with no typed prefix: opens the quick
    /// preview of the item with keyboard focus when Settings has it on,
    /// outside an Open or Save dialog, without Shift. Whether it opened.
    pub(super) fn quick_preview_with_space(&self) -> bool {
        let wanted = self.context().settings_data().preferences.space_quick_preview;
        let shift = self
            .imp()
            .view_modifiers
            .get()
            .is_some_and(|modifiers| modifiers.contains(gdk::ModifierType::SHIFT_MASK));
        if !wanted || shift || self.is_picking() {
            return false;
        }
        let pane = self.folder_pane();
        let focused = GtkWindowExt::focus(self).and_then(|focus| pane.owners().position_of(&focus));
        let Some(position) = focused else {
            return false;
        };
        self.open_quick_preview(position)
    }

    /// Opens the quick preview of the item at `position` in the list.
    /// Whether there was one.
    pub(super) fn open_quick_preview(&self, position: u32) -> bool {
        let Some(preview) = self.quick_preview() else {
            return false;
        };
        let Some(item) = self.folder_pane().model().item(position) else {
            return false;
        };
        let active = self.imp().session.borrow().active_id();
        preview.state.borrow_mut().place = Some((active, self.current_uri()));
        self.reset_typeahead();
        preview.layer.set_shown(true);
        self.show_quick_preview_item(position, &item);
        if let Some(card) = preview.layer.card() {
            card.grab_focus();
        }
        true
    }

    /// Whether the quick preview is shown: the items behind it take no
    /// keys, as behind a dialog.
    pub(super) fn shows_quick_preview(&self) -> bool {
        self.quick_preview()
            .is_some_and(|preview| preview.layer.is_visible())
    }

    /// Closes the quick preview, stops what it reads or plays, and gives
    /// keyboard focus back to the item it showed.
    pub(super) fn close_quick_preview(&self) {
        let Some(preview) = self.quick_preview().filter(|preview| preview.layer.is_visible()) else {
            return;
        };
        preview.stop();
        preview.pane.set_visible(false);
        preview.layer.set_shown(false);
        preview.rest.forget();
        let position = self.quick_preview_position();
        {
            let mut state = preview.state.borrow_mut();
            state.item = None;
            state.kind = None;
            state.shows = None;
            state.place = None;
            state.position = None;
        }
        while let Some(child) = preview.room.first_child() {
            preview.room.remove(&child);
        }
        // The card had the keyboard: it goes back to the list, on the item
        // shown last, and the selection stays as it is.
        let pane = self.folder_pane();
        pane.focus_view();
        if let Some(position) = position.filter(|&position| position < pane.model().n_items()) {
            pane.reveal(position);
        }
    }

    /// Closes the quick preview when the window shows another tab or
    /// folder than the one it was opened in.
    pub(super) fn keep_quick_preview_in_place(&self) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let place = preview.state.borrow().place.clone();
        let Some((tab, folder)) = place else {
            return;
        };
        let active = self.imp().session.borrow().active_id();
        if active != tab || self.current_uri() != folder {
            self.close_quick_preview();
        }
    }

    /// Shows the item `by` places after the one shown (before, when
    /// negative), selecting it in the list as the list's own arrows do;
    /// at either end nothing changes.
    fn step_quick_preview(&self, by: i32) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        // From where the item is now; if it is gone, from where it was.
        let Some(position) = self.quick_preview_position().or(preview.state.borrow().position) else {
            return;
        };
        let model = self.folder_pane().model();
        let Some(next) = position
            .checked_add_signed(by)
            .filter(|&next| next < model.n_items())
        else {
            return;
        };
        let Some(item) = model.item(next) else {
            return;
        };
        self.folder_pane().select_and_reveal(next);
        self.show_quick_preview_item(next, &item);
        if let Some(card) = preview.layer.card() {
            card.grab_focus();
        }
    }

    /// Opens the item shown, as Enter in the list does, and closes the
    /// quick preview. An item removed since it was shown is not opened,
    /// nor whatever took its place.
    fn open_quick_previewed(&self) {
        let position = self.quick_preview_position();
        self.close_quick_preview();
        if let Some(position) = position {
            self.activate_item(position);
        }
    }

    /// Shows `item`, at `position` in the list: its header at once, and its
    /// contents, read at once too unless the user steps through the items;
    /// then, and for a recording, once it has stayed [`SETTLE`].
    fn show_quick_preview_item(&self, position: u32, item: &FileItem) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        preview.stop();
        let pace = preview.rest.next();
        let entry = item.entry();
        let folder_uri = self.current_uri().unwrap_or_default();
        let rules = self.preview_rules(&folder_uri, std::slice::from_ref(item));
        let target = entry.meta.recent_target.as_deref().unwrap_or(&entry.uri);
        let withheld = !rules.remote_previews && (rules.remote || is_smb_location(target));
        let kind = kind::kind_of(entry, withheld);
        let subtitle = if entry.is_dir {
            entry.type_label.clone()
        } else {
            format!(
                "{} · {}",
                entry.type_label,
                ox_core::format::size_text(entry.size)
            )
        };
        preview.art.set_art(item.art(), HEADER_ICON);
        preview.title.set_text(&entry.name);
        preview.subtitle.set_text(&subtitle);
        preview
            .layer
            .update_property(&[gtk::accessible::Property::Label(&entry.name)]);
        let generation = {
            let mut state = preview.state.borrow_mut();
            state.position = Some(position);
            state.item = Some(item.clone());
            state.kind = Some(kind.clone());
            state.subtitle = subtitle;
            state.generation
        };
        if kind == Kind::Pane {
            self.show_in_preview_pane(item, rules, pace);
            return;
        }
        preview.pane.set_visible(false);
        match kind {
            Kind::Folder => preview.show_icon(item.art(), None),
            Kind::Withheld | Kind::Other => preview.show_icon(item.art(), Some("No preview available.")),
            _ => {
                preview.show_icon(item.art(), None);
                let at_once = pace != Pace::Passing && !matches!(kind, Kind::Video | Kind::Audio);
                if at_once {
                    preview.set_room_shown(false);
                }
                let wait = if at_once { Duration::ZERO } else { SETTLE };
                let window = self.downgrade();
                let item = item.clone();
                let local_only = !rules.remote_previews;
                let timer = glib::timeout_add_local_once(wait, move || {
                    let Some(window) = window.upgrade() else {
                        return;
                    };
                    if let Some(preview) = window.quick_preview() {
                        let icon = at_once.then(|| window.show_quick_icon_later());
                        preview.state.borrow_mut().timer = icon;
                    }
                    window.read_quick_preview(generation, &item, &kind, local_only);
                });
                preview.state.borrow_mut().timer = Some(timer);
            }
        }
    }

    /// Shows the icon of the item shown, kept away so far, if its contents
    /// take longer than [`SETTLE`]: for contents that are there sooner, it
    /// would only flash up.
    fn show_quick_icon_later(&self) -> glib::SourceId {
        let window = self.downgrade();
        glib::timeout_add_local_once(SETTLE, move || {
            let window = window.upgrade();
            if let Some(preview) = window.as_ref().and_then(Self::quick_preview) {
                preview.state.borrow_mut().timer = None;
                preview.set_room_shown(true);
            }
        })
    }

    /// Shows `item` in the Preview pane's own page: its text, rich text,
    /// PDF pages or office document, read and limited as the pane reads
    /// them.
    fn show_in_preview_pane(&self, item: &FileItem, rules: details_pane::PreviewRules, pace: Pace) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let folder_uri = self.current_uri().unwrap_or_default();
        let locations = self.imp().locations.borrow();
        let content = details_pane::pane_content(&PaneFacts {
            selection: std::slice::from_ref(item),
            folder_uri: &folder_uri,
            folder_item_count: 1,
            locations: &locations,
            network: &[],
            known_folders: &[],
            condensed_dates: false,
            preview_rules: rules,
        });
        if pace == Pace::Passing {
            preview.pane.pass_next_page();
        }
        // Given while hidden, the page is asked for once, when shown.
        preview.pane.set_content(&content);
        preview.pane.set_visible(true);
        preview.body.set_visible_child_name(PANE);
        preview.state.borrow_mut().shows = Some(Shows::Pane);
    }

    /// Reads `item`, of `kind`, off the main thread and shows it if it is
    /// still the item of `generation`.
    fn read_quick_preview(&self, generation: u64, item: &FileItem, kind: &Kind, local_only: bool) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        if !preview.is_current(generation) {
            return;
        }
        let cancellable = gio::Cancellable::new();
        preview.state.borrow_mut().cancellable = Some(cancellable.clone());
        let entry = item.entry().clone();
        let uri = entry
            .meta
            .recent_target
            .clone()
            .unwrap_or_else(|| entry.uri.clone());
        let art = item.art();
        let kind = kind.clone();
        let weak = self.downgrade();
        glib::spawn_future_local(async move {
            let still = |window: &glib::WeakRef<BrowserWindow>| still_showing(window, generation);
            if kind == Kind::Archive {
                read_quick_archive(weak, generation, uri, art, local_only).await;
                return;
            }
            if let Some(inside) = ArchiveLocation::from_uri(&uri).filter(|_| kind == Kind::Picture) {
                let source = PictureSource::Archived(inside, local_only);
                read_archived_picture(weak, generation, source, &entry, art, cancellable).await;
                return;
            }
            let Some(path) = readable_path(uri.clone(), local_only).await else {
                if let Some(window) = still(&weak) {
                    if let Some(preview) = window.quick_preview() {
                        preview.show_icon(art, Some("No preview available."));
                    }
                }
                return;
            };
            let Some(window) = still(&weak) else {
                return;
            };
            let Some(preview) = window.quick_preview() else {
                return;
            };
            let (width, height) = preview.room_size();
            let scale = window.scale_factor().max(1);
            match kind {
                Kind::Picture => {
                    let edge = width.max(height) * scale;
                    let source = PictureSource::File(path);
                    read_quick_picture(weak, generation, source, &entry, art, edge, cancellable).await;
                }
                Kind::Video | Kind::Audio => {
                    window.show_quick_player(
                        &path,
                        &uri,
                        kind == Kind::Video,
                        art,
                        (width * scale, height * scale),
                    );
                }
                Kind::Code(key) => {
                    let dark = preview.is_dark();
                    let reading = cancellable.clone();
                    let read = gio::spawn_blocking(move || code::read_code(&path, &key, dark, &reading))
                        .await
                        .ok()
                        .flatten();
                    show_quick_code(&weak, generation, read, art).await;
                }
                Kind::Table(delimiter) => {
                    let reading = cancellable.clone();
                    let read = gio::spawn_blocking(move || table::read_table(&path, delimiter, &reading))
                        .await
                        .ok()
                        .flatten();
                    if let Some(window) = still(&weak) {
                        window.show_quick_table(read, art);
                    }
                }
                Kind::Font => {
                    let colour = preview.text_colour();
                    let reading = cancellable.clone();
                    let read = gio::spawn_blocking(move || {
                        font::read_specimen(&path, width, scale, colour, &reading)
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(window) = still(&weak) {
                        window.show_quick_font(read, art, scale);
                    }
                }
                Kind::Folder | Kind::Withheld | Kind::Other | Kind::Pane | Kind::Archive => {}
            }
        });
    }

    /// Shows `texture`, as large as the room allows and never larger than
    /// it is; `size`, the picture's own size, joins the subtitle.
    fn show_quick_picture(&self, texture: &gdk::Texture, size: Option<(i32, i32)>) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let picture = gtk::Picture::builder()
            .paintable(texture)
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["quick-preview-picture"])
            .build();
        picture.update_property(&[gtk::accessible::Property::Label(&gettext("Preview"))]);
        preview.fill_room(&picture, Shows::Picture);
        if let Some((width, height)) = size {
            preview.add_detail(&format!("{width} × {height}"));
        }
    }

    /// Plays the recording at `path`, which the app's file operations know
    /// as `source`, in a player process of its own, within `size` device
    /// pixels; one that fails shows its icon.
    fn show_quick_player(&self, path: &Path, source: &str, is_video: bool, art: Art, size: (i32, i32)) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let kind = if is_video {
            crate::media_player::Kind::Video
        } else {
            crate::media_player::Kind::Audio
        };
        let pixels = |side: i32| u32::try_from(side.max(1)).unwrap_or(1);
        let stream =
            crate::media_player::PlayerStream::new(path, source, kind, pixels(size.0), pixels(size.1));
        if stream.error().is_some() {
            preview.show_icon(art, Some("No preview available."));
            return;
        }
        let player: gtk::Widget = if is_video {
            gtk::Video::builder()
                .media_stream(&stream)
                .hexpand(true)
                .vexpand(true)
                .build()
                .upcast()
        } else {
            let column = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(MARGIN)
                .valign(gtk::Align::Center)
                .hexpand(true)
                .vexpand(true)
                .build();
            column.append(&ArtImage::new(art, LARGE_ICON));
            column.append(&gtk::MediaControls::new(Some(&stream)));
            column.upcast()
        };
        preview.fill_room(&player, Shows::Player);
        let generation = preview.state.borrow().generation;
        preview.state.borrow_mut().player = Some(stream.clone());
        let window = self.downgrade();
        stream.connect_prepared_notify(move |stream| {
            let Some(window) = window.upgrade() else {
                return;
            };
            let Some(preview) = window
                .quick_preview()
                .filter(|preview| preview.is_current(generation))
            else {
                return;
            };
            let micros = stream.duration();
            if stream.is_prepared() && micros > 0 {
                preview.add_detail(&length_text(micros));
            }
        });
        let window = self.downgrade();
        stream.connect_error_notify(move |stream| {
            let Some(window) = window.upgrade() else {
                return;
            };
            let Some(preview) = window
                .quick_preview()
                .filter(|preview| preview.is_current(generation))
            else {
                return;
            };
            if stream.error().is_some() {
                if let Some(player) = preview.state.borrow_mut().player.take() {
                    player.end();
                }
                preview.show_icon(art, Some("No preview available."));
            }
        });
        // The user asked to see it: it plays, as a previewer's does.
        stream.play();
    }

    /// Shows the coloured code of `buffer`, of the grammar named `syntax`.
    fn show_quick_code(&self, buffer: &gtk::TextBuffer, syntax: &str) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let view = gtk::TextView::builder()
            .buffer(buffer)
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::None)
            .left_margin(MARGIN)
            .right_margin(MARGIN)
            .top_margin(MARGIN / 2)
            .bottom_margin(MARGIN / 2)
            .css_classes(["quick-preview-code"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label(&gettext("Preview"))]);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hexpand(true)
            .vexpand(true)
            .build();
        preview.fill_room(&scroller, Shows::Code);
        preview.add_detail(syntax);
    }

    /// Shows a table, or the icon when it could not be read.
    fn show_quick_table(&self, read: Option<table::Table>, art: Art) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let Some(read) = read.filter(|read| !read.rows.is_empty()) else {
            preview.show_icon(art, Some("No preview available."));
            return;
        };
        let rows = u64::try_from(read.rows.len()).unwrap_or(u64::MAX);
        let mut detail = ox_core::i18n::ngettext("{count} row", "{count} rows", rows)
            .replace("{count}", &ox_core::format::group_digits(rows));
        if read.truncated {
            detail = ox_core::i18n::format_message("First {rows}", &[("rows", &detail)]);
        }
        preview.fill_room(&table::table_view(read), Shows::Table);
        preview.add_detail(&detail);
    }

    /// Shows a font's specimen, or the icon when it is no font.
    fn show_quick_font(&self, specimen: Option<font::Specimen>, art: Art, scale: i32) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        let Some(specimen) = specimen else {
            preview.show_icon(art, Some("No preview available."));
            return;
        };
        let (Ok(width), Ok(height)) = (i32::try_from(specimen.width), i32::try_from(specimen.height)) else {
            return;
        };
        let texture = gdk::MemoryTexture::new(
            width,
            height,
            gdk::MemoryFormat::R8g8b8a8Premultiplied,
            &glib::Bytes::from_owned(specimen.pixels),
            usize::try_from(specimen.width).unwrap_or(0) * 4,
        );
        let picture = gtk::Picture::builder()
            .paintable(&texture)
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(false)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .width_request(width / scale.max(1))
            .height_request(height / scale.max(1))
            .build();
        picture.update_property(&[gtk::accessible::Property::Label(&specimen.name)]);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&picture)
            .hexpand(true)
            .vexpand(true)
            .build();
        preview.fill_room(&scroller, Shows::Font);
        preview.add_detail(&specimen.name);
    }

    /// Shows what an archive holds, or its icon when it could not be read.
    fn show_quick_archive(&self, listing: Option<&ox_core::archive::ArchiveListing>, art: Art) {
        let Some(preview) = self.quick_preview() else {
            return;
        };
        preview.state.borrow_mut().listing = None;
        let Some(listing) = listing else {
            preview.show_icon(art, Some("No preview available."));
            return;
        };
        preview.fill_room(&archive::archive_view(listing), Shows::Archive);
    }

    /// The name of the item the quick preview shows, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_name(&self) -> Option<String> {
        let preview = self.quick_preview()?;
        let state = preview.state.borrow();
        state.item.as_ref().map(|item| item.entry().name.clone())
    }

    /// What the quick preview chose to show, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_kind(&self) -> Option<&'static str> {
        let preview = self.quick_preview()?;
        let state = preview.state.borrow();
        state.kind.as_ref().map(Kind::name)
    }

    /// What the quick preview's body shows now, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_shows(&self) -> Option<Shows> {
        self.quick_preview()?.state.borrow().shows
    }

    /// Whether the quick preview keeps its item's icon away for now, for
    /// tests.
    #[cfg(test)]
    pub(super) fn quick_preview_keeps_icon_away(&self) -> bool {
        let held = self
            .quick_preview()
            .and_then(|preview| preview.room.first_child());
        held.is_some_and(|held| held.opacity() < 1.0)
    }

    /// The code the quick preview shows, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_code(&self) -> Option<gtk::TextBuffer> {
        let room = self.quick_preview()?.room.first_child()?;
        let scroller = room.downcast::<gtk::ScrolledWindow>().ok()?;
        Some(scroller.child()?.downcast::<gtk::TextView>().ok()?.buffer())
    }

    /// The quick preview's subtitle, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_subtitle(&self) -> String {
        self.quick_preview()
            .map(|preview| preview.subtitle.text().to_string())
            .unwrap_or_default()
    }

    /// The Preview pane inside the quick preview, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_pane(&self) -> Option<DetailsPane> {
        self.quick_preview().map(|preview| preview.pane.clone())
    }

    /// The quick preview's Close button, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_close_button(&self) -> Option<gtk::Button> {
        self.quick_preview().map(|preview| preview.close.clone())
    }

    /// The quick preview's layer, for tests.
    #[cfg(test)]
    pub(super) fn quick_preview_layer(&self) -> Option<QuickPreviewLayer> {
        self.quick_preview().map(|preview| preview.layer.clone())
    }
}

/// The window, while its quick preview still shows the item of
/// `generation`.
fn still_showing(window: &glib::WeakRef<BrowserWindow>, generation: u64) -> Option<BrowserWindow> {
    window.upgrade().filter(|window| {
        window
            .quick_preview()
            .is_some_and(|preview| preview.is_current(generation))
    })
}

/// Shows coloured `code` if the quick preview still shows the item of
/// `generation`, or the icon when it was no text. The colours are put on in
/// turns of [`COLOUR_TURN`], those of the first lines before the code shows.
async fn show_quick_code(
    weak: &glib::WeakRef<BrowserWindow>,
    generation: u64,
    code: Option<code::Coloured>,
    art: Art,
) {
    let Some(code) = code else {
        if let Some(preview) = still_showing(weak, generation)
            .as_ref()
            .and_then(BrowserWindow::quick_preview)
        {
            preview.show_icon(art, Some("No preview available."));
        }
        return;
    };
    if still_showing(weak, generation).is_none() {
        return;
    }
    let mut painter = code::Painter::new(&code);
    let first = painter.runs_in_lines(FIRST_LINES);
    let mut shown = false;
    loop {
        let turn = Instant::now();
        let end = if shown { code.runs.len() } else { first };
        while painter.painted() < end && turn.elapsed() < COLOUR_TURN {
            painter.paint_next();
        }
        if painter.painted() >= end && !shown {
            let Some(window) = still_showing(weak, generation) else {
                return;
            };
            window.show_quick_code(painter.buffer(), &code.syntax);
            shown = true;
        }
        if painter.painted() >= code.runs.len() {
            return;
        }
        next_turn().await;
        if still_showing(weak, generation).is_none() {
            return;
        }
    }
}

/// Lets the main loop take input and draw a frame first, and goes on before
/// a text view lays out what is not on screen, so that is done once, with
/// its colours.
async fn next_turn() {
    glib::SourceFuture::new(|done| {
        let mut done = Some(done);
        glib::idle_source_new(None, COLOUR_PRIORITY.into(), move || {
            if let Some(done) = done.take() {
                let _ = done.send(());
            }
            glib::ControlFlow::Break
        })
    })
    .await;
}

/// Lists what the archive at `uri` holds and shows it if the quick
/// preview still shows the item of `generation`; with `local_only`
/// (network previews off), only an archive on no network file system.
async fn read_quick_archive(
    weak: glib::WeakRef<BrowserWindow>,
    generation: u64,
    uri: String,
    art: Art,
    local_only: bool,
) {
    let cancellation = ox_core::transfer::Cancellation::new();
    if let Some(preview) = still_showing(&weak, generation)
        .as_ref()
        .and_then(BrowserWindow::quick_preview)
    {
        preview.state.borrow_mut().listing = Some(cancellation.clone());
    }
    let allowed = !local_only || readable_path(uri.clone(), true).await.is_some();
    let listing = if allowed {
        archive::list_archive(uri, cancellation).await
    } else {
        None
    };
    if let Some(window) = still_showing(&weak, generation) {
        window.show_quick_archive(listing.as_ref(), art);
    }
}

/// Where the quick preview reads a picture from.
enum PictureSource {
    /// The file at a path.
    File(PathBuf),
    /// Inside an archive; with `true` (network previews off), only one on no
    /// network file system.
    Archived(ArchiveLocation, bool),
}

impl PictureSource {
    /// The picture decoded to fit `edge` pixels square. Blocks.
    fn decode(&self, edge: i32, cancellable: &gio::Cancellable) -> Option<picture_guard::Decoded> {
        match self {
            Self::File(path) => {
                let file = open_plain_file(path)?;
                picture_guard::decode_file_to_fit(file, edge, edge, Limits::DISPLAY, Some(cancellable)).ok()
            }
            Self::Archived(inside, local_only) => {
                crate::archive_view::decode_archive_picture(inside, *local_only, (edge, edge), cancellable)
                    .ok()
            }
        }
    }
}

/// Shows the picture of `source`, `entry`'s, inside an archive, as large as
/// the quick preview's room, if it still shows the item of `generation`.
async fn read_archived_picture(
    weak: glib::WeakRef<BrowserWindow>,
    generation: u64,
    source: PictureSource,
    entry: &ox_core::entry::Entry,
    art: Art,
    cancellable: gio::Cancellable,
) {
    let edge = still_showing(&weak, generation).and_then(|window| {
        let (width, height) = window.quick_preview()?.room_size();
        Some(width.max(height) * window.scale_factor().max(1))
    });
    if let Some(edge) = edge {
        read_quick_picture(weak, generation, source, entry, art, edge, cancellable).await;
    }
}

/// Decodes the picture of `source`, `entry`'s, to fit `edge` device pixels,
/// within the app's limits for pictures, and shows it if the quick preview
/// still shows the item of `generation`. A type gdk-pixbuf cannot read here
/// (HEIC, AVIF, a camera's raw file) is asked of the desktop's thumbnailer,
/// in its sandbox; with neither, the item's icon `art` shows.
async fn read_quick_picture(
    weak: glib::WeakRef<BrowserWindow>,
    generation: u64,
    source: PictureSource,
    entry: &ox_core::entry::Entry,
    art: Art,
    edge: i32,
    cancellable: gio::Cancellable,
) {
    let reading = cancellable.clone();
    let decoded = gio::spawn_blocking(move || {
        let decoded = source.decode(edge, &reading)?;
        Some((
            gdk::Texture::for_pixbuf(&decoded.pixbuf),
            decoded.width,
            decoded.height,
        ))
    })
    .await
    .ok()
    .flatten();
    if let Some((texture, width, height)) = decoded {
        if let Some(window) = still_showing(&weak, generation) {
            window.show_quick_picture(&texture, Some((width, height)));
        }
        return;
    }
    // No thumbnail job for an item no longer shown.
    if cancellable.is_cancelled() || still_showing(&weak, generation).is_none() {
        return;
    }
    let thumbnail = match crate::thumbnails::PreviewRequest::for_entry(entry, THUMBNAIL_EDGE) {
        Some(request) => crate::thumbnails::preview(request).await,
        None => None,
    };
    let Some(window) = still_showing(&weak, generation) else {
        return;
    };
    match (thumbnail, window.quick_preview()) {
        (Some(texture), _) => window.show_quick_picture(&texture, None),
        (None, Some(preview)) => preview.show_icon(art, Some("No preview available.")),
        (None, None) => {}
    }
}

/// A recording's length as a clock: `m:ss`, or `h:mm:ss` from an hour.
fn length_text(micros: i64) -> String {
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
    fn a_recordings_length_reads_as_a_clock() {
        assert_eq!(length_text(65_000_000), "1:05");
        assert_eq!(length_text(3_725_000_000), "1:02:05");
    }
}
