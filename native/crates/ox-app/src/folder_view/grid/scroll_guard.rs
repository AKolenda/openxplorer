// SPDX-License-Identifier: AGPL-3.0-only
//! Keeps `gtk_grid_view_scroll_to` off tiles GTK has not laid out (#582).
//!
//! GTK 4.18 and older give an item whose tile has no size yet a rectangle
//! whose width and height are never set (`gtk_grid_view_get_allocation`),
//! and `gtk_list_base_scroll_to_item` anchors the grid with it; GTK's main
//! branch now sets that rectangle to zero first. With the stack's garbage
//! there the grid's anchor and the widgets it keeps came from uninitialised
//! memory (Valgrind showed it), and the app crashed later, for example on
//! closing a window, after Large icons was chosen and its items were
//! clicked and selected before the grid had laid them out.
//!
//! A grid's tiles all get their size when it is allocated, so the guard
//! counts the grid as laid out from the frame clock's layout phase that
//! allocated it until its model is replaced or changes or it is mapped
//! again. A scroll asked for meanwhile selects at once, as GTK's would, and
//! moves the focus and the view right after GTK's layout, in the order
//! asked, each following its item as the model changes; GDK runs the
//! layout phase again for it, so it still shows in that frame. A scroll can also split a
//! tile of items without widgets into tiles without a size; a second
//! scroll into one of those in the same frame is left to GTK, as keyboard
//! moves need their scrolls at once and none was seen to go wrong.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// A scroll asked for before the grid was laid out.
struct PendingScroll {
    slot: u32,
    flags: gtk::ListScrollFlags,
    scroll: Option<gtk::ScrollInfo>,
}

/// The most scrolls that wait, the newest kept: a grid hidden behind
/// another view may be asked for many.
const MOST_PENDING: usize = 8;

/// Whether one grid is laid out, and the scrolls that wait until it is.
#[derive(Default)]
pub(super) struct ScrollGuard {
    laid_out: Cell<bool>,
    pending: RefCell<VecDeque<PendingScroll>>,
    layout_watch: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
    model_watch: RefCell<Option<(gio::ListModel, glib::SignalHandlerId)>>,
}

impl ScrollGuard {
    /// Watches `grid`: its frame clock tells when it has been laid out,
    /// and its model and mapping when its tiles change.
    pub(super) fn watch(self: &Rc<Self>, grid: &gtk::GridView) {
        grid.connect_realize(glib::clone!(
            #[weak(rename_to = guard)]
            self,
            move |grid| guard.watch_frames(grid)
        ));
        grid.connect_unrealize(glib::clone!(
            #[weak(rename_to = guard)]
            self,
            move |_| {
                guard.laid_out.set(false);
                if let Some((clock, handler)) = guard.layout_watch.take() {
                    clock.disconnect(handler);
                }
            }
        ));
        grid.connect_map(glib::clone!(
            #[weak(rename_to = guard)]
            self,
            move |_| guard.laid_out.set(false)
        ));
        grid.connect_model_notify(glib::clone!(
            #[weak(rename_to = guard)]
            self,
            move |grid| guard.watch_model(grid)
        ));
        self.watch_model(grid);
        if grid.is_realized() {
            self.watch_frames(grid);
        }
    }

    /// Follows the layout phases of `grid`'s window: after GTK's own
    /// layout, a grid mapped with a size has its tiles' sizes.
    fn watch_frames(self: &Rc<Self>, grid: &gtk::GridView) {
        let Some(clock) = grid.frame_clock() else {
            return;
        };
        if let Some((old, handler)) = self.layout_watch.take() {
            old.disconnect(handler);
        }
        let guard = Rc::downgrade(self);
        let grid = grid.downgrade();
        // After the window's own handler, which lays the widgets out.
        let handler = clock.connect_closure(
            "layout",
            true,
            glib::closure_local!(move |_: gdk::FrameClock| {
                if let (Some(guard), Some(grid)) = (guard.upgrade(), grid.upgrade()) {
                    guard.laid_out_now(&grid);
                }
            }),
        );
        self.layout_watch.replace(Some((clock, handler)));
    }

    /// Counts the grid as not laid out whenever its model, a new one or
    /// the same one changed, has new tiles. A new model drops the waiting
    /// scrolls; a change moves them with their items, or drops those
    /// whose item went.
    fn watch_model(self: &Rc<Self>, grid: &gtk::GridView) {
        self.laid_out.set(false);
        self.pending.borrow_mut().clear();
        if let Some((old, handler)) = self.model_watch.take() {
            old.disconnect(handler);
        }
        let Some(model) = grid.model().map(Cast::upcast::<gio::ListModel>) else {
            return;
        };
        let handler = model.connect_items_changed(glib::clone!(
            #[weak(rename_to = guard)]
            self,
            move |_, position, removed, added| {
                guard.laid_out.set(false);
                guard.pending.borrow_mut().retain_mut(|pending| {
                    if pending.slot < position {
                        true
                    } else if pending.slot < position + removed {
                        false
                    } else {
                        pending.slot = pending.slot - removed + added;
                        true
                    }
                });
            }
        ));
        self.model_watch.replace(Some((model, handler)));
    }

    /// GTK has laid the window out: the grid is laid out if it is shown
    /// with a size, and the waiting scrolls run.
    fn laid_out_now(&self, grid: &gtk::GridView) {
        if !grid.is_mapped() || grid.width() <= 0 || grid.height() <= 0 {
            return;
        }
        self.laid_out.set(true);
        self.run_pending(grid);
    }

    /// Runs the waiting scrolls in the order they were asked for. One
    /// that selects still selects only if the selection is still its item
    /// alone, as it was made at once: a newer selection stays.
    fn run_pending(&self, grid: &gtk::GridView) {
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        for PendingScroll {
            slot,
            mut flags,
            scroll,
        } in pending
        {
            if flags.contains(gtk::ListScrollFlags::SELECT) && !selects_only(grid, slot) {
                flags.remove(gtk::ListScrollFlags::SELECT);
            }
            scroll_now(grid, slot, flags, scroll);
        }
    }

    /// Moves to `slot` with `flags` now if `grid` is laid out, or selects
    /// at once and moves once it is.
    pub(super) fn scroll_to(
        &self,
        grid: &gtk::GridView,
        slot: u32,
        flags: gtk::ListScrollFlags,
        scroll: Option<gtk::ScrollInfo>,
    ) {
        if self.laid_out.get() {
            self.run_pending(grid);
            scroll_now(grid, slot, flags, scroll);
            return;
        }
        if flags.contains(gtk::ListScrollFlags::SELECT) {
            if let Some(model) = grid.model() {
                model.select_item(slot, true);
            }
        }
        let mut pending = self.pending.borrow_mut();
        if pending.len() == MOST_PENDING {
            pending.pop_front();
        }
        pending.push_back(PendingScroll { slot, flags, scroll });
        grid.queue_allocate();
    }

    /// Whether the grid has laid out its tiles since they last changed.
    pub(super) fn is_laid_out(&self) -> bool {
        self.laid_out.get()
    }

    /// Whether a scroll waits for the grid to be laid out.
    #[cfg(test)]
    pub(super) fn waits(&self) -> bool {
        !self.pending.borrow().is_empty()
    }
}

/// Whether `grid`'s selection is the item at `slot` alone: in a grouped
/// grid, the folder's, which also holds items of collapsed groups.
fn selects_only(grid: &gtk::GridView, slot: u32) -> bool {
    let Some(model) = grid.model() else {
        return false;
    };
    let (selection, target) = match model.downcast_ref::<super::GroupedSelection>() {
        Some(grouped) => (grouped.items().selection(), grouped.item_at(slot)),
        None => (model.selection(), Some(slot)),
    };
    target.is_some_and(|target| selection.size() == 1 && selection.contains(target))
}

/// Calls GTK's scroll on a laid-out grid, for an item it still has.
fn scroll_now(grid: &gtk::GridView, slot: u32, flags: gtk::ListScrollFlags, scroll: Option<gtk::ScrollInfo>) {
    let count = grid.model().map_or(0, |model| model.n_items());
    if slot < count {
        grid.scroll_to(slot, flags, scroll);
    }
}
