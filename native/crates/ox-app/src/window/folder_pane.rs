// SPDX-License-Identifier: AGPL-3.0-only
//! The folder pane: the details and icon views, the empty and error state,
//! and the landing pages.
//!
//! Ports the `main` area of `v2.0.0:desktop/ui/index.html` and `renderContent` in
//! `v2.0.0:desktop/ui/app.js`. Only the visible view is attached to the selection
//! model: a hidden `GtkGridView` still builds and binds its tiles for every
//! change, which made large folders several times slower to list.
//!
//! [`FolderPane`] is a widget subclass around a `GtkOverlay` (the pages,
//! with their notes laid over them). The views are widgets of their
//! own: [`DetailsView`] and [`IconView`], which keeps its tiles' scale.

mod parts;
mod view;
mod wheel;

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};

use ox_core::settings::IconSpacing;

use crate::folder_view::cells::CellOwners;
use crate::folder_view::details::DetailsView;
use crate::folder_view::grid::{GroupedSelection, IconView};
use crate::folder_view::item::FileItem;
use crate::folder_view::model::FolderModel;
use crate::text_size::TextSize;

use super::empty_page::EmptyState;

use parts::PaneParts;
pub(crate) use view::FolderView;

/// The name of Gallery's page in the pane's view stack (HOME-026).
const GALLERY_PAGE: &str = "gallery";

/// How long after a scroll position is restored a relayout may still
/// move it; see [`FolderPane::restore_scroll_position`].
const RELAYOUT_WINDOW: std::time::Duration = std::time::Duration::from_millis(250);

/// How many frames are drawn before the list counts as laid out, however
/// long a busy computer takes for them: as many as fit in
/// [`RELAYOUT_WINDOW`] on a free one.
const RELAYOUT_FRAMES: u32 = 15;

/// What the folder pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PanePage {
    /// The folder's items.
    Listing,
    /// The empty, filtered-out, loading or error state.
    Empty,
    /// A landing page (This PC).
    Landing,
}

impl PanePage {
    /// Every page, in the order the pane stacks them.
    const ALL: [PanePage; 3] = [PanePage::Listing, PanePage::Empty, PanePage::Landing];

    /// The name of the page in the pane's stack.
    const fn name(self) -> &'static str {
        match self {
            PanePage::Listing => "listing",
            PanePage::Empty => "empty",
            PanePage::Landing => "landing",
        }
    }
}

mod imp {
    use std::cell::{OnceCell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::PaneParts;

    /// Private state of [`super::FolderPane`].
    #[derive(Debug, Default)]
    pub(crate) struct FolderPane {
        /// The widgets and the folder model, built by `constructed`.
        pub(super) parts: OnceCell<PaneParts>,
        /// The tab, by its store, and the location whose folder style
        /// the pane shows.
        pub(super) styled: RefCell<Option<super::StyledFor>>,
        /// The pane shows Gallery's photos in justified rows (HOME-026).
        pub(super) gallery: std::cell::Cell<bool>,
        /// Sort > Folders first is unchecked: the folder's style lists
        /// folders among files. Kept apart from the sorter, which lists
        /// folders first anyway while Settings leaves Folders first out.
        pub(super) folders_among_files: std::cell::Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FolderPane {
        const NAME: &'static str = "OxFolderPane";
        type Type = super::FolderPane;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for FolderPane {
        fn constructed(&self) {
            self.parent_constructed();
            // The pane takes all the room beside the details pane, as its
            // pages do.
            let pane = self.obj();
            pane.set_hexpand(true);
            pane.set_vexpand(true);
            pane.build_parts();
        }

        fn dispose(&self) {
            // The overlay is the pane's one child.
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for FolderPane {}
}

glib::wrapper! {
    /// The folder pane, with the shared folder model of its window.
    pub(crate) struct FolderPane(ObjectSubclass<imp::FolderPane>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The CSS class of the pane's overlay while the keyboard is on its empty
/// list (`folder-views.css`).
const KEYBOARD_ON_EMPTY_LIST: &str = "keyboard-on-empty-list";

/// The tab, by its list store, and the location a pane's style was shown
/// for.
#[derive(Debug, Clone)]
pub(crate) struct StyledFor {
    store: glib::WeakRef<gio::ListStore>,
    uri: String,
}

impl FolderPane {
    /// Notes that the pane shows the folder style of `uri` for the tab
    /// whose items are `store`.
    pub(crate) fn set_styled_for(&self, store: &gio::ListStore, uri: &str) {
        self.imp().styled.replace(Some(StyledFor {
            store: store.downgrade(),
            uri: uri.to_owned(),
        }));
    }

    /// Whether the pane last showed the own style of Network or This PC,
    /// which keep one whether or not each folder does.
    pub(crate) fn is_styled_for_own_place(&self) -> bool {
        self.imp()
            .styled
            .borrow()
            .as_ref()
            .is_some_and(|styled| ox_core::settings::own_style_place(&styled.uri).is_some())
    }

    /// Whether the pane shows the own style of `place`, Network or This PC.
    pub(crate) fn is_styled_for_place(&self, place: &str) -> bool {
        self.imp()
            .styled
            .borrow()
            .as_ref()
            .is_some_and(|styled| ox_core::location::same_location(&styled.uri, place))
    }

    /// Notes that the pane shows the folder style `from` shows, for the
    /// same tab, as it does once that pane's style is copied to it.
    pub(crate) fn copy_styled_for(&self, from: &Self) {
        let styled = from.imp().styled.borrow().clone();
        self.imp().styled.replace(styled);
    }

    /// Whether the pane shows the folder style of `uri` for the tab whose
    /// items are `store`. A tab moved to another folder keeps its store,
    /// so the location counts too.
    pub(crate) fn is_styled_for(&self, store: &gio::ListStore, uri: &str) -> bool {
        self.imp().styled.borrow().as_ref().is_some_and(|styled| {
            styled.store.upgrade().is_some_and(|shown| shown == *store)
                && ox_core::location::same_location(&styled.uri, uri)
        })
    }

    /// Builds the pages, empty and in the details view.
    fn build_parts(&self) {
        let parts = PaneParts::new();
        let overlay = gtk::Overlay::builder()
            .child(&parts.stack)
            .css_classes(["folder-pane-overlay"])
            .build();
        overlay.add_overlay(&parts.empty_note);
        overlay.connect_get_child_position(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            None,
            move |overlay, child| pane.empty_note_place(overlay, child)
        ));
        overlay.add_overlay(&parts.drag_hint);
        overlay.add_overlay(&parts.rubber_band);
        overlay.set_parent(self);
        self.imp()
            .parts
            .set(parts)
            .expect("constructed runs once per object");
        self.show_view(FolderView::Details);
    }

    fn parts(&self) -> &PaneParts {
        self.imp().parts.get().expect("constructed builds the parts")
    }

    /// The active tab's filtered, sorted and selectable items.
    pub(super) fn model(&self) -> &FolderModel {
        &self.parts().model
    }

    /// The details view.
    pub(super) fn details(&self) -> &DetailsView {
        &self.parts().details
    }

    /// The icon view.
    pub(super) fn icon_view(&self) -> &IconView {
        &self.parts().icon_view
    }

    /// Maps cell widgets to their rows.
    pub(super) fn owners(&self) -> &CellOwners {
        &self.parts().owners
    }

    /// The landing page's contents, which the window draws.
    pub(super) fn landing(&self) -> &gtk::Box {
        &self.parts().landing
    }

    /// Shows `page`.
    pub(super) fn show_page(&self, page: PanePage) {
        if self.page() == Some(page) {
            return;
        }
        // Keyboard focus follows the page shown, never staying on a page that
        // is hidden: GTK would hand it to whatever control comes next in the
        // focus chain, such as the Details pane's close button.
        let had_focus = self.has_keyboard_focus();
        self.parts().stack.set_visible_child_name(page.name());
        if had_focus {
            self.focus_view();
        }
    }

    /// The page shown now.
    pub(super) fn page(&self) -> Option<PanePage> {
        let name = self.parts().stack.visible_child_name()?;
        PanePage::ALL
            .into_iter()
            .find(|page| page.name() == name.as_str())
    }

    /// Shows or hides "This folder is empty." near the top of the list.
    /// While it shows, the list is described by it for screen readers;
    /// the list's own description stays as it is.
    pub(super) fn show_empty_note(&self, show: bool) {
        self.show_note(show, parts::EMPTY_NOTE);
    }

    /// Says "Working on it..." near the top of the list, where Windows
    /// Explorer says it while it opens a location, with the list's rows
    /// hidden when `hides_rows`: they are the previous folder's.
    pub(super) fn show_working_note(&self, hides_rows: bool) {
        self.hide_rows(hides_rows);
        self.show_note(true, parts::WORKING_NOTE);
    }

    /// Hides or shows the list's rows (and the details view's column
    /// titles), keeping the list's place, model and selection.
    pub(super) fn hide_rows(&self, hide: bool) {
        let parts = self.parts();
        if parts.views.is_child_visible() != hide {
            return;
        }
        parts.views.set_child_visible(!hide);
        // GTK keeps each widget's last drawing and redraws only the widgets
        // marked as changed, marking a widget's parents with it. The views,
        // hidden, stay marked, as nothing draws them; shown again, GTK
        // stops marking at them, so the page stack kept its drawing without
        // them and the list stayed blank, column titles too, in every
        // folder after (GTK 4.14, a slow share's "Working on it..."). The
        // stack, which shows them, is marked here as a container marks
        // itself when it shows a child.
        parts.stack.queue_draw();
    }

    /// False while "Working on it..." hides the previous folder's rows.
    pub(super) fn shows_rows(&self) -> bool {
        self.parts().views.is_child_visible()
    }

    /// Shows or hides the note near the top of the list, saying `text`.
    fn show_note(&self, show: bool, text: &'static str) {
        let note = &self.parts().empty_note;
        note.set_label(ox_core::i18n::gettext_static(text));
        // The row with keyboard focus goes with the last item: the list
        // keeps the keyboard, on its rows' area.
        if show && !note.is_visible() && self.view_has_focus() {
            self.focus_empty_list();
        }
        note.set_visible(show);
        self.show_keyboard_on_empty_list();
        let details = self.details().column_view().clone().upcast::<gtk::Widget>();
        let rows = rows_of(&details);
        let lists: [gtk::Widget; 3] = [
            details,
            self.icon_view().grid().clone().upcast(),
            self.gallery().canvas().clone().upcast(),
        ];
        for list in lists {
            if show {
                list.update_relation(&[gtk::accessible::Relation::DescribedBy(&[note.upcast_ref()])]);
            } else {
                list.reset_relation(gtk::AccessibleRelation::DescribedBy);
            }
        }
        // The keyboard rests on the details view's list of rows, inside
        // it, which a screen reader reads on its own; it says it outright,
        // as GTK 4.14 sends no description made from the relation.
        if show {
            rows.update_property(&[gtk::accessible::Property::Description(&note.label())]);
        } else {
            rows.reset_property(gtk::AccessibleProperty::Description);
        }
    }

    /// Rings "This folder is empty." while the keyboard is on the empty
    /// list, for the keyboard only, as the item rings are: the list has no
    /// item to ring and draws no ring around itself (ACC-009, ACC-016).
    pub(super) fn show_keyboard_on_empty_list(&self) {
        let window = self.root().and_then(|root| root.downcast::<gtk::Window>().ok());
        let keyboard = window.as_ref().is_some_and(GtkWindowExt::gets_focus_visible);
        let focus = window.as_ref().and_then(GtkWindowExt::focus);
        let view = self.view_widget();
        // On the list itself, or anywhere in it while its rows are hidden:
        // GTK keeps the keyboard on a hidden row then.
        let rows_hidden = !self.shows_rows();
        let on_list = focus.is_some_and(|focus| {
            (focus == view || focus.is_ancestor(&view))
                && (rows_hidden
                    || focus.is::<gtk::ListView>()
                    || focus.is::<gtk::GridView>()
                    || focus.is::<crate::folder_view::gallery_view::GalleryCanvas>())
        });
        // The note says "This folder is empty." or, while the rows are
        // hidden, "Working on it..."; either way the list has no item to
        // ring, so the note shows where the keyboard is.
        let on_empty_list = keyboard && on_list && self.parts().empty_note.is_visible();
        if let Some(overlay) = self.parts().stack.parent() {
            if on_empty_list {
                overlay.add_css_class(KEYBOARD_ON_EMPTY_LIST);
            } else {
                overlay.remove_css_class(KEYBOARD_ON_EMPTY_LIST);
            }
        }
    }

    /// The overlay over the pane's pages, for tests.
    #[cfg(test)]
    pub(super) fn parts_overlay(&self) -> Option<gtk::Widget> {
        self.parts().stack.parent()
    }

    /// Whether "This folder is empty." shows.
    pub(super) fn shows_empty_note(&self) -> bool {
        let note = &self.parts().empty_note;
        note.is_visible() && note.label() == ox_core::i18n::gettext_static(parts::EMPTY_NOTE)
    }

    /// The items whose rows stay where they are while many others change:
    /// those the views have a row for, which GTK keeps the scroll position
    /// and the keyboard by, and those a view follows by its position.
    pub(super) fn held_items(&self) -> Vec<FileItem> {
        let mut held = self.owners().built_items();
        held.extend(self.gallery().canvas().followed_items());
        held.extend(self.model().tree().expanded_items());
        let anchor = self.grouped().and_then(|grouped| {
            let anchor = grouped.anchor()?;
            grouped.items().item(anchor).and_downcast()
        });
        held.extend(anchor);
        held
    }

    /// What the note near the top of the list says while it shows, for
    /// tests.
    #[cfg(test)]
    pub(super) fn shown_note_text(&self) -> Option<String> {
        let note = &self.parts().empty_note;
        note.is_visible().then(|| note.label().to_string())
    }

    /// Whether the list's rows are hidden, for tests.
    #[cfg(test)]
    pub(super) fn rows_hidden(&self) -> bool {
        !self.parts().views.is_child_visible()
    }

    /// Where the overlay puts "This folder is empty.": centred, a little
    /// under the details view's column titles, or under the top of an
    /// icon view. `None` for its other overlays.
    fn empty_note_place(&self, overlay: &gtk::Overlay, child: &gtk::Widget) -> Option<gtk::gdk::Rectangle> {
        /// Pixels between the titles, or the top, and the note.
        const GAP: f32 = 12.0;
        /// Pixels the note keeps from the pane's sides.
        const SIDE: i32 = 12;
        if child != self.parts().empty_note.upcast_ref::<gtk::Widget>() {
            return None;
        }
        let (_, natural) = child.preferred_size();
        let width = natural.width().min((overlay.width() - 2 * SIDE).max(1));
        let (_, height, _, _) = child.measure(gtk::Orientation::Vertical, width);
        // Centred over the list, which in Details starts after its
        // margin, else over the pane.
        let mut span = (0, overlay.width());
        let top = match self.view() {
            FolderView::Details => {
                let titles = self
                    .details()
                    .column_view()
                    .first_child()
                    .filter(|titles| titles.css_name() == "header");
                let bounds = titles.and_then(|titles| titles.compute_bounds(overlay));
                #[expect(clippy::cast_possible_truncation, reason = "pane coordinates are small")]
                if let Some(bounds) = bounds.filter(|bounds| bounds.width() > 0.0) {
                    span = (bounds.x().round() as i32, bounds.width().round() as i32);
                }
                bounds.map_or(0.0, |bounds| bounds.y() + bounds.height())
            }
            _ if self.shows_gallery_page() => self
                .gallery()
                .canvas()
                .compute_bounds(overlay)
                .map_or(0.0, |bounds| bounds.y().max(0.0)),
            _ => self
                .icon_view()
                .grid()
                .compute_bounds(overlay)
                .map_or(0.0, |bounds| bounds.y()),
        };
        #[expect(clippy::cast_possible_truncation, reason = "pane coordinates are small")]
        let y = (top + GAP).round() as i32;
        Some(gtk::gdk::Rectangle::new(
            (span.0 + (span.1 - width) / 2).max(0),
            y,
            width,
            height,
        ))
    }

    /// True while the pane shows "This location is unavailable", also
    /// while the location is listed again from it.
    pub(super) fn shows_unavailable_page(&self) -> bool {
        self.page() == Some(PanePage::Empty) && self.parts().empty.is_unavailable()
    }

    /// Shows the empty page in `state`.
    pub(super) fn show_empty(&self, state: &EmptyState) {
        // Try again may have the keyboard, and the new state hides it, as
        // when trying again finds the folder empty: the keyboard then
        // goes to the page, never staying on a hidden button.
        let had_focus = self.has_keyboard_focus();
        self.parts().empty.show(state);
        self.show_page(PanePage::Empty);
        if had_focus {
            let focus = self.parts().stack.root().and_then(|root| root.focus());
            if !focus.is_some_and(|focus| focus.is_drawable()) {
                self.focus_view();
            }
        }
    }

    /// Shows `hint` over the pane, saying what a drag would do there, or
    /// hides the note.
    pub(super) fn show_drag_hint(&self, hint: Option<&str>) {
        let label = &self.parts().drag_hint;
        label.set_label(hint.unwrap_or_default());
        label.set_visible(hint.is_some());
    }

    /// Draws a rubber band over `view` at `rect`, in the view's
    /// coordinates and clipped to it, or hides it with `None`.
    #[expect(
        clippy::cast_precision_loss,
        reason = "widget sizes are far below 2^23 pixels"
    )]
    pub(super) fn show_rubber_band(&self, view: &gtk::Widget, rect: Option<&gtk::graphene::Rect>) {
        let band = &self.parts().rubber_band;
        let origin = view.compute_point(self, &gtk::graphene::Point::zero());
        let (Some(rect), Some(origin)) = (rect, origin) else {
            band.set_visible(false);
            return;
        };
        let shown = gtk::graphene::Rect::new(0.0, 0.0, view.width() as f32, view.height() as f32);
        let Some(clipped) = rect.intersection(&shown) else {
            band.set_visible(false);
            return;
        };
        // Whole pixels, as GTK lays widgets out.
        #[expect(clippy::cast_possible_truncation, reason = "pixel coordinates")]
        let pixel = |value: f32| value.round() as i32;
        band.set_margin_start(pixel(origin.x() + clipped.x()));
        band.set_margin_top(pixel(origin.y() + clipped.y()));
        band.set_size_request(pixel(clipped.width()).max(1), pixel(clipped.height()).max(1));
        band.set_visible(true);
    }

    /// Whether a rubber band is drawn now.
    pub(super) fn rubber_band_shown(&self) -> bool {
        self.parts().rubber_band.is_visible()
    }

    /// The drawn rubber band's width and height, for tests.
    #[cfg(test)]
    pub(super) fn rubber_band_size(&self) -> (i32, i32) {
        self.parts().rubber_band.size_request()
    }

    /// The note over the pane while a drag shows one, for tests.
    #[cfg(test)]
    pub(super) fn drag_hint(&self) -> Option<String> {
        let label = &self.parts().drag_hint;
        label.is_visible().then(|| label.label().to_string())
    }

    /// The empty, loading and error page, for tests.
    #[cfg(test)]
    pub(super) fn empty_page(&self) -> &super::empty_page::EmptyPage {
        &self.parts().empty
    }

    /// The view that lists items now.
    pub(super) fn view(&self) -> FolderView {
        let shown = self.parts().views.visible_child_name();
        if shown.as_deref() == Some(FolderView::Details.stack_name()) {
            return FolderView::Details;
        }
        if shown.as_deref() == Some(GALLERY_PAGE) {
            return FolderView::Icons(self.gallery().canvas().icon_size());
        }
        FolderView::of_grid_layout(self.icon_view().layout())
    }

    /// Switches views. Only the visible view holds the selection model.
    pub(super) fn show_view(&self, view: FolderView) {
        // The view that had the keyboard is hidden by the switch: GTK would
        // hand the keyboard to whatever control comes next in the focus chain.
        // It goes to the view that replaces it, which the window may start at
        // the top. Only the listing page shows the views, so a switch made
        // while the empty page (Try again) or a landing page has the keyboard
        // changes nothing.
        let previous = self.view();
        let switching_the_listing = self.page() == Some(PanePage::Listing) && self.view_has_focus();
        let parts = self.parts();
        let selection = parts.model.selection();
        if self.shows_gallery() {
            // Gallery shows icon sizes only, in justified rows.
            let size = match view {
                FolderView::Icons(size) => crate::folder_view::gallery_view::nearest_named(size),
                _ => crate::folder_view::icon_size::IconSize::MEDIUM,
            };
            parts.icon_view.set_model(None);
            parts.details.set_model(None);
            parts.gallery.canvas().set_icon_size(size);
            parts.gallery.canvas().set_model(Some(selection));
            parts.views.set_visible_child_name(GALLERY_PAGE);
            if previous != FolderView::Icons(size) && switching_the_listing {
                self.focus_view();
            }
            return;
        }
        parts.gallery.canvas().set_model(None);
        match view.grid_layout() {
            None => {
                parts.icon_view.set_model(None);
                parts.details.set_model(Some(selection));
            }
            Some(layout) => {
                parts.icon_view.set_layout(layout);
                parts.details.set_model(None);
                parts.icon_view.set_model(Some(selection));
                parts.icon_view.fit_lines();
            }
        }
        parts.views.set_visible_child_name(view.stack_name());
        if previous != view && switching_the_listing {
            self.focus_view();
        }
    }

    /// The visible view's scroll adjustment: the compact list scrolls
    /// sideways, the others down.
    fn visible_vadjustment(&self) -> gtk::Adjustment {
        if self.shows_gallery_page() {
            return self.gallery().vadjustment();
        }
        match self.view() {
            FolderView::Details => self.details().vadjustment(),
            _ => self.icon_view().scroll_adjustment(),
        }
    }

    /// The listing position of the first item the visible view shows: the
    /// first item, or in a grouped view the first one not in a collapsed
    /// group; `None` when it shows none.
    pub(super) fn first_shown_position(&self) -> Option<u32> {
        match self.grouped() {
            Some(grouped) => grouped.layout()?.end_item(false),
            None => (self.model().n_items() > 0).then_some(0),
        }
    }

    /// Whether the visible view shows the item at listing position
    /// `position`: every item does, but in a grouped view one in a
    /// collapsed group, which stays selected though no row shows it.
    pub(super) fn shows_position(&self, position: u32) -> bool {
        match self.grouped() {
            Some(grouped) => grouped.layout().is_none_or(|layout| layout.shows(position)),
            None => true,
        }
    }

    /// The visible view's vertical scroll position.
    pub(super) fn scroll_position(&self) -> f64 {
        self.visible_vadjustment().value()
    }

    /// Draws the next frame in its final colours. Out of sight the pane
    /// missed a change of the colours, and GTK would fade its selection and
    /// column titles over from the old ones as it comes back.
    pub(super) fn skip_fades_once(&self) {
        const NO_FADES: &str = "no-fades";
        self.add_css_class(NO_FADES);
        let drawn = Cell::new(false);
        self.add_tick_callback(move |pane, _| {
            // The first call comes before the first frame is styled.
            if !drawn.replace(true) {
                return glib::ControlFlow::Continue;
            }
            pane.remove_css_class(NO_FADES);
            glib::ControlFlow::Break
        });
    }

    /// Scrolls the visible view to `position` once the view has measured
    /// its new items; set straight after a model change, the position
    /// would be clamped to the old, shorter list.
    ///
    /// In a grouped list (VIEW-022) GTK lays the rows out again a moment
    /// later, with the group headers, and would move the view to wherever
    /// its scroll anchor went; so the position is set once more at each
    /// relayout until the list has settled ([`RELAYOUT_WINDOW`] and
    /// [`RELAYOUT_FRAMES`]), also one that keeps the list's length and
    /// moves only the view. Later relayouts are left alone, and scrolling
    /// between the layouts, as the user does, ends it.
    pub(super) fn restore_scroll_position(&self, position: f64) {
        self.parts().top_keeper.let_go();
        if position > 0.0 {
            self.show_all_rows();
        }
        let adjustment = self.visible_vadjustment();
        adjustment.set_value(position);
        let is_latest = self.start_scrolling();
        // True while the position is set here, and while GTK lays out.
        let (setting, laying_out) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let announces = Rc::new(Cell::new(false));
        let set = glib::clone!(
            #[strong]
            setting,
            #[strong]
            laying_out,
            #[strong(rename_to = top_keeper)]
            self.parts().top_keeper,
            #[strong]
            is_latest,
            move |adjustment: &gtk::Adjustment| {
                if !is_latest() {
                    return;
                }
                // The rest of a folder's items, told while the list is still at
                // its top, has the top kept again: the two would then undo
                // each other's position without end.
                if position > 0.0 {
                    top_keeper.let_go();
                }
                setting.set(true);
                adjustment.set_value(position);
                setting.set(false);
                // GTK does not listen while it lays the list out: it would
                // keep the rows of the place it went to, out of sight, and
                // the list would be blank. So it is told once it is done.
                if laying_out.get() && !announces.replace(true) {
                    let (announces, setting) = (Rc::clone(&announces), Rc::clone(&setting));
                    let (adjustment, is_latest) = (adjustment.clone(), is_latest.clone());
                    glib::idle_add_local_full(glib::Priority::HIGH, move || {
                        announces.set(false);
                        if is_latest() {
                            setting.set(true);
                            adjustment.emit_by_name::<()>("value-changed", &[]);
                            setting.set(false);
                        }
                        glib::ControlFlow::Break
                    });
                }
            }
        );
        let again = adjustment.clone();
        glib::idle_add_local_once(glib::clone!(
            #[strong]
            set,
            move || set(&again)
        ));
        let phases = self.frame_clock().map(|clock| {
            let (starts, ends) = (Rc::clone(&laying_out), Rc::clone(&laying_out));
            // The layout comes between these two in every frame; one with
            // nothing to draw has no paint phase. The group lets go of a
            // clock that a window with a new frame has replaced.
            let phases = glib::SignalGroup::new::<gdk::FrameClock>();
            phases.connect_local("update", false, move |_| {
                starts.set(true);
                None
            });
            phases.connect_local("after-paint", false, move |_| {
                ends.set(false);
                None
            });
            phases.set_target(Some(&clock));
            phases
        });
        let sees_layouts = phases.is_some();
        let moved = adjustment.connect_value_changed(glib::clone!(
            #[strong]
            set,
            #[weak(rename_to = pane)]
            self,
            #[strong]
            is_latest,
            move |adjustment| {
                if setting.get() || !is_latest() {
                    // Set or announced here, or by a later restore, which
                    // watches for itself: this one must not end that.
                } else if laying_out.get() {
                    set(adjustment);
                } else if sees_layouts {
                    // The user, or another part of the app, scrolls on.
                    let _ = pane.start_scrolling();
                }
            }
        ));
        let relayouts = Cell::new(Some((phases, [moved, adjustment.connect_changed(set)])));
        let started = std::time::Instant::now();
        let frames = Cell::new(0);
        self.add_tick_callback(move |_, _| {
            frames.set(frames.get() + 1);
            if frames.get() < RELAYOUT_FRAMES || started.elapsed() < RELAYOUT_WINDOW {
                return glib::ControlFlow::Continue;
            }
            if let Some((_phases, handlers)) = relayouts.take() {
                for id in handlers {
                    adjustment.disconnect(id);
                }
            }
            glib::ControlFlow::Break
        });
    }

    /// Notes that the view is scrolled somewhere, which ends an earlier
    /// [`Self::restore_scroll_position`]; the returned check says whether
    /// that was the last time.
    fn start_scrolling(&self) -> impl Fn() -> bool + Clone + 'static {
        let latest = Rc::clone(&self.parts().scrolls);
        let own = latest.get().wrapping_add(1);
        latest.set(own);
        move || latest.get() == own
    }

    /// Has the visible view list every item now, not only a screenful until
    /// that is drawn: it is about to be scrolled.
    pub(super) fn show_all_rows(&self) {
        self.details().show_all_rows();
        self.icon_view().show_all_rows();
    }

    /// Scrolls to the first item without moving focus or selecting it.
    /// The item request replaces any pending reveal; an adjustment alone
    /// can be overwritten when GTK next lays out the list.
    pub(super) fn scroll_to_start(&self) {
        let _ = self.start_scrolling();
        self.visible_vadjustment().set_value(0.0);
        if self.model().n_items() > 0 {
            self.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
    }

    /// The visible view, as a widget.
    pub(super) fn view_widget(&self) -> gtk::Widget {
        if self.shows_gallery_page() {
            return self.gallery().canvas().clone().upcast();
        }
        match self.view() {
            FolderView::Details => self.details().column_view().clone().upcast(),
            _ => self.icon_view().grid().clone().upcast(),
        }
    }

    /// The widget that takes the folder's right-click menu, keys and
    /// drops now: the visible view, or the empty page's whole area while
    /// it shows ("This folder is empty"), as an empty folder in Windows
    /// Explorer takes them too.
    pub(super) fn input_widget(&self) -> gtk::Widget {
        if self.page() == Some(PanePage::Empty) {
            self.empty_area()
        } else {
            self.view_widget()
        }
    }

    /// The empty page's whole area.
    pub(super) fn empty_area(&self) -> gtk::Widget {
        self.parts().empty_area.clone().upcast()
    }

    /// Whether the pane shows a folder's list, empty or not, rather than
    /// the empty page or a landing page: one stop for Tab, whose arrows
    /// move among the items.
    pub(super) fn lists_items(&self) -> bool {
        self.page() == Some(PanePage::Listing)
    }

    /// True while keyboard focus is inside the visible view, or on the
    /// empty page while it shows.
    pub(super) fn view_has_focus(&self) -> bool {
        let view = self.input_widget();
        view.has_focus() || view.focus_child().is_some()
    }

    /// True while the keyboard is somewhere in the pane: on its list, on
    /// the empty page or on the landing page that shows. A row the listing
    /// just dropped keeps the window's focus while out of the pane, so the
    /// view's own focus chain counts too.
    pub(super) fn has_keyboard_focus(&self) -> bool {
        self.view_has_focus()
            || self
                .root()
                .and_then(|root| root.downcast::<gtk::Window>().ok())
                .and_then(|window| GtkWindowExt::focus(&window))
                .is_some_and(|focus| focus.is_ancestor(self))
    }

    /// The position of the item with keyboard focus in the visible view:
    /// the one it had last, when focus is elsewhere in the window.
    pub(super) fn focused_position(&self) -> Option<u32> {
        if self.shows_gallery_page() {
            return self.gallery().canvas().focused();
        }
        let view = self.view_widget();
        let focused = std::iter::successors(view.focus_child(), WidgetExt::focus_child).last()?;
        self.owners().position_holding(&view, focused)
    }

    /// Gives the item at `uri` keyboard focus once the view has laid out
    /// its items and scrolled to where [`Self::restore_scroll_position`]
    /// put it, if the item is still listed then. The view stays where it
    /// is: the tab may have been left scrolled away from that item, and
    /// its search results may be back and scrolled by now.
    pub(super) fn focus_item_later(&self, uri: String) {
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move || {
                if let Some(position) = pane.model().position_of_uri(&uri) {
                    pane.focus_item(position);
                }
            }
        ));
    }

    /// Moves keyboard focus into the page shown: the list, the empty page's
    /// whole area, or the first card of a landing page. A page with nothing
    /// to focus leaves the keyboard nowhere, rather than on a widget GTK
    /// would hand it to when the page is replaced.
    pub(super) fn focus_view(&self) {
        match self.page() {
            Some(PanePage::Empty) => {
                self.parts().empty_area.grab_focus();
            }
            Some(PanePage::Landing) => {
                // The Settings tab's page is empty, as Settings covers the
                // pane: the keyboard stays in the pane, for Settings to take
                // back what it had once it shows.
                let landing = &self.parts().landing;
                if super::home_page::focus_first(landing) {
                    return;
                }
                let focused = super::landing::focus_page(landing);
                if !focused && landing.first_child().is_some() {
                    self.release_keyboard();
                }
            }
            _ if self.model().n_items() == 0 => self.focus_empty_list(),
            _ => {
                self.view_widget().grab_focus();
                self.keep_focus_off_headings();
                // Again once GTK has finished: a click on blank space
                // hands the keyboard to the list's first row after this.
                glib::idle_add_local_once(glib::clone!(
                    #[weak(rename_to = pane)]
                    self,
                    move || pane.keep_focus_off_headings()
                ));
            }
        }
    }

    /// Moves the keyboard from the list itself onto an item once rows are
    /// drawn: the selected item when it shows, else the first item shown,
    /// without selecting or scrolling. GTK keeps the keyboard on the list
    /// when it took it before the listing arrived (a new tab, a typed
    /// address: the keyboard goes to the list while it is still empty),
    /// where a screen reader heard only "list". The window calls it when
    /// a listing ends; it looks again for a moment and stops once an item has
    /// the keyboard or the keyboard left the list.
    pub(super) fn move_keyboard_onto_an_item_once_drawn(&self) {
        /// How often it looks for drawn rows, and how many times.
        const INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);
        const TRIES: u32 = 30;
        let left = std::cell::Cell::new(TRIES);
        glib::timeout_add_local(
            INTERVAL,
            glib::clone!(
                #[weak(rename_to = pane)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    left.set(left.get().saturating_sub(1));
                    if !pane.view_has_focus()
                        || pane.focused_position().is_some()
                        || pane.shows_gallery_page()
                    {
                        return glib::ControlFlow::Break;
                    }
                    let shown = pane.positions_shown();
                    let selected = pane
                        .model()
                        .first_selected()
                        .filter(|selected| shown.contains(selected));
                    match selected.or_else(|| shown.iter().min().copied()) {
                        Some(position) => {
                            pane.focus_item(position);
                            glib::ControlFlow::Break
                        }
                        None if left.get() == 0 => glib::ControlFlow::Break,
                        None => glib::ControlFlow::Continue,
                    }
                }
            ),
        );
    }

    /// Makes sure the item with the list's keyboard focus shows, for the
    /// keyboard entering the list (Esc in the address bar, Tab): when the
    /// keyboard rests on the list itself, it goes to the first selected
    /// item, scrolled into view, else the first item shown; when it is on
    /// an item scrolled out of view, that item is scrolled into view. GTK's
    /// icon view takes the keyboard on itself until an item had it, and
    /// draws nothing there, and a ring out of view shows nothing either;
    /// Windows draws the focus on an item when the keyboard enters a list
    /// (ACC-016).
    pub(super) fn focus_an_item(&self) {
        if !self.lists_items() || self.model().n_items() == 0 || !self.shows_rows() {
            return;
        }
        if !self.view_has_focus() {
            return;
        }
        let shown = self.positions_shown();
        match (self.focused_position(), self.model().first_selected()) {
            (Some(focused), _) if shown.contains(&focused) => {}
            (Some(focused), _) => self.reveal(focused),
            (None, Some(selected)) if shown.contains(&selected) => self.focus_item(selected),
            (None, Some(selected)) => self.reveal(selected),
            (None, None) => match shown.iter().min() {
                Some(first_shown) => self.focus_item(*first_shown),
                None => self.reveal(0),
            },
        }
    }

    /// The positions of the items whose rows or tiles show in the list's
    /// visible part, at least half of each.
    pub(super) fn positions_shown(&self) -> Vec<u32> {
        if self.shows_gallery_page() {
            return self.gallery().canvas().positions_shown();
        }
        let view = self.view_widget();
        let Some(scroller) = view.ancestor(gtk::ScrolledWindow::static_type()) else {
            return Vec::new();
        };
        #[expect(clippy::cast_precision_loss, reason = "pane heights are small")]
        let height = scroller.height() as f32;
        // The details view lays its rows out in a list inside it; the icon
        // views lay their tiles out themselves.
        let lists = std::iter::once(view.clone())
            .chain(std::iter::successors(view.first_child(), WidgetExt::next_sibling))
            .filter(|list| list.is::<gtk::ListBase>() || list.is::<gtk::ListView>());
        lists
            .flat_map(|list| std::iter::successors(list.first_child(), WidgetExt::next_sibling))
            .filter(|item| item.is_mapped() && item.is_child_visible())
            .filter(|item| {
                item.compute_bounds(&scroller).is_some_and(|bounds| {
                    let middle = bounds.y() + bounds.height() / 2.0;
                    (0.0..height).contains(&middle)
                })
            })
            .filter_map(|item| self.owners().position_holding(&view, item))
            .collect()
    }

    /// Lets the window hold no keyboard focus, for a page that has nothing
    /// to focus.
    fn release_keyboard(&self) {
        let window = self.root().and_then(|root| root.downcast::<gtk::Window>().ok());
        if let Some(window) = window {
            GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        }
    }

    /// Gives an empty list keyboard focus on its rows' area. The details
    /// view would hand it to its first column title, whose Space and Enter
    /// sort the folder instead of acting on it.
    fn focus_empty_list(&self) {
        rows_of(&self.view_widget()).grab_focus();
    }

    /// The grouped model the visible view lists, while it heads the
    /// folder's groups: Details, Tiles or Content of a grouped folder.
    pub(super) fn grouped(&self) -> Option<GroupedSelection> {
        if self.shows_gallery_page() {
            return None;
        }
        match self.view() {
            FolderView::Details => self.details().grouped(),
            _ => self.icon_view().grouped(),
        }
    }

    /// Moves the keyboard from a group heading to an item when the list
    /// takes it: GTK starts at the list's first row, which is a heading
    /// in a grouped view, and the heading's outline would show while an
    /// item is selected. As in Windows 11, the keyboard starts on the first
    /// selected item shown, else the first item shown; a heading takes it
    /// only from a click or an arrow.
    fn keep_focus_off_headings(&self) {
        let Some(layout) = self.grouped().and_then(|grouped| grouped.layout()) else {
            return;
        };
        let on_item = self
            .root()
            .and_then(|root| root.focus())
            .and_then(|focus| self.owners().position_of(&focus))
            .is_some();
        if on_item {
            return;
        }
        let selected = self
            .model()
            .selected_positions()
            .into_iter()
            .find(|position| layout.shows(*position));
        if let Some(position) = selected.or_else(|| layout.end_item(false)) {
            self.focus_item(position);
        }
    }

    /// Scrolls to `position` and gives it keyboard focus.
    pub(super) fn reveal(&self, position: u32) {
        self.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
    }

    /// Whether the row or tile of the item at `position` shows whole in
    /// the visible view; always true on the Gallery page, which scrolls
    /// its own canvas.
    pub(super) fn shows_whole_item(&self, position: u32) -> bool {
        if self.shows_gallery_page() {
            return true;
        }
        let view = self.view_widget();
        let Some(cell) = self.owners().file_cell_at(position, &view) else {
            return false;
        };
        let Some(scroller) = view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return cell.is_drawable();
        };
        let Some(bounds) = cell.compute_bounds(&scroller) else {
            return false;
        };
        #[expect(clippy::cast_precision_loss, reason = "a window's height is small")]
        let height = scroller.height() as f32;
        // A row the list bound but has not laid out yet has no height.
        // Half a pixel of rounding is still whole.
        let is_laid_out = bounds.height() > 0.0;
        is_laid_out
            && cell.is_drawable()
            && bounds.y() >= -0.5
            && bounds.y() + bounds.height() <= height + 0.5
    }

    /// Whether the icon view shown has not laid out its tiles since they
    /// changed, as right after the view changed: it has no rows for them
    /// yet, and its scrolls wait for the layout (#582).
    pub(super) fn awaits_layout(&self) -> bool {
        !self.shows_gallery_page() && self.view() != FolderView::Details && !self.icon_view().is_laid_out()
    }

    /// Scrolls `position` into view without moving keyboard focus or the
    /// selection.
    pub(super) fn scroll_into_view(&self, position: u32) {
        self.scroll_to(position, gtk::ListScrollFlags::NONE, None);
    }

    /// Gives `position` keyboard focus without scrolling the view.
    pub(super) fn focus_item(&self, position: u32) {
        let stay = gtk::ScrollInfo::new();
        stay.set_enable_horizontal(false);
        stay.set_enable_vertical(false);
        self.scroll_to(position, gtk::ListScrollFlags::FOCUS, Some(stay));
    }

    /// Selects only `position`, makes it the anchor Shift extends a range
    /// from, scrolls to it and gives it keyboard focus, as a click on it
    /// does.
    pub(super) fn select_and_reveal(&self, position: u32) {
        self.scroll_to(
            position,
            gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
            None,
        );
    }

    /// Moves to `position` with `flags`, scrolling as `scroll` allows.
    fn scroll_to(&self, position: u32, flags: gtk::ListScrollFlags, scroll: Option<gtk::ScrollInfo>) {
        if scroll.is_none() {
            // Scrolling to an item wins over a list kept at its top or
            // where it was.
            self.parts().top_keeper.let_go();
            let _ = self.start_scrolling();
        }
        if self.shows_gallery_page() {
            let canvas = self.gallery().canvas();
            let stay = scroll.is_some_and(|scroll| !scroll.enables_vertical());
            if flags.contains(gtk::ListScrollFlags::SELECT) {
                canvas.select_only(position);
            }
            if flags.contains(gtk::ListScrollFlags::FOCUS) {
                canvas.grab_focus();
                canvas.set_focused(position, stay);
            } else if !stay {
                canvas.scroll_to_item(position);
            }
            return;
        }
        match self.view() {
            FolderView::Details => self.details().scroll_to(position, flags, scroll),
            _ => {
                self.icon_view().scroll_to(position, flags, scroll);
            }
        }
    }

    /// Gallery's view.
    pub(super) fn gallery(&self) -> &crate::folder_view::gallery_view::GalleryView {
        &self.parts().gallery
    }

    /// Shows Gallery's photos in justified rows, or the folder views.
    pub(super) fn set_gallery(&self, gallery: bool) {
        if self.imp().gallery.replace(gallery) == gallery {
            return;
        }
        let view = self.view();
        self.show_view(view);
    }

    /// Whether the folder's style lists folders first, as Sort > Folders
    /// first chose it, whatever the sorter does now.
    pub(super) fn chosen_folders_first(&self) -> bool {
        !self.imp().folders_among_files.get()
    }

    /// Remembers Sort > Folders first's choice for the folder's style.
    pub(super) fn choose_folders_first(&self, first: bool) {
        self.imp().folders_among_files.set(!first);
    }

    /// Whether the pane is set to show Gallery's rows.
    pub(super) fn shows_gallery(&self) -> bool {
        self.imp().gallery.get()
    }

    /// Whether Gallery's rows are the view shown now.
    fn shows_gallery_page(&self) -> bool {
        self.parts().views.visible_child_name().as_deref() == Some(GALLERY_PAGE)
    }

    /// Draws the icon view's cells for text of `size`.
    pub(super) fn set_text_size(&self, size: TextSize) {
        self.icon_view().set_text_size(size);
        self.details().set_text_scale(size.scale());
    }

    /// Spaces icon cells according to `spacing`.
    pub(super) fn set_icon_spacing(&self, spacing: IconSpacing) {
        self.icon_view().set_icon_spacing(spacing);
    }
}

/// The list of rows inside `view`, the details view, which takes the
/// keyboard while the view has no item; `view` itself otherwise.
fn rows_of(view: &gtk::Widget) -> gtk::Widget {
    std::iter::successors(view.first_child(), WidgetExt::next_sibling)
        .find(ObjectExt::is::<gtk::ListView>)
        .unwrap_or_else(|| view.clone())
}
