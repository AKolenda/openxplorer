// SPDX-License-Identifier: AGPL-3.0-only
//! The details pane, laid out as Windows 11 Explorer's Details pane
//! (View > Show > Details pane, Alt+Shift+P; PROP-009).
//!
//! From top to bottom: a large preview of the selection (the picture
//! itself for a photo, a document's thumbnail, a player for a recording,
//! else the large icon), its small icon and name, the Share button, a
//! "Details" heading over the name and value rows, and the Properties
//! button. What the pane says is computed by [`pane_content`]
//! ([`content`]); a photo's, video's or audio file's own rows are read by
//! Properties' metadata reader ([`metadata`]) without holding up the
//! rest; the content preview is [`media`], and the divider under it, which
//! makes it taller or shorter, [`preview_divider`]; the pane's left edge,
//! which makes it wider or narrower, is [`width_edge`]. This module draws
//! it.
//!
//! [`DetailsPane`] is a widget subclass whose static tree is the template
//! `resources/ui/details-pane.ui`. This module adds what a template cannot
//! express: the glyphs, the window actions of the buttons and the
//! Details rows, one per property shown. As in Windows, the pane has no
//! close button: View > Details pane, the command bar's Details toggle
//! and Alt+Shift+P show and hide it.

mod content;
mod contents;
mod drive;
mod kept_pictures;
mod media;
mod metadata;
mod options_menu;
mod player;
mod preview_divider;
mod preview_page;
mod rich_text;
mod width_edge;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use ox_core::settings::DetailsPaneOptions;

use crate::folder_view::item::FileItem;
use crate::icons::{self, Art, ArtImage, Icon};

use super::window_action::WindowAction;

pub(super) use content::{describe_tiles, pane_content, PaneFacts};
use content::{PaneContent, Preview};
#[cfg(feature = "fuzzing")]
pub(crate) use preview_page::fuzz_text;
pub(super) use preview_page::{break_long_lines, PreviewRules};
#[cfg(feature = "fuzzing")]
pub(crate) use rich_text::fuzz_rtf;
pub(super) use width_edge::{LEAST_WIDTH as LEAST_PANE_WIDTH, MOST_WIDTH as MOST_PANE_WIDTH};

/// What the pane at the right shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PaneMode {
    /// The Details pane: the preview, the name, Share, the Details rows
    /// and Properties.
    #[default]
    Details,
    /// The Preview pane: the preview alone.
    Preview,
}

/// Width of the pane (`.details` in `v2.0.0:desktop/ui/style.css`).
pub(super) const PANE_WIDTH: i32 = 262;

/// The pane's left border (`.details` in `details-pane.css`), which its
/// width request includes and its content does not.
pub(super) const PANE_BORDER: i32 = 1;

/// The large icon of the preview, when there is no picture of the
/// content: Windows shows its jumbo icon there.
const PREVIEW_SIZE: i32 = 96;

/// The size of each picture stacked for several selected items.
const STACKED_SIZE: i32 = 80;

/// How far each picture of the stack sits from the one in front of it.
const STACK_STEP: i32 = 10;

/// The small icon beside the name.
const SMALL_ART: i32 = 32;

/// The glyphs in the pane's buttons.
const SMALL_GLYPH: i32 = 16;

/// The narrowest the names column is, so every value starts at one line.
const PROPERTY_NAME_WIDTH: i32 = 88;
/// The Details column of the names.
const NAME_COLUMN: i32 = 0;
/// The Details column of the values.
const VALUE_COLUMN: i32 = 1;

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use ox_core::settings::DetailsPaneOptions;

    use crate::folder_view::item::FileItem;
    use crate::icons::ArtImage;
    use crate::resizer_control::ResizerControl;

    /// Private state of [`super::DetailsPane`]: the template's widgets
    /// that change with the selection.
    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(file = "../../resources/ui/details-pane.ui")]
    pub(crate) struct DetailsPane {
        /// The pane's one child: the Details column, or the Preview
        /// pane's contents. Bound so that `dispose_template` unparents it
        /// with the pane.
        #[template_child]
        pub(super) pages: TemplateChild<gtk::Stack>,
        /// The Details column, which scrolls.
        #[template_child]
        pub(super) scroller: TemplateChild<gtk::ScrolledWindow>,
        /// The Preview pane's contents (`contents.rs`).
        pub(super) contents: std::cell::OnceCell<super::contents::Contents>,
        /// What the Preview pane shows, which a redraw for the same item
        /// keeps; `None` shows the Details column.
        pub(super) shown_page: RefCell<Option<super::preview_page::PreviewPage>>,
        /// What the Preview pane was last asked to show, also while it was
        /// hidden, which it reads as soon as it is shown again.
        pub(super) wanted_page: RefCell<Option<super::preview_page::PreviewPage>>,
        /// Counts the pages shown, so a read for an earlier selection is
        /// dropped.
        pub(super) page_generation: Cell<u64>,
        /// The room the Preview pane's page was read for, in logical
        /// pixels: a picture's longest side, or a document's width.
        pub(super) page_read_size: Cell<i32>,
        /// Cancels the read of the page shown.
        pub(super) page_cancellation: RefCell<Option<gtk::gio::Cancellable>>,
        /// The wait before the page shown is read.
        pub(super) page_timer: RefCell<Option<glib::SourceId>>,
        /// The art or glyph at the top.
        #[template_child]
        pub(super) preview: TemplateChild<ArtImage>,
        /// The area around the art, which a content preview takes over
        /// (PROP-011).
        #[template_child]
        pub(super) preview_area: TemplateChild<gtk::CenterBox>,
        /// The preview with the divider over its bottom edge.
        #[template_child]
        pub(super) preview_room: TemplateChild<gtk::Overlay>,
        /// The divider under the preview (`preview_divider.rs`).
        #[template_child]
        pub(super) preview_handle: TemplateChild<ResizerControl>,
        /// The preview's height the user chose, in this pane: the saved
        /// one, or one being moved to; `None` while it is as tall as its
        /// content needs.
        pub(super) chosen_preview_height: Cell<Option<i32>>,
        /// The preview's height the settings keep, as last seen.
        pub(super) saved_preview_height: Cell<Option<i32>>,
        /// This pane sent a height to be saved and waits for the settings
        /// to answer with it.
        pub(super) awaits_preview_height: Cell<bool>,
        /// The height this pane last sent to be saved.
        pub(super) sent_preview_height: Cell<Option<i32>>,
        /// While the divider is dragged: where in the pane the drag began
        /// and the preview's height then.
        pub(super) divider_drag: Cell<Option<(f64, i32)>>,
        /// The press under way is a double-click's second, which returned
        /// the preview to its content's height: its drag moves nothing.
        pub(super) resetting_preview: Cell<bool>,
        /// The wait before a height the keys moved to is saved.
        pub(super) preview_height_save: RefCell<Option<glib::SourceId>>,
        /// The wait before the preview is fitted to a new pane height.
        pub(super) preview_fit: RefCell<Option<glib::SourceId>>,
        /// The most height the picture shown was decoded for.
        pub(super) decoded_room: Cell<i32>,
        /// The most width the picture shown was decoded for.
        pub(super) decoded_width: Cell<i32>,
        /// The width the user gave the pane, as it is drawn while there is
        /// room: its natural width, never its least, so a wide pane never
        /// keeps the window from narrowing.
        pub(super) natural_width: Cell<Option<i32>>,
        /// The pane's left edge (`width_edge.rs`).
        #[template_child]
        pub(super) width_handle: TemplateChild<ResizerControl>,
        /// The pane's width the user chose, in this window: the saved one,
        /// or one being moved to; `None` while the window's size sets it.
        pub(super) chosen_width: Cell<Option<i32>>,
        /// The pane's width the settings keep, as last seen.
        pub(super) saved_width: Cell<Option<i32>>,
        /// This pane sent a width to be saved and waits for the settings
        /// to answer with it.
        pub(super) awaits_width: Cell<bool>,
        /// The width this pane last sent to be saved.
        pub(super) sent_width: Cell<Option<i32>>,
        /// While the edge is dragged: where across the window the drag
        /// began and the pane's width then.
        pub(super) width_drag: Cell<Option<(f64, i32)>>,
        /// The press under way is a double-click's second, which returned
        /// the pane to the window's width: its drag moves nothing.
        pub(super) resetting_width: Cell<bool>,
        /// The wait before a width the keys moved to is saved.
        pub(super) width_save: RefCell<Option<glib::SourceId>>,
        /// The row of the small icon and the name.
        #[template_child]
        pub(super) title_row: TemplateChild<gtk::Box>,
        /// The small icon beside the name.
        #[template_child]
        pub(super) small_art: TemplateChild<ArtImage>,
        /// Windows' hint box, with nothing selected.
        #[template_child]
        pub(super) hint_row: TemplateChild<gtk::Box>,
        /// The (i) glyph of [`Self::hint_row`].
        #[template_child]
        pub(super) hint_glyph: TemplateChild<gtk::Image>,
        /// The "Details" heading over the rows.
        #[template_child]
        pub(super) details_heading: TemplateChild<gtk::Label>,
        /// The item's name, "N items selected" or "N items".
        #[template_child]
        pub(super) name: TemplateChild<gtk::Label>,
        /// Shares the selected files (win.share).
        #[template_child]
        pub(super) share_button: TemplateChild<gtk::Button>,
        /// The glyph of [`Self::share_button`].
        #[template_child]
        pub(super) share_glyph: TemplateChild<gtk::Image>,
        /// The Details rows.
        #[template_child]
        pub(super) properties: TemplateChild<gtk::Grid>,
        /// Opens Properties (win.properties).
        #[template_child]
        pub(super) properties_button: TemplateChild<gtk::Button>,
        /// The glyph of [`Self::properties_button`].
        #[template_child]
        pub(super) properties_glyph: TemplateChild<gtk::Image>,
        /// The small icon shows beside the name.
        pub(super) small_icon: Cell<bool>,
        /// The hint box shows in place of the Details rows.
        pub(super) shows_hint: Cell<bool>,
        /// The window can share the selection.
        pub(super) share_offered: Cell<bool>,
        /// Some item is selected, which Share would share.
        pub(super) has_selection: Cell<bool>,
        /// The file rows of the content shown.
        pub(super) base_rows: RefCell<Vec<super::content::Property>>,
        /// The drive selected on This PC whose space is read, if any.
        pub(super) drive: RefCell<Option<String>>,
        /// Its space rows, once read.
        pub(super) drive_rows: RefCell<Vec<super::content::Property>>,
        /// Counts the drives measured, so an answer for an earlier one is
        /// dropped.
        pub(super) drive_generation: Cell<u64>,
        /// The selected file's own details, read by the reader.
        pub(super) metadata: super::metadata::MetadataState,
        /// Counts the content shown, so a preview read for an earlier
        /// selection is dropped.
        pub(super) media_generation: Cell<u64>,
        /// The content preview shown, which a redraw for the same item
        /// keeps (PROP-011).
        pub(super) shown_media: RefCell<Option<super::content::MediaPreview>>,
        /// The wait for the selection to rest before its content preview
        /// is read.
        pub(super) media_timer: RefCell<Option<glib::SourceId>>,
        /// Cancels the read of the content preview shown.
        pub(super) media_cancellation: RefCell<Option<gtk::gio::Cancellable>>,
        /// The last photos shown, dropped with the pane.
        pub(super) kept_pictures: RefCell<super::kept_pictures::KeptPictures>,
        /// Tells where the details of the photo at this address, whose
        /// preview is read, come from.
        pub(super) details_wait: RefCell<Option<(String, super::kept_pictures::DetailsWait)>>,
        /// Whether the user stops on the items whose contents, or Preview
        /// pane pages, are shown.
        pub(super) media_rest: crate::window::selection_rest::SelectionRest,
        pub(super) page_rest: crate::window::selection_rest::SelectionRest,
        /// How many content previews were read, for tests.
        #[cfg(test)]
        pub(super) media_reads: Cell<u32>,
        /// How many Preview pane pages were read, and how long the last one
        /// waited, for tests.
        #[cfg(test)]
        pub(super) page_reads: Cell<u32>,
        #[cfg(test)]
        pub(super) page_wait: Cell<std::time::Duration>,
        /// The player of the recording shown, in its own process.
        pub(super) player: RefCell<Option<crate::media_player::PlayerStream>>,
        /// The app stopped the last player before changing its file: the
        /// next one waits for Play, even with auto-play on, so a folder's
        /// change never starts a recording again in mid-playback.
        pub(super) holds_auto_play: Cell<bool>,
        /// The Preview pane shows the item's icon in place of its
        /// contents (Folder Options' "Show preview handlers in preview
        /// pane" off).
        pub(super) hides_media: Cell<bool>,
        /// The Details rows the preview added: Dimensions, Length.
        pub(super) media_rows: RefCell<Vec<(&'static str, String)>>,
        /// The pane's options, as saved (PROP-010).
        pub(super) options: RefCell<DetailsPaneOptions>,
        /// The pane has no options menu, and its options are the
        /// defaults, as Windows' pane (Settings > Files & folders >
        /// "Details pane options menu" off).
        pub(super) without_options_menu: Cell<bool>,
        /// Whether the pane shows the details or only the preview.
        pub(super) mode: Cell<super::PaneMode>,
        /// What the pane shows can have Properties opened.
        pub(super) has_properties: Cell<bool>,
        /// The pane's accessible name: "Details pane" or "Preview pane".
        pub(super) title: RefCell<String>,
        /// The item under the pointer, which the pane describes while it
        /// follows the pointer.
        pub(super) hovered: RefCell<Option<FileItem>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DetailsPane {
        const NAME: &'static str = "OxDetailsPane";
        type Type = super::DetailsPane;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            ArtImage::ensure_type();
            ResizerControl::ensure_type();
            klass.bind_template();
        }

        fn instance_init(pane: &glib::subclass::InitializingObject<Self>) {
            pane.init_template();
        }
    }

    impl ObjectImpl for DetailsPane {
        fn constructed(&self) {
            self.parent_constructed();
            crate::i18n::translate_template(&*self.obj(), "details-pane.ui");
            let pane = self.obj();
            pane.set_width(super::PANE_WIDTH);
            pane.build_contents();
            pane.show_glyphs();
            pane.bind_actions();
            pane.show_placeholder();
            pane.set_mode(super::PaneMode::Details);
            pane.attach_options_menu();
            pane.install_preview_divider();
            pane.install_width_edge();
            pane.release_text_fields_on_click();
            // A pane shown again catches up with the selection, whose
            // preview was not read while it was hidden.
            // It waits for the main loop: the pane is shown while the
            // window is laid out for a new width.
            pane.connect_visible_notify(|pane| {
                if !pane.is_visible() {
                    // Closed, or hidden by a narrow window: nothing goes on
                    // reading for it (a PDF's next pages, say). What it
                    // was asked to show stays wanted, and is read again
                    // once it is shown.
                    pane.forget_page();
                    pane.show_media(None);
                    pane.imp().media_rest.forget();
                    pane.imp().page_rest.forget();
                    pane.imp().kept_pictures.borrow_mut().clear();
                    return;
                }
                // The page it was given while hidden, at once: the window
                // may have asked before the pane was shown (Alt+P with no
                // pane open), or while a narrow window hid it.
                let wanted = pane.imp().wanted_page.borrow().clone();
                pane.show_page(wanted.as_ref());
                let pane = pane.downgrade();
                glib::idle_add_local_once(move || {
                    let window = pane.upgrade().and_then(|pane| pane.root());
                    if let Some(window) = window.and_downcast::<super::super::BrowserWindow>() {
                        window.update_details_pane();
                    }
                });
            });
        }

        fn dispose(&self) {
            self.obj().stop_reading();
            self.obj().stop_media_reading();
            self.kept_pictures.borrow_mut().clear();
            self.obj().stop_divider();
            self.obj().stop_width_edge();
            self.dispose_template();
        }
    }

    /// The pane lays its pages and its edge over each other, as a
    /// `GtkBinLayout` would, but measures itself, as a layout manager
    /// would leave no room for the natural width the user gave it: its
    /// natural width is that one, or else its width request, so the row
    /// it is in ([`super::super::pane_row`]) draws it at that width.
    impl WidgetImpl for DetailsPane {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let widget = self.obj();
            let (mut least, mut natural) = (0, 0);
            for child in std::iter::successors(widget.first_child(), WidgetExt::next_sibling) {
                if child.should_layout() {
                    let (child_least, child_natural, _, _) = child.measure(orientation, for_size);
                    least = least.max(child_least);
                    natural = natural.max(child_natural);
                }
            }
            if orientation == gtk::Orientation::Horizontal {
                // GTK raises both to the width request.
                // A chosen width counts the pane's border, as a width
                // request does; GTK adds the border to what is measured.
                natural = self
                    .natural_width
                    .get()
                    .map_or(least, |chosen| (chosen - super::PANE_BORDER).max(least));
            }
            (least, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let widget = self.obj();
            for child in std::iter::successors(widget.first_child(), WidgetExt::next_sibling) {
                if child.should_layout() {
                    child.allocate(width, height, baseline, None);
                }
            }
        }
    }
}

glib::wrapper! {
    /// The details pane, shown beside the folder pane.
    pub(crate) struct DetailsPane(ObjectSubclass<imp::DetailsPane>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DetailsPane {
    /// A click in the pane takes the keyboard out of the search box or
    /// the address being typed, before what was clicked takes it itself
    /// if it does (`home_page::release_text_field`).
    fn release_text_fields_on_click(&self) {
        let click = gtk::GestureClick::new();
        click.set_button(gtk::gdk::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(|gesture, _, _, _| {
            if let Some(pane) = gesture.widget() {
                super::home_page::release_text_field(&pane);
            }
        });
        self.add_controller(click);
    }

    /// Shows the glyphs the template leaves empty.
    fn show_glyphs(&self) {
        let imp = self.imp();
        icons::set_icon(&imp.share_glyph, Icon::Share, SMALL_GLYPH);
        // Windows' pane draws Properties with a wrench, as its "…" menu
        // does.
        icons::set_icon(&imp.properties_glyph, Icon::Wrench, SMALL_GLYPH);
        icons::set_icon(&imp.hint_glyph, Icon::Info, SMALL_GLYPH);
    }

    /// Gives each button its window action.
    fn bind_actions(&self) {
        let imp = self.imp();
        WindowAction::Share.assign_to(&*imp.share_button);
        WindowAction::Properties.assign_to(&*imp.properties_button);
    }

    /// Shows the folder art a pane shows before its first [`Self::set_content`].
    fn show_placeholder(&self) {
        let imp = self.imp();
        imp.preview.set_art(Art::Folder, PREVIEW_SIZE);
        imp.small_art.set_art(Art::Folder, SMALL_ART);
        imp.share_button.set_visible(false);
    }

    /// Makes the pane `width` pixels wide ([`PANE_WIDTH`], or less in a
    /// narrower window). A width the user chose is the pane's natural
    /// width over a least of [`LEAST_PANE_WIDTH`], so the window can still
    /// narrow before the pane is fitted to it.
    pub(super) fn set_width(&self, width: i32) {
        let imp = self.imp();
        let (least, natural) = match self.chosen_width() {
            Some(_) => (LEAST_PANE_WIDTH, Some(width)),
            None => (width, None),
        };
        if self.width_request() == least && imp.natural_width.get() == natural {
            return;
        }
        imp.natural_width.set(natural);
        self.set_width_request(least);
        self.queue_resize();
        // A picture as wide as the pane is fitted to the new width at
        // once, or it would hold the pane at the old one.
        self.fit_preview();
        self.announce_width();
    }

    /// The width the pane is given ([`Self::set_width`]), whether or not
    /// it has been laid out at it yet.
    pub(super) fn target_width(&self) -> i32 {
        self.imp()
            .natural_width
            .get()
            .unwrap_or_else(|| self.width_request())
    }

    /// The pane's options: the saved ones, or the defaults while the
    /// pane has no options menu.
    pub(super) fn options(&self) -> DetailsPaneOptions {
        if self.imp().without_options_menu.get() {
            return DetailsPaneOptions::default();
        }
        self.imp().options.borrow().clone()
    }

    /// Whether a right-click opens the options menu.
    pub(super) fn offers_options_menu(&self) -> bool {
        !self.imp().without_options_menu.get()
    }

    /// Offers the options menu, with the saved options, or neither, as
    /// Settings asks; true when that changed.
    pub(super) fn set_offers_options_menu(&self, offered: bool) -> bool {
        let changed = self.imp().without_options_menu.replace(!offered) == offered;
        if changed && !offered {
            self.close_options_menu();
        }
        if changed && !self.options().follow_hover {
            self.imp().hovered.replace(None);
        }
        changed
    }

    /// Takes the saved `options`.
    pub(super) fn set_options(&self, options: DetailsPaneOptions) {
        self.imp().options.replace(options);
    }

    /// Takes `options` from the pane's menu, and has the window save them
    /// and redraw the pane.
    fn change_options(&self, options: DetailsPaneOptions) {
        self.set_options(options.clone());
        if !options.follow_hover {
            self.imp().hovered.replace(None);
        }
        if let Some(window) = self.root().and_downcast::<super::BrowserWindow>() {
            window.details_options_changed(options);
        }
    }

    /// Remembers the item under the pointer; true when it changed.
    pub(super) fn set_hovered(&self, item: Option<FileItem>) -> bool {
        let changed = *self.imp().hovered.borrow() != item;
        if changed {
            self.imp().hovered.replace(item);
        }
        changed
    }

    /// The item the pane describes instead of the selection: the one
    /// under the pointer, while it follows the pointer.
    pub(super) fn hovered(&self) -> Option<FileItem> {
        let following = self.options().follow_hover;
        following.then(|| self.imp().hovered.borrow().clone()).flatten()
    }

    /// Shows the selection's details, or only its preview, as Windows 11's
    /// Details pane and Preview pane do in the same place (VIEW-070).
    /// Like Windows' panes, neither has a heading or a close button: its
    /// accessible name says which pane it is.
    pub(super) fn set_mode(&self, mode: PaneMode) {
        let imp = self.imp();
        imp.mode.set(mode);
        let title = match mode {
            PaneMode::Details => ox_core::i18n::gettext("Details pane"),
            PaneMode::Preview => ox_core::i18n::gettext("Preview pane"),
        };
        self.update_property(&[gtk::accessible::Property::Label(&title)]);
        // The scroller is where Tab from the file list lands; a screen
        // reader names it as the pane rather than saying nothing.
        imp.scroller
            .update_property(&[gtk::accessible::Property::Label(&title)]);
        imp.title.replace(title);
        if mode == PaneMode::Details {
            self.show_page(None);
        } else {
            imp.kept_pictures.borrow_mut().clear();
        }
        self.show_mode();
    }

    /// Whether the pane shows the Details or only the preview.
    pub(super) fn mode(&self) -> PaneMode {
        self.imp().mode.get()
    }

    /// Makes the Preview pane show the item's icon in place of its
    /// contents with `hide`, as Windows does with "Show preview handlers
    /// in preview pane" off; true when that changed, so the content is
    /// shown again.
    pub(super) fn set_hides_media(&self, hide: bool) -> bool {
        self.imp().hides_media.replace(hide) != hide
    }

    /// Shows what the mode and the content call for under the preview:
    /// nothing in the Preview pane; in the Details pane the name (with the
    /// small icon for a file), then Share, the Details rows and
    /// Properties as the selection allows, or the hint box with nothing
    /// selected.
    fn show_mode(&self) {
        let imp = self.imp();
        let details = imp.mode.get() == PaneMode::Details;
        let hint = imp.shows_hint.get();
        imp.title_row.set_visible(details);
        // Only the Details pane's preview has a divider under it; the
        // Preview pane's is as tall as its content needs.
        imp.preview_handle.set_visible(details);
        self.fit_preview();
        imp.small_art.set_visible(imp.small_icon.get());
        imp.hint_row.set_visible(details && hint);
        self.show_heading();
        imp.properties.set_visible(details && !hint);
        self.show_share();
        imp.properties_button
            .set_visible(details && imp.has_properties.get());
    }

    /// Whether the pane shows the Details rows, for tests.
    #[cfg(test)]
    pub(super) fn shows_properties(&self) -> bool {
        self.imp().properties.is_visible()
    }

    /// Whether the pane shows the preview, for tests.
    #[cfg(test)]
    pub(super) fn shows_preview(&self) -> bool {
        self.imp().preview_area.is_visible()
    }

    /// The scroller that holds the pane's contents, for tests.
    #[cfg(test)]
    pub(super) fn scroller(&self) -> gtk::ScrolledWindow {
        self.imp().scroller.get()
    }

    /// The pane's accessible name, for tests.
    #[cfg(test)]
    pub(super) fn title_text(&self) -> String {
        self.imp().title.borrow().clone()
    }

    /// Shows `content`.
    pub(super) fn set_content(&self, content: &PaneContent) {
        let imp = self.imp();
        if let Preview::Art(art) = content.preview {
            imp.preview.set_art(art, PREVIEW_SIZE);
        }
        imp.small_art.set_art(content.preview.art(), SMALL_ART);
        imp.name.set_text(&content.name);
        imp.has_selection
            .set(content.subject == content::Subject::Selection);
        imp.has_properties.set(content.has_properties);
        self.aim_properties_button(content.properties_of.as_deref());
        imp.small_icon.set(content.small_icon);
        imp.shows_hint.set(content.hint);
        self.show_mode();
        imp.base_rows.replace(content.properties.clone());
        self.follow_drive(content.measures_drive.as_deref());
        self.follow_metadata(content.metadata.as_ref());
        self.redraw_properties();
        let preview_only = imp.mode.get() == PaneMode::Preview;
        // The Preview pane shows the file's contents, as Windows' does,
        // unless "Show preview handlers in preview pane" is off; a
        // recording keeps the player of the column.
        let page = (preview_only && !imp.hides_media.get()).then_some(&content.page);
        let in_column = page.is_none_or(|page| *page == preview_page::PreviewPage::Media);
        self.show_page(page);
        let media = content
            .media
            .as_ref()
            .filter(|_| !(preview_only && imp.hides_media.get()) && in_column);
        self.show_media(media);
        // After the media, which puts the art back when it has none.
        match &content.preview {
            Preview::Art(_) => {
                if imp.shown_media.borrow().is_none() {
                    self.set_preview_widget(None);
                }
            }
            Preview::Stack(arts) => self.set_preview_widget(Some(&stacked_art(arts))),
        }
    }

    /// Makes Properties open the Properties of `location`, a drive
    /// selected on This PC, or else of the selection. The button lets go
    /// of its action while its target changes: GTK checks an action's
    /// parameter against the target at each change and warns while they
    /// differ.
    fn aim_properties_button(&self, location: Option<&str>) {
        let button = &*self.imp().properties_button;
        let (action, target) = match location {
            Some(uri) => (WindowAction::PropertiesOf, Some(uri.to_variant())),
            None => (WindowAction::Properties, None),
        };
        let name = action.detailed_name();
        if button.action_name().as_deref() == Some(name.as_str()) && button.action_target_value() == target {
            return;
        }
        button.set_action_name(None);
        button.set_action_target_value(target.as_ref());
        button.set_action_name(Some(&name));
    }

    /// Shows Share while the window can share the selection (CMD-037):
    /// the desktop can share, and the selection is files it can attach.
    /// Unlike the command bar, which keeps a disabled Share, the pane
    /// leaves it out for a folder.
    pub(super) fn offer_share(&self, offered: bool) {
        self.imp().share_offered.set(offered);
        self.show_share();
    }

    fn show_share(&self) {
        let imp = self.imp();
        let details = imp.mode.get() == PaneMode::Details;
        imp.share_button
            .set_visible(details && imp.share_offered.get() && imp.has_selection.get());
    }

    /// Draws the Details rows again: the file rows (a drive's Type and
    /// space), then the rows the reader found, then those the preview found (an image's Dimensions,
    /// a recording's Length) that the reader did not give.
    pub(super) fn redraw_properties(&self) {
        let imp = self.imp();
        let grid = &*imp.properties;
        while let Some(child) = grid.first_child() {
            grid.remove(&child);
        }
        let mut shown: Vec<&str> = Vec::new();
        for property in imp.base_rows.borrow().iter().chain(&self.shown_drive_rows()) {
            self.add_property(property.key, &property.name, &property.value);
            shown.push(property.key);
        }
        for (key, name, value) in imp.metadata.rows() {
            if !shown.contains(&key) {
                self.add_property(key, &name, &value);
                shown.push(key);
            }
        }
        for (key, value) in imp.media_rows.borrow().iter() {
            if !shown.contains(key) {
                self.add_property(key, ox_core::i18n::gettext_static(key), value);
            }
        }
        self.show_heading();
    }

    /// Shows the "Details" heading over the rows, only while there is a
    /// row under it: several items with a folder among them have none.
    fn show_heading(&self) {
        let imp = self.imp();
        let details = imp.mode.get() == PaneMode::Details;
        let has_rows = imp.properties.first_child().is_some();
        imp.details_heading
            .set_visible(details && !imp.shows_hint.get() && has_rows);
    }

    /// Adds the row `name` with `value` under the others, unless the
    /// user turned off the field `key`.
    fn add_property(&self, key: &str, name: &str, value: &str) {
        if !self.options().shows(key) {
            return;
        }
        let grid = &*self.imp().properties;
        let mut row = 0;
        while grid.child_at(NAME_COLUMN, row).is_some() {
            row += 1;
        }
        let name_label = property_name(name);
        let value_label = property_value(value);
        value_label.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::format_message(
            "{name}: {value}",
            &[("name", name), ("value", value)],
        ))]);
        grid.attach(&name_label, NAME_COLUMN, row, 1, 1);
        grid.attach(&value_label, VALUE_COLUMN, row, 1, 1);
    }

    /// The name shown under the preview, for tests.
    #[cfg(test)]
    pub(super) fn shown_name(&self) -> String {
        self.imp().name.text().to_string()
    }

    /// Whether the hint box shows, for tests.
    #[cfg(test)]
    pub(super) fn shows_hint(&self) -> bool {
        self.imp().hint_row.is_visible()
    }

    /// The hint box's text, for tests.
    #[cfg(test)]
    pub(super) fn hint_text(&self) -> String {
        crate::window::widget_tree::descendants::<gtk::Label>(&*self.imp().hint_row)
            .iter()
            .map(|label| label.text().to_string())
            .collect()
    }

    /// Whether the Properties button shows, for tests.
    #[cfg(test)]
    pub(super) fn shows_properties_button(&self) -> bool {
        self.imp().properties_button.is_visible()
    }

    /// Whether Share shows in the pane, for tests.
    #[cfg(test)]
    pub(super) fn shows_share(&self) -> bool {
        self.imp().share_button.is_visible()
    }

    /// The property rows shown, top to bottom, for tests.
    #[cfg(test)]
    pub(super) fn shown_properties(&self) -> Vec<ShownProperty> {
        let mut shown = Vec::new();
        for row in 0.. {
            let name = self.property_text(NAME_COLUMN, row);
            let value = self.property_text(VALUE_COLUMN, row);
            let (Some(name), Some(value)) = (name, value) else {
                break;
            };
            shown.push(ShownProperty { name, value });
        }
        shown
    }

    /// The text in `column` of Properties row `row`, for tests.
    #[cfg(test)]
    fn property_text(&self, column: i32, row: i32) -> Option<String> {
        let label = self.imp().properties.child_at(column, row);
        let label = label.and_downcast::<gtk::Label>()?;
        Some(label.text().to_string())
    }
}

/// A Details row as the pane shows it, for tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ShownProperty {
    /// The name on the left, such as "Items".
    pub(super) name: String,
    /// The value on the right.
    pub(super) value: String,
}

/// The pictures of several selected items, the first in front and each
/// next one behind it, up and to the right, as Windows stacks them.
fn stacked_art(arts: &[Art]) -> gtk::Widget {
    let behind = i32::try_from(arts.len().saturating_sub(1)).unwrap_or_default();
    let room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let side = STACKED_SIZE + STACK_STEP * behind;
    room.set_size_request(side, side);
    let stack = gtk::Overlay::builder().child(&room).build();
    stack.add_css_class("detail-stack");
    let layers: Vec<(i32, &Art)> = (0..).zip(arts).collect();
    // Back to front: each picture is drawn over the ones behind it.
    for (depth, art) in layers.into_iter().rev() {
        let picture = ArtImage::new(*art, STACKED_SIZE);
        picture.set_halign(gtk::Align::Start);
        picture.set_valign(gtk::Align::Start);
        picture.set_margin_start(STACK_STEP * depth);
        picture.set_margin_top(STACK_STEP * (behind - depth));
        stack.add_overlay(&picture);
    }
    stack.upcast()
}

/// A wrapping Details label. Its natural width is a few words, so a
/// long path wraps inside the pane instead of widening it.
fn property_label(text: &str, css_class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(10)
        .css_classes([css_class])
        .build()
}

/// A property's name in the left column, on one line: the column is as
/// wide as its widest name, at least [`PROPERTY_NAME_WIDTH`], so larger
/// text widens the column only as much as the names need and leaves the
/// rest of the pane to the values.
fn property_name(name: &str) -> gtk::Label {
    let label = property_label(name, "detail-key");
    label.set_wrap(false);
    label.set_max_width_chars(-1);
    label.set_width_request(PROPERTY_NAME_WIDTH);
    label.set_yalign(0.0);
    label
}

/// A property's value, which the pointer can select and copy. It is no
/// Tab stop, as in Windows' pane, whose keyboard stops are its buttons:
/// a selectable label that takes the keyboard while focus moves on its
/// own (after a menu closes, say) has GTK 4.14 compare it with the widget
/// that had the keyboard, which can be gone by then
/// (`gtk_label_grab_focus`), a critical that tests make fatal. Not
/// `focusable` alone: GTK still offers a Tab to a selectable label, which
/// then claims it without taking the keyboard; without `can-focus` Tab
/// passes it by.
fn property_value(value: &str) -> gtk::Label {
    let label = property_label(value, "detail-value");
    // At the pane's right edge, as Windows 11 lines its values up, on one
    // line cut with "…" ("C:\\Users\\aaa\\Documents\\Ref..."), the whole
    // value in its tooltip.
    label.set_xalign(1.0);
    label.set_wrap(false);
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_tooltip_text(Some(value));
    label.set_selectable(true);
    label.set_focusable(false);
    label.set_can_focus(false);
    label.set_hexpand(true);
    label
}
