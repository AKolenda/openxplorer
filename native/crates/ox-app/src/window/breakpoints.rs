// SPDX-License-Identifier: AGPL-3.0-only
//! The narrow-window layouts.
//!
//! Ports the `@media(max-width: 1190px / 1050px / 960px / 680px)` rules of
//! `v2.0.0:desktop/ui/style.css`. [`WindowWidth`] names the band the window's
//! width falls in; the window carries a CSS class for every limit it is
//! within (`max-1190` and so on), so `resources/skin/breakpoints.css`
//! narrows paddings and widths, and [`BrowserWindow::fit_to_width`] hides
//! what CSS cannot:
//! the details pane below 961 pixels, and the search box, some commands
//! and two columns below 681. Hiding the details pane this
//! way leaves the saved preference alone, so it comes back when the window
//! is wider again. The 1190-pixel column and sidebar widths of the web
//! stylesheet are overridden there by later `!important` rules, so they
//! are not ported.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::folder_view::details::DetailsColumns;
use crate::settings_page::PageWidth;

use super::details_pane::{PaneMode, PANE_WIDTH};
use super::folder_pane::FolderPane;
use super::tab_layout::TAB_WIDTH;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// The details pane's width at 1190 pixels (`.details{width:235px}`).
const NARROW_PANE_WIDTH: i32 = 235;
/// The details pane's width just above 960 pixels, below which it hides:
/// it narrows with the window from [`NARROW_PANE_WIDTH`] so the list keeps
/// room for its columns.
const NARROWEST_PANE_WIDTH: i32 = 180;
/// The widest window of the band where the pane narrows.
const PANE_NARROWS_FROM: i32 = 1190;
/// The narrowest window that still shows the pane.
const PANE_NARROWS_TO: i32 = 961;
/// A tab's width from 960 pixels down (`.tab{width:180px}`).
const NARROW_TAB_WIDTH: i32 = 180;
/// A tab's width from 680 pixels down (`.tab{width:150px}`).
const COMPACT_TAB_WIDTH: i32 = 150;

/// The band of widths the window is in, narrowest last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum WindowWidth {
    /// Wider than 1190 pixels: the full layout.
    #[default]
    Wide,
    /// 1051 to 1190 pixels: a narrower details pane and search box.
    Medium,
    /// 961 to 1050 pixels: the appearance button also loses its label.
    Reduced,
    /// 681 to 960 pixels: no details pane, narrower tabs.
    Narrow,
    /// 680 pixels or less: no search box, fewer commands and columns.
    Compact,
}

/// One `@media(max-width)` rule of the web stylesheet.
#[derive(Debug, Clone, Copy)]
struct WidthLimit {
    /// The widest window the rule applies to, in pixels.
    max_width: i32,
    /// The band that starts at this limit.
    band: WindowWidth,
    /// The CSS class of a window within the limit.
    css_class: &'static str,
}

/// Every width limit, widest first.
const LIMITS: [WidthLimit; 4] = [
    WidthLimit {
        max_width: 1190,
        band: WindowWidth::Medium,
        css_class: "max-1190",
    },
    WidthLimit {
        max_width: 1050,
        band: WindowWidth::Reduced,
        css_class: "max-1050",
    },
    WidthLimit {
        max_width: 960,
        band: WindowWidth::Narrow,
        css_class: "max-960",
    },
    WidthLimit {
        max_width: 680,
        band: WindowWidth::Compact,
        css_class: "max-680",
    },
];

impl WindowWidth {
    /// The band `width` pixels fall in.
    pub(super) fn for_width(width: i32) -> Self {
        // The narrowest limit the width is within decides.
        let narrowest_within = LIMITS.iter().rev().find(|limit| width <= limit.max_width);
        narrowest_within.map_or(WindowWidth::Wide, |limit| limit.band)
    }

    /// The CSS classes of a window in this band: one per limit it is in.
    pub(super) fn css_classes(self) -> Vec<&'static str> {
        LIMITS
            .iter()
            .filter(|limit| self >= limit.band)
            .map(|limit| limit.css_class)
            .collect()
    }

    /// Whether there is room for the details pane (`.details{display:none}`
    /// at 960 pixels).
    pub(super) fn has_room_for_details(self) -> bool {
        self < WindowWidth::Narrow
    }

    /// Whether the appearance button shows its "Light" or "Dark" label
    /// (`.appearance-label{display:none}` at 1050 pixels).
    pub(super) fn shows_appearance_label(self) -> bool {
        self < WindowWidth::Reduced
    }

    /// Whether the window is at its most compact (the 680-pixel rules).
    pub(super) fn is_compact(self) -> bool {
        self == WindowWidth::Compact
    }

    /// How much room the Settings page has: from 960 pixels down its rows
    /// put their controls under the text (`@media(max-width:900px)` in the
    /// Python settings page wrapped them).
    pub(super) fn settings_page_width(self) -> PageWidth {
        if self >= WindowWidth::Narrow {
            PageWidth::Narrow
        } else {
            PageWidth::Roomy
        }
    }

    /// A tab's width when there is room: [`TAB_WIDTH`], narrower from 960
    /// and again from 680 pixels.
    pub(super) fn tab_width(self) -> i32 {
        match self {
            WindowWidth::Wide | WindowWidth::Medium | WindowWidth::Reduced => TAB_WIDTH,
            WindowWidth::Narrow => NARROW_TAB_WIDTH,
            WindowWidth::Compact => COMPACT_TAB_WIDTH,
        }
    }
}

/// The details pane's width in a window `width` pixels wide with text
/// drawn `scale` times its 100% size: [`PANE_WIDTH`] above 1190 pixels;
/// below, from [`NARROW_PANE_WIDTH`] down to [`NARROWEST_PANE_WIDTH`] as
/// the window narrows towards 961 pixels, so the pane gives way to the
/// list rather than leaving its columns cut off. Larger text widens it as
/// much as the text grows, as it widens the navigation pane (ACC-012), so
/// its values do not wrap a few letters per line, but never past the room
/// the list keeps beside a navigation pane at its default width.
pub(super) fn details_pane_width_for(width: i32, scale: f64) -> i32 {
    let base = unscaled_details_pane_width(width);
    #[expect(clippy::cast_possible_truncation, reason = "pane widths are small")]
    let scaled = (f64::from(base) * scale.max(1.0)).round() as i32;
    let room = width - super::preferences::DEFAULT_SIDEBAR_WIDTH - super::preferences::FOLDER_PANE_ROOM;
    scaled.min(room.max(base))
}

/// The details pane's width when the user gave it `chosen` pixels by
/// dragging its edge and it shares `shared` pixels with the files: that
/// width, narrower where the files would lose their room, and never
/// narrower than the narrowest window gives it.
pub(super) fn chosen_details_pane_width(shared: i32, chosen: i32) -> i32 {
    let room = shared - super::preferences::FOLDER_PANE_ROOM;
    chosen.min(room).max(NARROWEST_PANE_WIDTH)
}

/// [`details_pane_width_for`] at 100% text.
fn unscaled_details_pane_width(width: i32) -> i32 {
    let band = WindowWidth::for_width(width);
    if band < WindowWidth::Medium {
        return PANE_WIDTH;
    }
    let width = width.clamp(PANE_NARROWS_TO, PANE_NARROWS_FROM);
    let span = PANE_NARROWS_FROM - PANE_NARROWS_TO;
    let shrink = NARROW_PANE_WIDTH - NARROWEST_PANE_WIDTH;
    NARROWEST_PANE_WIDTH + (width - PANE_NARROWS_TO) * shrink / span
}

impl BrowserWindow {
    /// Follows the window's width as GTK allocates it. The layout changes
    /// after the allocation, because changing styles during one would
    /// start it again.
    pub(super) fn follow_width(&self, width: i32) {
        self.fit_details_pane_width(width);
        self.fit_sidebar_to_window();
        let band = WindowWidth::for_width(width);
        if self.imp().window_width.replace(band) == band {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.fit_to_width(band)
        ));
    }

    /// Lays the window out for `band`.
    fn fit_to_width(&self, band: WindowWidth) {
        for limit in LIMITS {
            self.remove_css_class(limit.css_class);
        }
        for class in band.css_classes() {
            self.add_css_class(class);
        }
        self.fit_details_pane();
        self.tab_strip().set_tab_width(band.tab_width());
        self.fit_search_box();
        self.command_bar().fit_to_width(band);
        for pane in self.folder_panes() {
            self.fit_columns_in(pane);
        }
        self.settings_page().fit_to_width(band.settings_page_width());
        self.render_landing();
    }

    /// Shows the search box unless the window is at its most compact.
    /// Settings keeps it there too: it is the only place a settings
    /// search is typed.
    pub(super) fn fit_search_box(&self) {
        let compact = self.imp().window_width.get().is_compact();
        self.search_box().set_visible(!compact || self.shows_settings());
    }

    /// Shows the columns of `pane` that the window has room for.
    pub(super) fn fit_columns_in(&self, pane: &FolderPane) {
        let columns = if self.imp().window_width.get().is_compact() {
            DetailsColumns::NameAndSize
        } else {
            DetailsColumns::All
        };
        pane.details().show_columns(columns);
    }

    /// Gives the details pane its width for a window `width` pixels wide
    /// at the text size drawn now ([`details_pane_width_for`]), after the
    /// allocation under way, as a new width request during one would start
    /// it again.
    pub(super) fn fit_details_pane_width(&self, width: i32) {
        let wanted = self.details_pane_width_in(width);
        if self.details_pane().target_width() == wanted {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.details_pane().set_width(wanted)
        ));
    }

    /// The details pane's width in the window `width` pixels wide: the
    /// width the user gave it within the room there is
    /// ([`chosen_details_pane_width`]), or else the window's own
    /// ([`details_pane_width_for`]).
    fn details_pane_width_in(&self, width: i32) -> i32 {
        match self.details_pane().chosen_width() {
            Some(chosen) => chosen_details_pane_width(self.files_and_pane_width(width), chosen),
            None => details_pane_width_for(width, self.skin().drawn_text_size().scale()),
        }
    }

    /// Gives the details pane its width for the window as wide as it is
    /// now, at once: the user moved its edge, outside any allocation.
    pub(super) fn fit_details_pane_width_now(&self) {
        let width = self.width();
        if width <= 0 {
            return;
        }
        self.details_pane().set_width(self.details_pane_width_in(width));
    }

    /// The widest the user may make the details pane in the window as
    /// wide as it is now: what leaves the files their room beside the
    /// navigation pane, within the widths the settings keep.
    pub(super) fn widest_details_pane(&self) -> i32 {
        use super::details_pane::{LEAST_PANE_WIDTH, MOST_PANE_WIDTH};
        let width = self.width();
        if width <= 0 {
            return MOST_PANE_WIDTH;
        }
        chosen_details_pane_width(self.files_and_pane_width(width), MOST_PANE_WIDTH)
            .clamp(LEAST_PANE_WIDTH, MOST_PANE_WIDTH)
    }

    /// The width the files and the details pane share in the window
    /// `width` pixels wide: the workspace's, less the navigation pane and
    /// its handle while it shows. The navigation pane keeps the width it
    /// was given by a drag or by default, so it narrows for the files
    /// before the details pane does only when the details pane is at its
    /// narrowest.
    fn files_and_pane_width(&self, width: i32) -> i32 {
        let workspace = match self.workspace().width() {
            laid_out if laid_out > 0 => laid_out,
            _ => width,
        };
        if !self.sidebar().get_visible() {
            return workspace;
        }
        let sidebar = self
            .imp()
            .sidebar_wanted
            .get()
            .unwrap_or_else(|| self.default_sidebar_width());
        // The handle's whole box, its border included.
        #[expect(clippy::cast_possible_truncation, reason = "handle widths are small")]
        let handle = super::sidebar_resizer::paned_handle(self.workspace())
            .and_then(|handle| handle.compute_bounds(&handle))
            .map_or(0, |bounds| bounds.width().round() as i32);
        workspace - sidebar - handle
    }

    /// The width band the window is in now.
    pub(super) fn window_width(&self) -> WindowWidth {
        self.imp().window_width.get()
    }

    /// Shows the details pane while `win.details-pane` is on and the window
    /// has room for it. Hiding it for lack of room leaves the action, and
    /// so the saved preference, as it is.
    pub(super) fn fit_details_pane(&self) {
        let is_on = |action: WindowAction| {
            self.window_action_state(action)
                .and_then(|state| state.get::<bool>())
        };
        // Before the actions exist, the pane shows, as by default.
        let switched_on = match (is_on(WindowAction::DetailsPane), is_on(WindowAction::PreviewPane)) {
            (None, None) => true,
            (details, preview) => details.unwrap_or(false) || preview.unwrap_or(false),
        };
        let room = self.window_width().has_room_for_details();
        let shown = switched_on && room;
        // A button of the pane may hold the keyboard (Properties, say):
        // the folder takes it before the pane hides, rather than leaving GTK
        // to hand it to an unrelated control.
        let on_details =
            GtkWindowExt::focus(self).is_some_and(|focus| focus.is_ancestor(self.details_pane()));
        if !shown && on_details {
            self.folder_pane().focus_view();
        }
        self.details_pane().set_visible(shown);
    }

    /// Opens the pane at the right as `mode` says, closing the other kind,
    /// or closes it, as Windows' Details pane and Preview pane share one
    /// place (VIEW-070).
    pub(super) fn open_pane(&self, mode: PaneMode, shown: bool) {
        if shown {
            let other = match mode {
                PaneMode::Details => WindowAction::PreviewPane,
                PaneMode::Preview => WindowAction::DetailsPane,
            };
            self.set_action_state(other, &false.to_variant());
            self.details_pane().set_mode(mode);
            self.update_details_pane();
        }
        self.fit_details_pane();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window width and the layout it gets.
    struct WidthCase {
        width: i32,
        band: WindowWidth,
        classes: &'static [&'static str],
    }

    #[test]
    fn each_width_limit_of_the_web_stylesheet_starts_a_band() {
        let cases = [
            WidthCase {
                width: 1440,
                band: WindowWidth::Wide,
                classes: &[],
            },
            WidthCase {
                width: 1190,
                band: WindowWidth::Medium,
                classes: &["max-1190"],
            },
            WidthCase {
                width: 1000,
                band: WindowWidth::Reduced,
                classes: &["max-1190", "max-1050"],
            },
            WidthCase {
                width: 960,
                band: WindowWidth::Narrow,
                classes: &["max-1190", "max-1050", "max-960"],
            },
            WidthCase {
                width: 600,
                band: WindowWidth::Compact,
                classes: &["max-1190", "max-1050", "max-960", "max-680"],
            },
        ];
        for case in cases {
            let band = WindowWidth::for_width(case.width);
            assert_eq!(band, case.band, "{} pixels", case.width);
            assert_eq!(band.css_classes(), case.classes, "{} pixels", case.width);
        }
    }

    /// Larger text widens the details pane as it widens the navigation
    /// pane: twice the text, twice the width, as long as the list keeps
    /// its room beside a navigation pane at its default width; never
    /// narrower than at 100%.
    ///
    /// parity: ACC-012
    #[test]
    fn larger_text_widens_the_details_pane() {
        assert_eq!(details_pane_width_for(1366, 2.0), 524);
        assert_eq!(details_pane_width_for(1366, 1.5), 393);
        assert_eq!(details_pane_width_for(1366, 0.8), 262);
        assert_eq!(details_pane_width_for(1000, 2.0), 378);
        // 961 - 210 - 300 leaves the pane 451 pixels.
        assert_eq!(details_pane_width_for(961, 3.0), 451);
    }

    /// parity: LOOK-022
    #[test]
    fn narrow_windows_drop_the_details_pane_and_narrow_the_tabs() {
        assert!(WindowWidth::Reduced.has_room_for_details());
        assert!(!WindowWidth::Narrow.has_room_for_details());
        assert_eq!(details_pane_width_for(1320, 1.0), 262);
        assert_eq!(details_pane_width_for(1190, 1.0), 235);
        assert_eq!(details_pane_width_for(961, 1.0), 180);
        assert_eq!(details_pane_width_for(1000, 1.0), 189);
    }

    /// A width the user gave the pane leaves the files 300 pixels of the
    /// room they share, and is never under the narrowest window's 180.
    ///
    /// parity: PROP-041
    #[test]
    fn a_chosen_pane_width_leaves_the_files_their_room() {
        assert_eq!(chosen_details_pane_width(1200, 500), 500);
        assert_eq!(chosen_details_pane_width(700, 500), 400);
        assert_eq!(chosen_details_pane_width(400, 500), NARROWEST_PANE_WIDTH);
        assert_eq!(WindowWidth::Narrow.tab_width(), 180);
        assert_eq!(WindowWidth::Compact.tab_width(), 150);
        assert!(!WindowWidth::Reduced.shows_appearance_label());
    }
}
