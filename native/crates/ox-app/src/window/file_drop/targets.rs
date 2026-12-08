// SPDX-License-Identifier: AGPL-3.0-only
//! The parts of the window that take dropped files (DND-011, DND-014,
//! DND-016, DND-025, DND-028, TAB-018): each zone's drop target, which
//! asks [`spot`] where a drop at a point goes, [`highlight`] to show it,
//! [`label`] to say on the drag icon what a release would do, and
//! [`autoscroll`] to scroll a zone the drag hovers near the edge of. As in
//! Windows Explorer, a folder a drag stays over never opens (DND-021).
//!
//! Ports `publishFileDragLayout` and `showFileDropHint` of
//! `v2.0.0:desktop/ui/app.js`. The web app published rectangles for the native
//! side to hit-test; here each part answers for a point itself, in its
//! own coordinates at its real size, so scaling and clipping need no
//! arithmetic.

mod autoscroll;
mod highlight;
mod label;
mod spot;
#[cfg(test)]
mod tests;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

pub(in crate::window) use autoscroll::{scroll_step, DragScroll, TICK as SCROLL_TICK};
pub(in crate::window) use label::DropLabels;

use spot::DropSpot;

use ox_core::location::is_archive_location;

use super::action::OfferedDrop;
use crate::window::file_drag::DraggedItems;
use crate::window::BrowserWindow;

/// Why a ZIP opened like a folder takes no drop, in the words of its
/// disabled Paste.
const ARCHIVE_IS_READ_ONLY: &str =
    crate::i18n::message_id("An archive is read-only. Extract it to add items.");

/// A part of the window that takes dropped files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropZone {
    /// A folder view.
    FolderView,
    /// The sidebar.
    Sidebar,
    /// The breadcrumbs.
    Breadcrumbs,
    /// The tabs.
    Tabs,
    /// A crumb's subfolder menu a drag opened (NAV-021).
    CrumbMenu,
    /// The navigation pane's folder tree (SIDE-028).
    FolderTree,
}

/// The formats a file drop target takes: this process's own dragged
/// items, and every format GTK reads a file list from.
fn file_drop_formats() -> gdk::ContentFormats {
    gdk::ContentFormatsBuilder::new()
        .add_type(DraggedItems::static_type())
        .add_type(gdk::FileList::static_type())
        .build()
        .union_deserialize_mime_types()
}

/// Every action a drop may run.
fn every_action() -> gdk::DragAction {
    gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK | gdk::DragAction::ASK
}

impl BrowserWindow {
    /// Lets `widget`, the window's `zone`, take dropped files.
    pub(in crate::window) fn attach_file_drop_zone(&self, widget: &impl IsA<gtk::Widget>, zone: DropZone) {
        let target = gtk::DropTargetAsync::new(Some(file_drop_formats()), every_action());
        let hover = glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |target: &gtk::DropTargetAsync, drop: &gdk::Drop, x: f64, y: f64| {
                window.hover_drop(zone, target, drop, x, y)
            }
        );
        target.connect_drag_enter(hover.clone());
        target.connect_drag_motion(hover);
        target.connect_drag_leave(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _| window.leave_drop_zone(zone)
        ));
        target.connect_drop(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            false,
            move |target, drop, x, y| window.take_drop(zone, target, drop, x, y)
        ));
        widget.add_controller(target);
    }

    /// A drag moves over `zone`: highlights where a drop would go and
    /// returns the action it would run, or none.
    fn hover_drop(
        &self,
        zone: DropZone,
        target: &gtk::DropTargetAsync,
        drop: &impl OfferedDrop,
        x: f64,
        y: f64,
    ) -> gdk::DragAction {
        if zone == DropZone::FolderView {
            // A drag over the other pane of a split tab makes it active,
            // so the drop goes where any drop on a folder view goes.
            let side = target.widget().and_then(|widget| self.side_holding(&widget));
            if let Some(side) = side {
                self.activate_pane(side);
            }
        }
        let spot = target
            .widget()
            .and_then(|widget| self.hover_drop_at(zone, &widget, x, y));
        match zone {
            DropZone::Breadcrumbs => {
                self.keep_drag_crumb_menu();
                self.open_subfolders_after_hover(x, y);
            }
            DropZone::CrumbMenu => self.keep_drag_crumb_menu(),
            DropZone::Sidebar => {
                self.close_drag_crumb_menu();
                self.hover_sidebar_during_drag(Some(y));
            }
            DropZone::FolderTree => {
                self.close_drag_crumb_menu();
                let position = self.folder_tree().folder_at(y).map(|(position, _)| position);
                self.folder_tree().expand_after_drag_hover(position);
            }
            DropZone::FolderView | DropZone::Tabs => self.close_drag_crumb_menu(),
        }
        // Asked at every motion, even where nothing takes the drop, so the
        // first offer is remembered as the drag reaches the window.
        if spot.is_none() && zone == DropZone::FolderView {
            self.explain_refused_drop(drop);
        }
        let action = self.hover_action(drop);
        self.show_drop_label(drop, spot.as_ref(), self.drop_run(drop));
        match spot {
            Some(_) => action,
            None => gdk::DragAction::empty(),
        }
    }

    /// A drag is at (`x`, `y`) of `widget`, the window's `zone`: scrolls
    /// the zone near its edge, and highlights where a drop would go.
    fn hover_drop_at(&self, zone: DropZone, widget: &gtk::Widget, x: f64, y: f64) -> Option<DropSpot> {
        if matches!(
            zone,
            DropZone::FolderView | DropZone::Sidebar | DropZone::FolderTree
        ) {
            self.scroll_drag_near_edge(widget, y);
        }
        let spot = self.drop_spot(zone, widget, x, y);
        self.show_drop_spot(zone, spot.as_ref());
        spot
    }

    /// The drag left `zone`, or dropped there: its highlight and any
    /// scrolling stop, and what was learnt about programs under it is
    /// forgotten, as they may change before the next drag.
    fn leave_drop_zone(&self, zone: DropZone) {
        self.show_drop_spot(zone, None);
        self.hide_drop_label();
        self.stop_drag_scroll();
        match zone {
            DropZone::FolderView => self.forget_program_checks(),
            DropZone::Breadcrumbs => self.leave_crumbs_during_drag(),
            DropZone::CrumbMenu => self.close_drag_crumb_menu(),
            DropZone::Sidebar => self.hover_sidebar_during_drag(None),
            DropZone::FolderTree => self.folder_tree().expand_after_drag_hover(None),
            // GTK can leave its own drop outline on the strip after a drop,
            // a thin line behind every tab but the one in front. The tab
            // under the drag has the strip's own highlight instead.
            DropZone::Tabs => self.tab_strip().unset_state_flags(gtk::StateFlags::DROP_ACTIVE),
        }
    }

    /// Takes `drop` at (`x`, `y`) of `zone`: finds where it goes, then
    /// reads its items and sends them there once the handler returned.
    fn take_drop(
        &self,
        zone: DropZone,
        target: &gtk::DropTargetAsync,
        drop: &gdk::Drop,
        x: f64,
        y: f64,
    ) -> bool {
        let Some(widget) = target.widget() else {
            return false;
        };
        let spot = self.drop_spot(zone, &widget, x, y);
        self.leave_drop_zone(zone);
        self.close_drag_crumb_menu();
        let (Some(spot), Some(run)) = (spot, self.drop_run(drop)) else {
            return false;
        };
        if let Err(refusal) = self.check_ready() {
            self.show_message(&refusal.to_string());
            return false;
        }
        self.remember_drop_point(&widget, x, y);
        let destination = spot.destination();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            drop,
            async move {
                window.receive_drop(drop, destination, run).await;
            }
        ));
        true
    }

    /// A drag is at `y` of the sidebar's list, or left it with `None`: a
    /// collapsed section held under it expands.
    /// Says once per drag why a folder view that shows a ZIP takes no
    /// drop: Windows adds dropped items to a zipped folder, this app's
    /// ZIPs are read-only (ARC-026), and GTK delivers no drop to a place
    /// that takes none, so the window says it while the drag hovers. A
    /// drag of the ZIP's own items, which starts over it, says nothing.
    fn explain_refused_drop(&self, drop: &impl OfferedDrop) {
        let shows_zip = self.current_uri().is_some_and(|uri| {
            is_archive_location(&uri) && !crate::window::archive_edit::is_editable_archive_folder(&uri)
        });
        if !shows_zip || drop.carries_archive_items() {
            return;
        }
        let identity = drop.identity();
        let said = self
            .imp()
            .explained_drop
            .replace(Some(identity.downgrade()))
            .and_then(|said| said.upgrade());
        if said.as_ref() != Some(&identity) {
            self.show_message(ox_core::i18n::gettext_static(ARCHIVE_IS_READ_ONLY));
        }
    }

    pub(in crate::window) fn hover_sidebar_during_drag(&self, y: Option<f64>) {
        self.sidebar().expand_after_drag_hover(y);
    }

    /// Keeps where a drop happened, in the folder pane's coordinates, for
    /// the drop menu.
    fn remember_drop_point(&self, widget: &gtk::Widget, x: f64, y: f64) {
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let point = graphene::Point::new(x as f32, y as f32);
        let in_pane = widget.compute_point(self.folder_pane(), &point).unwrap_or(point);
        self.imp()
            .drop_point
            .set((f64::from(in_pane.x()), f64::from(in_pane.y())));
    }
}
