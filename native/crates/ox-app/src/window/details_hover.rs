// SPDX-License-Identifier: AGPL-3.0-only
//! The details pane following the pointer (PROP-010), as Dolphin's
//! Information panel does with "Show item under the pointer": while the
//! option is on, the pane describes the item under the pointer, and the
//! selection again once the pointer leaves the items. The pane's menu
//! saves its options here.

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::DetailsPaneOptions;

use super::actions::text_action;
use super::preferences::Preference;
use super::resting_pointer::is_real_movement;
use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::folder_view::item::FileItem;

impl BrowserWindow {
    /// Follows the pointer over the items of `view` for the details pane.
    pub(super) fn attach_details_hover(&self, view: &gtk::Widget) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |motion, x, y| {
                if is_real_movement(motion) {
                    window.pointer_over_items(&view, Some((x, y)));
                } else {
                    window.items_moved_under_pointer(&view, (x, y));
                }
            }
        ));
        motion.connect_leave(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |_| window.pointer_over_items(&view, None)
        ));
        view.add_controller(motion);
    }

    /// The pointer is at `point` in `view`, or has left it: the details
    /// pane describes the item under it while it follows the pointer. The
    /// status bar does not, as Windows Explorer's does not.
    pub(super) fn pointer_over_items(&self, view: &gtk::Widget, point: Option<(f64, f64)>) {
        // Hover descriptions belong to the active pane only.
        if self.side_holding(view) != Some(self.active_side()) {
            return;
        }
        let pane = self.details_pane();
        let item = point.and_then(|point| self.item_at(view, point));
        self.hover_folder(item.as_ref().map(FileItem::entry));
        if pane.options().follow_hover && pane.set_hovered(item) {
            self.update_details_pane();
        }
    }

    /// The items moved under the pointer resting at `point` in `view`, as
    /// scrolling does: one it was over that is elsewhere now is no longer
    /// described, and the pane goes back to the selection. The item there
    /// now is not followed until the pointer itself moves.
    fn items_moved_under_pointer(&self, view: &gtk::Widget, point: (f64, f64)) {
        if self.side_holding(view) != Some(self.active_side()) {
            return;
        }
        let item = self.item_at(view, point);
        self.keep_hovered_folder(item.as_ref().map(FileItem::entry));
        let pane = self.details_pane();
        let still_there = item.is_some() && pane.hovered() == item;
        if !still_there && pane.options().follow_hover && pane.set_hovered(None) {
            self.update_details_pane();
        }
    }

    /// The item at `point` in `view`, the active pane's.
    fn item_at(&self, view: &gtk::Widget, (x, y): (f64, f64)) -> Option<FileItem> {
        let pane = self.folder_pane();
        let position = pane.owners().position_at(view, x, y)?;
        pane.model().item(position)
    }

    /// Adds `win.details-pane-option`, which the pane's menu runs.
    pub(super) fn install_details_pane_actions(&self) {
        let option = text_action(WindowAction::DetailsPaneOption, |window, name| {
            window.details_pane().toggle_option(name);
        });
        self.add_action_entries([option]);
    }

    /// Saves the options chosen in the details pane's menu and redraws the
    /// pane with them.
    pub(super) fn details_options_changed(&self, options: DetailsPaneOptions) {
        self.save_preference(Preference::DetailsPaneOptions(options));
        self.update_details_pane();
    }
}
