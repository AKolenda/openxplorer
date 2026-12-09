// SPDX-License-Identifier: AGPL-3.0-only
//! A few folder panes on each side, so a tab gone back to finds its rows
//! still built.
//!
//! GTK keeps no rows of a list whose items are all replaced: giving the one
//! folder pane another tab's items built every row anew, up to two hundred
//! at once, and a new tab, a tab switch or a tab close held the window up
//! for that long (half a second on a desktop with GTK 4.14). Windows File
//! Explorer keeps each tab's view. Here each side of the window has a stack
//! of panes: the template's pane and [`EXTRA_PANES`] more, made with the
//! window so the window's set-up reaches them as it does the first. A tab
//! shows in the pane that showed it last, which still holds its items, so
//! giving them to it again changes nothing; a tab without one takes the pane
//! left unused longest, whose rows are built anew, as before.
//!
//! Only the pane shown on a side is the side's pane ([`BrowserWindow::pane_on`]):
//! the others keep their items, selection and scroll position out of sight,
//! and the window's handlers already act only for the active pane.

use std::cell::{Cell, OnceCell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::folder_pane::FolderPane;
use super::session::{PaneSide, TabId};
use super::BrowserWindow;

/// How many panes each side has besides the template's: the left one, which
/// every tab uses, keeps the last eight tabs shown, so going round several
/// tabs finds each built; the right one, used only by split tabs, the last
/// two. A pane costs about a millisecond to make; a tab kept, its rows.
const EXTRA_PANES: [usize; 2] = [7, 1];

/// The index of `side` in the per-side arrays.
const fn index(side: PaneSide) -> usize {
    match side {
        PaneSide::Start => 0,
        PaneSide::End => 1,
    }
}

/// What a pane last showed.
#[derive(Debug, Default, Clone, Copy)]
struct Slot {
    /// The tab whose items the pane holds, if any.
    tab: Option<TabId>,
    /// When the pane was last shown, in [`PanePool::clock`] ticks; the pane
    /// unused longest is the one given to a tab without one.
    used: u64,
}

/// The panes of both sides besides the template's, and which tab each
/// showed last.
#[derive(Debug, Default)]
pub(super) struct PanePool {
    /// The extra panes of each side, made once with the window.
    extra: OnceCell<[Vec<FolderPane>; 2]>,
    /// What each pane of each side showed last: the template's first.
    slots: RefCell<[Vec<Slot>; 2]>,
    /// The pane shown on each side.
    shown: [Cell<usize>; 2],
    /// Counts the panes shown, for [`Slot::used`].
    clock: Cell<u64>,
}

impl BrowserWindow {
    /// Makes the extra panes of both sides and puts them in their stacks,
    /// before the window's set-up, which reaches every pane.
    pub(super) fn make_pane_pool(&self) {
        let pool = &self.imp().pane_pool;
        let extra = [PaneSide::Start, PaneSide::End].map(|side| {
            let stack = self.pane_stack(side);
            (0..EXTRA_PANES[index(side)])
                .map(|_| {
                    let pane: FolderPane = gtk::glib::Object::new();
                    pane.add_css_class("folder-pane-host");
                    stack.add_child(&pane);
                    pane
                })
                .collect::<Vec<_>>()
        });
        *pool.slots.borrow_mut() = [0, 1].map(|side| vec![Slot::default(); extra[side].len() + 1]);
        pool.extra.set(extra).expect("a window makes its panes once");
    }

    /// The stack of panes on `side`.
    fn pane_stack(&self, side: PaneSide) -> &gtk::Stack {
        match side {
            PaneSide::Start => &self.imp().start_pane_stack,
            PaneSide::End => &self.imp().end_pane_stack,
        }
    }

    /// The pane `slot` of `side`: the template's first, then the extra ones.
    fn pane_in_slot(&self, side: PaneSide, slot: usize) -> &FolderPane {
        let imp = self.imp();
        match (slot, side) {
            (0, PaneSide::Start) => &imp.folder_pane,
            (0, PaneSide::End) => &imp.split_pane,
            (slot, side) => imp
                .pane_pool
                .extra
                .get()
                .and_then(|extra| extra[index(side)].get(slot - 1))
                .expect("a slot the pool has"),
        }
    }

    /// The pane shown on `side`.
    pub(super) fn shown_pane(&self, side: PaneSide) -> &FolderPane {
        self.pane_in_slot(side, self.imp().pane_pool.shown[index(side)].get())
    }

    /// Every folder pane of the window, shown or not, the left side's first:
    /// what a setting reaches.
    pub(super) fn all_panes(&self) -> Vec<&FolderPane> {
        let imp = self.imp();
        let mut panes: Vec<&FolderPane> = vec![&imp.folder_pane];
        let extra = imp.pane_pool.extra.get();
        panes.extend(extra.into_iter().flat_map(|extra| extra[0].iter()));
        panes.push(&imp.split_pane);
        panes.extend(extra.into_iter().flat_map(|extra| extra[1].iter()));
        panes
    }

    /// Shows on `side` the pane for tab `id`: the one that showed it last,
    /// which still holds its items, else the one unused longest. The pane
    /// it hid, if it showed another.
    pub(super) fn show_pane_of(&self, id: TabId, side: PaneSide) -> Option<&FolderPane> {
        let pool = &self.imp().pane_pool;
        let slot = {
            let session = self.imp().session.borrow();
            let mut slots = pool.slots.borrow_mut();
            let slots = &mut slots[index(side)];
            let kept = slots.iter().position(|slot| slot.tab == Some(id));
            // A pane whose tab is gone is free: the one shown first, as the
            // one pane went on to the next tab, with whatever style was
            // given it for that tab (a split closed, a tab received); then
            // another free one; else the one unused longest.
            let gone = |slot: &Slot| slot.tab.is_none_or(|tab| session.tab(tab).is_none());
            let shown = pool.shown[index(side)].get();
            let slot = kept
                .or_else(|| gone(&slots[shown]).then_some(shown))
                .unwrap_or_else(|| {
                    (0..slots.len())
                        .min_by_key(|&at| (!gone(&slots[at]), slots[at].used))
                        .expect("a side has a pane")
                });
            let tick = pool.clock.get() + 1;
            pool.clock.set(tick);
            slots[slot] = Slot {
                tab: Some(id),
                used: tick,
            };
            slot
        };
        let hidden = pool.shown[index(side)].replace(slot);
        if hidden == slot {
            return None;
        }
        // GtkStack hands the keyboard of the pane it hides to the one it
        // shows, as the one pane kept it; that does not make the pane
        // active, as the keyboard coming into a pane otherwise does
        // (follow_pane_activation), or the pane beside the active one would
        // take over. The caller puts the keyboard where it belongs
        // (show_tab_with).
        let flipping = self.imp().flipping_panes.replace(true);
        self.pane_stack(side)
            .set_visible_child(self.pane_in_slot(side, slot));
        self.imp().flipping_panes.set(flipping);
        Some(self.pane_in_slot(side, hidden))
    }

    /// Lets go of the pane that kept tab `id`, which closed. Out of sight,
    /// the pane gives up its items, and their rows, once the window has
    /// drawn what it shows now, unless a tab took the pane meanwhile.
    pub(super) fn release_pane_of(&self, id: TabId) {
        let pool = &self.imp().pane_pool;
        let mut freed = Vec::new();
        for side in [PaneSide::Start, PaneSide::End] {
            let mut slots = pool.slots.borrow_mut();
            if let Some(slot) = slots[index(side)]
                .iter_mut()
                .position(|slot| slot.tab == Some(id))
            {
                slots[index(side)][slot].tab = None;
                freed.push((side, slot));
            }
        }
        if freed.is_empty() {
            return;
        }
        gtk::glib::idle_add_local_once(gtk::glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || {
                for (side, slot) in freed {
                    let pool = &window.imp().pane_pool;
                    let still_free = pool.slots.borrow()[index(side)][slot].tab.is_none();
                    // The right side's pane is out of sight too while no
                    // tab is split.
                    let on_screen =
                        pool.shown[index(side)].get() == slot && window.pane_column(side).is_visible();
                    if still_free && !on_screen {
                        window
                            .pane_in_slot(side, slot)
                            .model()
                            .set_store(None::<&gtk::gio::ListStore>);
                    }
                }
            }
        ));
    }
}
