// SPDX-License-Identifier: AGPL-3.0-only
//! A few folder panes on each side, so a tab gone back to finds its rows
//! still built.
//!
//! GTK keeps no rows of a list whose items are all replaced: giving the one
//! folder pane another tab's items built every row anew, up to two hundred
//! at once, and a new tab, a tab switch or a tab close held the window up
//! for that long (half a second on a desktop with GTK 4.14). Windows File
//! Explorer keeps each tab's view. Here each side of the window has a stack
//! of panes: the template's pane and up to [`EXTRA_PANES`] more. A tab
//! shows in the pane that showed it last, which still holds its items, so
//! giving them to it again changes nothing; a tab without one takes a free
//! pane, a new one, or the pane left unused longest, whose rows are built
//! anew.
//!
//! A pane is over two hundred widgets, so the window opens with the
//! template's panes only: making ten took a third of the time a window
//! needs to open. A tab that needs another pane has it made and set up as
//! the window set up the first ([`BrowserWindow::set_up_pane`]); one spare
//! is made while the window is idle, so opening a tab does not wait for it.
//!
//! Only the pane shown on a side is the side's pane ([`BrowserWindow::pane_on`]):
//! the others keep their items, selection and scroll position out of sight,
//! hidden so that GTK does not style their rows with the window's, and the
//! window's handlers already act only for the active pane.

use std::cell::{Cell, OnceCell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::folder_pane::FolderPane;
use super::session::{PaneSide, TabId};
use super::BrowserWindow;

/// How many panes each side has besides the template's: the left one, which
/// every tab uses, keeps the last eight tabs shown, so going round several
/// tabs finds each built; the right one, used only by split tabs, the last
/// two.
const EXTRA_PANES: [usize; 2] = [7, 1];

/// How long after a tab took its pane the next spare pane is made.
const SPARE_PANE_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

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
    /// The colours the pane was hidden in ([`crate::theme::Skin::color_changes`]);
    /// `None` until it was shown.
    colors: Option<u32>,
}

/// The panes of both sides besides the template's, and which tab each
/// showed last.
#[derive(Debug, Default)]
pub(super) struct PanePool {
    /// The extra panes of each side, each made when it is first needed, in
    /// order.
    extra: [[OnceCell<FolderPane>; EXTRA_PANES[0]]; 2],
    /// What each pane made on each side showed last: the template's first.
    slots: RefCell<[Vec<Slot>; 2]>,
    /// A spare pane is about to be made.
    spare_scheduled: Cell<bool>,
    /// The pane shown on each side.
    shown: [Cell<usize>; 2],
    /// Counts the panes shown, for [`Slot::used`].
    clock: Cell<u64>,
}

impl BrowserWindow {
    /// Readies the template's panes to show the first tabs.
    pub(super) fn start_pane_pool(&self) {
        *self.imp().pane_pool.slots.borrow_mut() = [vec![Slot::default()], vec![Slot::default()]];
    }

    /// Makes the next extra pane of `side`, out of sight and set up as the
    /// window's other panes are; `None` when the side has all of its panes.
    fn make_pane(&self, side: PaneSide) -> Option<usize> {
        let pool = &self.imp().pane_pool;
        let made = pool.slots.borrow()[index(side)].len() - 1;
        if made == EXTRA_PANES[index(side)] {
            return None;
        }
        let pane: FolderPane = gtk::glib::Object::new();
        pane.add_css_class("folder-pane-host");
        // GTK works out the style of every visible widget in the window,
        // in sight or not: the pane is hidden until a tab shows in it.
        pane.set_visible(false);
        self.pane_stack(side).add_child(&pane);
        pool.extra[index(side)][made]
            .set(pane.clone())
            .expect("each extra pane is made once");
        pool.slots.borrow_mut()[index(side)].push(Slot::default());
        self.set_up_pane(&pane);
        Some(made + 1)
    }

    /// Gives `pane`, made after the window's own set-up, everything that
    /// set-up and the choices made since gave the other panes. What a new
    /// window does for each of its panes belongs here too, in the order
    /// [`BrowserWindow::new`] does it.
    fn set_up_pane(&self, pane: &FolderPane) {
        let preferences = self.context().view_preferences();
        self.follow_header_sorting_of(pane);
        self.install_column_titles_of(pane);
        self.install_pane_input(pane);
        self.drop_stale_slow_clicks_of(pane);
        self.follow_selection_of(pane);
        self.connect_activation_of(pane);
        self.show_text_size_in(pane);
        self.zoom_with_wheel(pane);
        self.apply_preferences_to(pane, &preferences);
        self.apply_style_to(pane, &preferences.view_for(""));
        self.follow_item_checks_in(pane);
        self.follow_item_look_in(pane, &preferences);
        // The window's own choice, which a dialog does not save.
        let hidden = self.window_action_state(super::WindowAction::Hidden);
        if let Some(shown) = hidden.and_then(|state| state.get::<bool>()) {
            pane.model().set_show_hidden(shown);
        }
        self.follow_extensions_in(pane);
        self.show_click_mode_in(pane);
        pane.owners().set_hides_infotips(preferences.hide_infotips);
        self.follow_folders_first_in(pane, &preferences);
        self.fit_columns_in(pane);
        self.show_cut_items_in(pane);
        self.apply_chooser_listing_to(pane);
    }

    /// Makes one more left pane shortly, when every one made has a tab, so
    /// the next tab finds a pane ready.
    fn prepare_spare_pane(&self) {
        let pool = &self.imp().pane_pool;
        let needs_spare = {
            let slots = pool.slots.borrow();
            let left = &slots[index(PaneSide::Start)];
            left.len() <= EXTRA_PANES[index(PaneSide::Start)] && left.iter().all(|slot| slot.tab.is_some())
        };
        if !needs_spare || pool.spare_scheduled.replace(true) {
            return;
        }
        gtk::glib::timeout_add_local_full(
            SPARE_PANE_DELAY,
            gtk::glib::Priority::LOW,
            gtk::glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                gtk::glib::ControlFlow::Break,
                move || {
                    let pool = &window.imp().pane_pool;
                    pool.spare_scheduled.set(false);
                    let all_taken = pool.slots.borrow()[index(PaneSide::Start)]
                        .iter()
                        .all(|slot| slot.tab.is_some());
                    if all_taken {
                        window.make_pane(PaneSide::Start);
                    }
                    gtk::glib::ControlFlow::Break
                }
            ),
        );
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
            (slot, side) => imp.pane_pool.extra[index(side)][slot - 1]
                .get()
                .expect("a slot the pool has"),
        }
    }

    /// The pane shown on `side`.
    pub(super) fn shown_pane(&self, side: PaneSide) -> &FolderPane {
        self.pane_in_slot(side, self.imp().pane_pool.shown[index(side)].get())
    }

    /// Every folder pane made in the window, shown or not, the left side's first:
    /// what a setting reaches.
    pub(super) fn all_panes(&self) -> Vec<&FolderPane> {
        let imp = self.imp();
        let mut panes: Vec<&FolderPane> = vec![&imp.folder_pane];
        let extra = &imp.pane_pool.extra;
        panes.extend(extra[0].iter().filter_map(OnceCell::get));
        panes.push(&imp.split_pane);
        panes.extend(extra[1].iter().filter_map(OnceCell::get));
        panes
    }

    /// Shows on `side` the pane for tab `id`: the one that showed it last,
    /// which still holds its items, else the one unused longest. The pane
    /// it hid, if it showed another.
    pub(super) fn show_pane_of(&self, id: TabId, side: PaneSide) -> Option<&FolderPane> {
        let pool = &self.imp().pane_pool;
        let chosen = {
            let session = self.imp().session.borrow();
            let slots = pool.slots.borrow();
            let slots = &slots[index(side)];
            let kept = slots.iter().position(|slot| slot.tab == Some(id));
            // A pane whose tab is gone is free: the one shown first, as the
            // one pane went on to the next tab, with whatever style was
            // given it for that tab (a split closed, a tab received); then
            // another free one; else a new one, or the one unused longest.
            let gone = |slot: &Slot| slot.tab.is_none_or(|tab| session.tab(tab).is_none());
            let shown = pool.shown[index(side)].get();
            kept.or_else(|| gone(&slots[shown]).then_some(shown)).or_else(|| {
                (0..slots.len())
                    .filter(|&at| gone(&slots[at]))
                    .min_by_key(|&at| slots[at].used)
            })
        };
        let slot = chosen.or_else(|| self.make_pane(side)).unwrap_or_else(|| {
            let slots = pool.slots.borrow();
            (0..slots[index(side)].len())
                .min_by_key(|&at| slots[index(side)][at].used)
                .expect("a side has a pane")
        });
        let tick = pool.clock.get() + 1;
        pool.clock.set(tick);
        let colors = self.skin().color_changes();
        let hidden = pool.shown[index(side)].replace(slot);
        let hidden_in = {
            let mut slots = pool.slots.borrow_mut();
            let slots = &mut slots[index(side)];
            slots[slot].tab = Some(id);
            slots[slot].used = tick;
            slots[hidden].colors = Some(colors);
            slots[slot].colors
        };
        self.prepare_spare_pane();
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
        let pane = self.pane_in_slot(side, slot);
        if hidden_in.is_some_and(|hidden_in| hidden_in != colors) {
            pane.skip_fades_once();
        }
        pane.set_visible(true);
        self.pane_stack(side).set_visible_child(pane);
        // GtkStack only takes the other pane off the screen; hidden, its
        // rows are also left out when GTK styles the window again (a
        // theme, a width, a key held). They are styled once it shows again.
        let hidden = self.pane_in_slot(side, hidden);
        hidden.set_visible(false);
        self.imp().flipping_panes.set(flipping);
        Some(hidden)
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
