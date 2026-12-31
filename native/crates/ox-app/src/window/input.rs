// SPDX-License-Identifier: AGPL-3.0-only
//! Keyboard and pointer input of the folder views and the address entry:
//! a new window's first keyboard focus, the keys and clicks that feed or
//! end type-to-select, a click on blank space, middle-click to open a
//! folder in a tab, and activation. Typing reaches type-to-select from the
//! views themselves and, after a click on the window's chrome, from the
//! window's own key handling. The typed prefix itself lives in
//! [`super::type_to_select`], the context menu in [`super::context_menu`].
//!
//! Ports `onKey` and the type-select glue in `v2.0.0:desktop/ui/app.js`
//! (`v2.0.0:desktop/tests/ui_type_select.py` is its specification): Escape first
//! clears the prefix and only then the selection; arrows, clicks,
//! shortcuts and leaving the view start a new prefix.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use super::activation::{activation_for, Activation};
use super::file_drop::DropZone;
use super::folder_pane::{FolderPane, PanePage};
use super::gestures;
use super::session::{Direction, Tab};
use super::split_view::is_plain_tab;
use super::type_to_select::monotonic_now;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Backspace, which goes back one step in the file list, as the keyboard
/// shortcuts window lists it beside Alt+Left.
pub(super) const BACK_KEY: &str = "BackSpace";

/// Escape, which clears the selection in the file list.
const CLEAR_KEY: &str = "Escape";

/// The file list's own keys and the commands they run, by detailed name,
/// for the registry ([`super::shortcut_registry`]): Backspace goes back
/// and Escape clears the selection, unless the user gave those commands
/// other keys. A typed prefix and an Open or Save dialog keep both.
pub(super) fn file_list_key_bindings() -> [(String, &'static str); 2] {
    [
        (WindowAction::Back.detailed_name(), BACK_KEY),
        (WindowAction::SelectNone.detailed_name(), CLEAR_KEY),
    ]
}

/// Whether a press on blank space with `modifiers` held keeps the
/// selection: Ctrl and Shift do, for the rubber band that may follow, which
/// toggles its items with Ctrl and adds them with Shift (SEL-012).
fn press_keeps_selection(modifiers: gdk::ModifierType) -> bool {
    modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
}

/// Whether (`x`, `y`) in the empty page `area` is on a part that takes
/// its own clicks: the message, which can be selected and copied, or Try
/// again.
fn is_on_focusable_part(area: &gtk::Widget, x: f64, y: f64) -> bool {
    area.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|picked| {
        std::iter::successors(Some(picked), WidgetExt::parent)
            .take_while(|widget| widget != area)
            .any(|widget| widget.is_focusable())
    })
}

/// How a folder opened with `modifiers` held opens (TAB-026): Ctrl in a new
/// tab behind, Ctrl+Shift in a new tab in front, Shift in a new window;
/// `None` opens it in place.
fn open_folder_action(modifiers: gdk::ModifierType) -> Option<WindowAction> {
    let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    match (ctrl, shift) {
        (true, true) => Some(WindowAction::OpenTab),
        (true, false) => Some(WindowAction::OpenTabBackground),
        (false, true) => Some(WindowAction::OpenWindow),
        (false, false) => None,
    }
}

/// Whether `key` starts or continues typed text: a printable character, or a
/// dead key or the Compose key, which the input method composes with the
/// keys after it.
pub(super) fn is_text_key(key: gdk::Key) -> bool {
    let printable = key.to_unicode().is_some_and(|character| !character.is_control());
    printable || key == gdk::Key::Multi_key || key.name().is_some_and(|name| name.starts_with("dead_"))
}

/// Keys that only modify another key; pressing one keeps the prefix, so
/// capitals and `AltGr` characters can be typed.
fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Caps_Lock
            | gdk::Key::Shift_Lock
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::ISO_Level3_Shift
            | gdk::Key::ISO_Level5_Shift
            | gdk::Key::Mode_switch
    )
}

impl BrowserWindow {
    /// Adds keyboard and pointer handling to both folder views, and makes
    /// Escape in the address entry return to the breadcrumbs.
    pub(super) fn install_input(&self) {
        for pane in self.folder_panes() {
            self.install_pane_input(pane);
        }
        self.follow_keyboard_item();
        self.install_selection_keys();
        self.install_tooltip_hiding();
        self.follow_resting_pointer();
        self.install_typing_anywhere();
        self.install_slow_click_rename();
        self.address_bar().connect_cancelled(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || {
                // The address being opened goes with the edit (VIEW-068).
                window.cancel_typed_opening();
                window.finish_address();
                // Esc is a key, so the list shows where the keyboard is.
                window.folder_pane().focus_an_item();
            }
        ));
        self.install_focus_regions();
        self.show_the_focus_ring_only_for_keyboard_moves();
        self.install_tab_order();
        super::menu_popover::close_menus_on_press(self);
    }

    /// Adds keyboard and pointer handling to the views of `pane`.
    pub(super) fn install_pane_input(&self, pane: &FolderPane) {
        let details = pane.details().column_view().clone();
        let grid = pane.icon_view().grid().clone();
        self.folder_input(details.upcast_ref());
        self.folder_input(grid.upcast_ref());
        let gallery = pane.gallery().canvas().clone();
        self.folder_input(gallery.upcast_ref());
        self.empty_folder_input(pane);
    }

    /// Focuses the file list once GTK has finished showing the window,
    /// which ends by focusing the first focusable widget (see
    /// [`Self::focus_new_file_list`]).
    pub(super) fn focus_file_list_once_shown(&self) {
        self.imp().file_list_awaits_focus.set(true);
        self.connect_map(|window| {
            glib::idle_add_local_once(glib::clone!(
                #[weak]
                window,
                move || window.focus_new_file_list()
            ));
        });
    }

    /// Gives a new window's file list keyboard focus once the window is
    /// shown and its first location is listed, as `#main` has focus when
    /// app.js starts, and again after Settings hides (see
    /// `settings_tab.rs`). An empty folder's page takes it as the list
    /// would. A landing page has nothing to focus, so nothing keeps focus:
    /// GTK would otherwise leave it on the first focusable widget, and a
    /// focused crumb draws the address bar's editing line.
    pub(super) fn focus_new_file_list(&self) {
        if !(self.is_mapped() && self.is_listed()) {
            return;
        }
        // Only when asked for: later listings leave focus where it is.
        let awaits_focus = self.imp().file_list_awaits_focus.replace(false);
        if !awaits_focus {
            return;
        }
        if matches!(
            self.folder_pane().page(),
            Some(PanePage::Listing | PanePage::Empty)
        ) {
            self.folder_pane().focus_view();
        } else {
            GtkWindowExt::set_focus(self, None::<&gtk::Widget>);
        }
    }

    /// Teaches the window that a printable key pressed while the keyboard is
    /// anywhere in its chrome belongs to the folder, as Windows Explorer's
    /// typing does: any click on a command, a crumb, a place or the Details
    /// pane leaves the keyboard on that control, and typing there still
    /// selects the next name in the list.
    fn install_typing_anywhere(&self) {
        let keys = gtk::EventControllerKey::new();
        // After the focused widget: text fields, the views and menus take
        // their own keys first.
        keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, key, _, modifiers| {
                window.type_to_select_from_elsewhere(controller, key, modifiers)
            }
        ));
        self.add_controller(keys);
    }

    /// Types `key` into the folder's type-to-select when the keyboard is on
    /// the window's chrome, moving it into the list first. A dialog, the
    /// Settings page, a text field, an open menu, the tab strip and a page
    /// without a list keep the key.
    fn type_to_select_from_elsewhere(
        &self,
        controller: &gtk::EventControllerKey,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let shortcut = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK
            | gdk::ModifierType::META_MASK;
        if modifiers.intersects(shortcut) {
            return glib::Propagation::Proceed;
        }
        if self.shows_settings() || self.dialog_in_front() || self.focus_is_in_text_field() {
            return glib::Propagation::Proceed;
        }
        // A key no row of an open menu took stays with the menu, and one a
        // tab did not take stays with the tab strip, as before chrome typing.
        let kept = GtkWindowExt::focus(self).is_some_and(|focus| {
            focus.ancestor(gtk::Popover::static_type()).is_some() || focus.is_ancestor(self.tab_strip())
        });
        if kept {
            return glib::Propagation::Proceed;
        }
        // A list that already has the keyboard typed the character itself,
        // a page without one, or whose rows "Working on it..." hides, has
        // nothing to select, and named keys are not text.
        let pane = self.folder_pane();
        let selectable = pane.page() == Some(PanePage::Listing) && pane.shows_rows();
        if !selectable || pane.view_has_focus() || !is_text_key(key) {
            return glib::Propagation::Proceed;
        }
        // The keyboard moves into the list first, so the input method of the
        // view shown, which its focus handler makes current, composes the
        // key as it does in the view itself: a dead key, a Compose sequence
        // or an IME commit types its text through the commit handler. The
        // context is taken out of its cell, since its commit can focus a row,
        // whose focus handler replaces it.
        pane.focus_view();
        let input = self.imp().typeahead_input.borrow().clone();
        let composed = controller
            .current_event()
            .is_some_and(|event| input.is_some_and(|input| input.filter_keypress(&event)));
        if composed {
            return glib::Propagation::Stop;
        }
        let Some(character) = key.to_unicode().filter(|character| !character.is_control()) else {
            return glib::Propagation::Proceed;
        };
        self.type_text(&character.to_string());
        glib::Propagation::Stop
    }

    /// Opens what was typed into the address bar when Enter is pressed.
    pub(super) fn connect_address_entry(&self) {
        self.address_bar().connect_submitted(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |address| window.submit_address(address)
        ));
        self.address_bar().connect_typed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |typed| window.complete_address(typed)
        ));
    }

    /// Enter and double-click open the activated item, and in Folder
    /// Options' single-click mode a single click ([`super::single_click`]). When it is one of
    /// several selected items, all of them open, as Dolphin's
    /// `itemsActivated` does (OPEN-003); an item outside a selection of
    /// several is never opened.
    pub(super) fn connect_view_activation(&self) {
        for pane in self.folder_panes() {
            self.connect_activation_of(pane);
        }
    }

    /// [`Self::connect_view_activation`] for one pane.
    pub(super) fn connect_activation_of(&self, pane: &FolderPane) {
        let details = pane.details();
        details.column_view().connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            details,
            move |_, row| {
                // Grouped, the rows list headings among the items.
                if let Some(position) = details.item_at(row) {
                    window.activate_from_view(position);
                }
            }
        ));
        pane.gallery().canvas().connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |position| window.activate_from_view(position)
        ));
        let icons = pane.icon_view();
        icons.grid().connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            icons,
            move |_, slot| {
                // Grouped Tiles and Content list headings among the
                // items (VIEW-071).
                if let Some(position) = icons.item_at(slot) {
                    window.activate_from_view(position);
                }
            }
        ));
    }

    /// Opens the item at `position` of the active pane, which Enter or a
    /// double-click activated. A folder opened with Ctrl goes to a new tab
    /// behind, with Ctrl+Shift to a new tab in front and with Shift to a
    /// new window, whatever is selected, as in Dolphin (TAB-026). With
    /// Folder Options' "Open each folder in its own window", a folder
    /// opened alone goes to a new window too, as in Windows
    /// ([`BrowserWindow::activate_item`]).
    pub(super) fn activate_from_view(&self, position: u32) {
        // In single-click mode the second press of a double-click opens
        // nothing more (SEL-018).
        if !self.swallows_activation() {
            self.open_from_view(position);
        }
    }

    /// Opens the item at `position` as [`Self::activate_from_view`] does,
    /// even during the second press of a double-click: the single click
    /// that started it, in single-click mode (SEL-018).
    pub(super) fn open_from_view(&self, position: u32) {
        // DND-007: the press or release of a drag never opens an item.
        if self.are_item_clicks_paused() {
            return;
        }
        let modifiers = self
            .imp()
            .view_modifiers
            .get()
            .unwrap_or(gdk::ModifierType::empty());
        let opened_elsewhere = open_folder_action(modifiers).zip(self.folder_in_view(position));
        if let Some((action, uri)) = opened_elsewhere {
            action.activate_from(self, Some(&uri.to_variant()));
            return;
        }
        let selected = self.folder_pane().model().selected_positions();
        let alone = selected.is_empty() || selected == [position];
        if alone {
            self.activate_item(position);
        } else if selected.contains(&position) {
            self.open_selection();
        }
    }

    /// Gives `view` type-to-select, the window's key handling, prefix
    /// resets on clicks, deselection by a click on blank space, the
    /// double-click on it that Settings chooses, rename by
    /// a slow second click on a name, Folder Options' single-click mode,
    /// middle-click to open a folder, the context menu, and file drag and
    /// drop.
    fn folder_input(&self, view: &gtk::Widget) {
        crate::folder_view::cells::label_view(view);
        let input = self.typing_input(view);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, key, _, modifiers| window.folder_key(controller, &input, key, modifiers)
        ));
        view.add_controller(keys);
        view.add_controller(self.blank_space_press(view));
        self.attach_empty_space_double_click(view, Self::is_empty_space_to_double_click);
        self.attach_slow_click_rename(view);
        self.attach_single_click(view);
        // After the press, which clears the selection the band starts from.
        self.attach_rubber_band(view);
        view.add_controller(self.folder_middle_click(view));
        self.attach_context_menu(view);
        self.attach_file_drag(view);
        self.attach_details_hover(view);
        self.attach_file_drop_zone(view, DropZone::FolderView);
    }

    /// Whether a `key` that starts from the current item comes too early:
    /// Back, Forward or Up returned to a folder whose rows are listed, but
    /// the item and the place it was left at come back only when the
    /// listing ends. Until then GTK would start from the first file, which
    /// is out of sight a moment later, so Delete could take the wrong one.
    /// What the user selected with the pointer meanwhile is theirs.
    fn comes_before_the_returned_item(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let starts_from_an_item = matches!(
            key,
            gdk::Key::Up
                | gdk::Key::KP_Up
                | gdk::Key::Down
                | gdk::Key::KP_Down
                | gdk::Key::Left
                | gdk::Key::KP_Left
                | gdk::Key::Right
                | gdk::Key::KP_Right
                | gdk::Key::Home
                | gdk::Key::KP_Home
                | gdk::Key::End
                | gdk::Key::KP_End
                | gdk::Key::Page_Up
                | gdk::Key::KP_Page_Up
                | gdk::Key::Page_Down
                | gdk::Key::KP_Page_Down
                | gdk::Key::space
                | gdk::Key::KP_Space
                | gdk::Key::Return
                | gdk::Key::KP_Enter
                | gdk::Key::ISO_Enter
        );
        starts_from_an_item
            && !modifiers.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK)
            && self
                .imp()
                .session
                .borrow()
                .active()
                .is_some_and(Tab::returns_to_a_place)
            && self.folder_pane().model().first_selected().is_none()
    }

    /// Whether a `key` that comes too early
    /// ([`Self::comes_before_the_returned_item`]) is let go, once what may
    /// belong to typed text had it:
    ///
    /// - a Space in a typed prefix is not let go, but goes the usual way;
    /// - every other key is given to the input method first, by `offer`: Enter
    ///   and Space end a composition, and arrows, Page keys, Home and End
    ///   choose in its list, which some show without a composition too;
    /// - only a Space with no prefix and no composition (`is_composing`) is
    ///   not given to it: it would come back as text and start a prefix.
    pub(super) fn lets_early_key_go(
        &self,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
        is_composing: bool,
        offer: impl FnOnce() -> bool,
    ) -> bool {
        if !self.comes_before_the_returned_item(key, modifiers) {
            return false;
        }
        if matches!(key, gdk::Key::space | gdk::Key::KP_Space) && !is_composing {
            let is_plain = !modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            return !(is_plain && self.imp().typeahead.borrow().is_active(monotonic_now()));
        }
        // Taken or not, the list never sees it.
        let _ = offer();
        true
    }

    /// A plain Up or Down, the first key after a folder opened from
    /// outside or typed into the address bar rang its first item without
    /// selecting it: the Details list moves on from that item and selects
    /// the one after (or before) it, as Windows 11 File Explorer does, where
    /// GTK would select the ringed item itself. `None` lets the key go on:
    /// another key, a selection or focus that changed meanwhile, or
    /// another view.
    fn step_from_ringed_item(
        &self,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> Option<glib::Propagation> {
        let ringed = self.imp().ringed_item.take()?;
        let held = gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        let forward = match key {
            gdk::Key::Down | gdk::Key::KP_Down => true,
            gdk::Key::Up | gdk::Key::KP_Up => false,
            _ => return None,
        };
        let pane = self.folder_pane();
        let unchanged = pane.view() == super::folder_pane::FolderView::Details
            && pane.model().selected_positions().is_empty()
            && pane.focused_position() == Some(ringed);
        if modifiers.intersects(held) || !unchanged {
            return None;
        }
        let last = pane.model().n_items().checked_sub(1)?;
        let target = if forward {
            (ringed + 1).min(last)
        } else {
            ringed.saturating_sub(1)
        };
        pane.select_and_reveal(target);
        Some(glib::Propagation::Stop)
    }

    /// Gives the empty page's whole area in `pane` what an empty folder takes in
    /// Windows Explorer: the folder's keys, focus on a click (but not on
    /// the selectable message or Try again), the folder's
    /// right-click menu (New, Paste) and drops into the folder. Item
    /// gestures (rename, rubber band, dragging items out) have no items to
    /// act on here.
    fn empty_folder_input(&self, pane: &super::folder_pane::FolderPane) {
        let area = &pane.empty_area();
        let input = self.typing_input(area);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            area,
            #[weak]
            pane,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, key, _, modifiers| {
                // Tab moves through the message and Try again of "This
                // location is unavailable" before anything else, also
                // where Tab switches split panes.
                if is_plain_tab(key, modifiers) && pane.shows_unavailable_page() {
                    return glib::Propagation::Proceed;
                }
                // Space and Enter on Try again, or on the selectable
                // message, belong to them: the folder's Space would select
                // an item there is not.
                let on_a_part = GtkWindowExt::focus(&window).is_some_and(|focus| focus != area);
                let activates = matches!(
                    key,
                    gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter
                );
                if on_a_part && activates {
                    return glib::Propagation::Proceed;
                }
                window.folder_key(controller, &input, key, modifiers)
            }
        ));
        area.add_controller(keys);
        let press = gtk::GestureClick::new();
        press.set_button(gdk::BUTTON_PRIMARY);
        press.connect_pressed(glib::clone!(
            #[weak]
            pane,
            move |_, _, x, y| {
                // The message can be selected and copied, and Try again
                // pressed: a click on them keeps its own focus.
                if !is_on_focusable_part(&pane.empty_area(), x, y) {
                    pane.focus_view();
                }
            }
        ));
        area.add_controller(press);
        self.attach_empty_space_double_click(area, |window, area, x, y| {
            !window.dialog_in_front() && !is_on_focusable_part(area, x, y)
        });
        self.attach_context_menu(area);
        self.attach_file_drop_zone(area, DropZone::FolderView);
        // A landing page's blank space (Home, This PC) has the page's menu,
        // as Windows 11's; its tiles and rows claim their own right-clicks.
        if let Some(scroll) = pane.landing().ancestor(gtk::ScrolledWindow::static_type()) {
            self.attach_context_menu(&scroll);
        }
    }

    /// The input method that turns key presses in `view` into text for
    /// type-to-select. Like GTK's own text widgets, it knows `view` only
    /// while `view` is realized: GTK's Wayland input method would otherwise
    /// ask a destroyed view for its position.
    fn typing_input(&self, view: &gtk::Widget) -> gtk::IMMulticontext {
        let input = gtk::IMMulticontext::new();
        view.connect_realize(glib::clone!(
            #[strong]
            input,
            move |view| input.set_client_widget(Some(view))
        ));
        view.connect_unrealize(glib::clone!(
            #[strong]
            input,
            move |_| {
                input.focus_out();
                input.set_client_widget(None::<&gtk::Widget>);
            }
        ));
        input.connect_commit(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, text| window.type_text(text)
        ));
        view.add_controller(self.typing_focus(&input));
        input
    }

    /// Tells `input` when the view gains and loses keyboard focus; losing
    /// it also ends a typed prefix.
    fn typing_focus(&self, input: &gtk::IMMulticontext) -> gtk::EventControllerFocus {
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            input,
            move |_| {
                input.focus_in();
                // Keys typed on the window's chrome compose here too.
                window.imp().typeahead_input.replace(Some(input.clone()));
            }
        ));
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            input,
            move |_| {
                input.focus_out();
                window.reset_typeahead();
            }
        ));
        focus
    }

    /// Handles a key in a folder view before the view does.
    fn folder_key(
        &self,
        controller: &gtk::EventControllerKey,
        input: &gtk::IMMulticontext,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        // Keys typed while an item is renamed in place belong to its field.
        if self.focus_is_in_text_field() {
            return glib::Propagation::Proceed;
        }
        self.imp().view_modifiers.set(Some(modifiers));
        let is_composing = !input.preedit_string().0.is_empty();
        let offer = || {
            let event = controller.current_event();
            event.is_some_and(|event| input.filter_keypress(&event))
        };
        if self.lets_early_key_go(key, modifiers, is_composing, offer) {
            return glib::Propagation::Stop;
        }
        if let Some(handled) = self.step_from_ringed_item(key, modifiers) {
            return handled;
        }
        if is_plain_tab(key, modifiers) && self.tab_to_other_pane() {
            return glib::Propagation::Stop;
        }
        if let Some(handled) = self.group_heading_key(key, modifiers) {
            return handled;
        }
        if let Some(handled) = self.grouped_details_end_key(key, modifiers) {
            return handled;
        }
        self.select_heading_after_key(key, modifiers);
        if let Some(handled) = self.grouped_grid_key(key, modifiers) {
            return handled;
        }
        let shortcut =
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK;
        if modifiers.intersects(shortcut) {
            // Ctrl+F, Ctrl+C and friends end a typed prefix.
            self.reset_typeahead();
            return glib::Propagation::Proceed;
        }
        if let Some(handled) = self.prefix_editing_key(controller, input, key) {
            return handled;
        }
        if let Some(handled) = self.grid_row_key(key, modifiers) {
            return handled;
        }
        if let Some(handled) = self.tree_key(key, modifiers) {
            return handled;
        }
        // The input method composes text before it reaches type-to-select.
        let consumed = controller
            .current_event()
            .is_some_and(|event| input.filter_keypress(&event));
        if consumed {
            return glib::Propagation::Stop;
        }
        if !is_modifier_key(key) {
            // Arrows, Home, End, Enter: navigation starts a new prefix.
            self.reset_typeahead();
        }
        glib::Propagation::Proceed
    }

    /// Escape, Backspace and Space, which act on a typed prefix first:
    /// Escape clears the prefix, and only without one cancels a file
    /// dialog or clears the selection; Backspace erases a
    /// typed character, and only without a prefix goes back, as in
    /// Dolphin and Explorer (NAV-004), or in an Open or Save dialog opens
    /// the folder one level up, as Windows 11 does there, once the input
    /// method did not take it for text it is composing; Space is prefix
    /// text, and only without one selects the current item. `None` for
    /// every other key.
    fn prefix_editing_key(
        &self,
        controller: &gtk::EventControllerKey,
        input: &gtk::IMMulticontext,
        key: gdk::Key,
    ) -> Option<glib::Propagation> {
        let now = monotonic_now();
        let prefix_active = self.imp().typeahead.borrow().is_active(now);
        match key {
            gdk::Key::Escape if prefix_active => {
                input.reset();
                self.reset_typeahead();
            }
            // In an Open or Save dialog Escape cancels, as in Windows,
            // even with items selected.
            gdk::Key::Escape if self.is_picking() => self.cancel_picking(),
            gdk::Key::Escape
                if super::shortcut_registry::file_list_keeps(
                    &WindowAction::SelectNone.detailed_name(),
                    CLEAR_KEY,
                ) =>
            {
                self.clear_selection();
            }
            // BACK_KEY, as the keyboard shortcuts window lists it.
            gdk::Key::BackSpace if prefix_active => self.erase_typed_character(now),
            gdk::Key::BackSpace
                if self.is_picking()
                    || super::shortcut_registry::file_list_keeps(
                        &WindowAction::Back.detailed_name(),
                        BACK_KEY,
                    ) =>
            {
                let composing = controller
                    .current_event()
                    .is_some_and(|event| input.filter_keypress(&event));
                // "Backspace: Open a folder one level up if a folder is
                // selected in the Save As or Open dialog box" (Windows'
                // keyboard shortcuts, support.microsoft.com): Up, not
                // Back; at / there is nothing above.
                if !composing && self.is_picking() {
                    self.go_up();
                } else if !composing {
                    self.go_history(Direction::Backward);
                }
            }
            // Space selects the current item, unless a prefix is typed, as
            // in Windows Explorer; with Settings' quick preview on (the
            // default), it also shows the item in the quick preview.
            gdk::Key::space if !prefix_active => {
                self.select_current_item();
                self.quick_preview_with_space();
            }
            _ => return None,
        }
        Some(glib::Propagation::Stop)
    }

    /// Space: adds the item with keyboard focus to the selection, as in
    /// Dolphin and Explorer, and never removes it (GTK's own Space toggles
    /// it; Ctrl+Space still does).
    fn select_current_item(&self) {
        let pane = self.folder_pane();
        let current = GtkWindowExt::focus(self).and_then(|focus| pane.owners().position_of(&focus));
        if let Some(position) = current {
            if !pane.model().selection().is_selected(position) {
                pane.model().selection().select_item(position, false);
            }
        }
    }

    /// A primary press on blank space in `view`, below the rows or between
    /// the tiles, clears the selection and keeps keyboard focus on the
    /// view, as in Windows Explorer and Dolphin; with Ctrl or Shift held
    /// the selection stays. A drag from there draws a rubber band
    /// ([`super::rubber_band`]). A press on the empty part of an unselected
    /// details row keeps the selection: released there, the row's own click
    /// selects the row (Ctrl toggles it, Shift extends to it), and dragged
    /// from there, the band replaces the selection as it moves.
    fn blank_space_press(&self, view: &gtk::Widget) -> gtk::GestureClick {
        let press = gtk::GestureClick::new();
        press.set_button(gdk::BUTTON_PRIMARY);
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        press.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |press, presses, x, y| {
                window.imp().view_modifiers.set(Some(press.current_event_state()));
                if !window.are_item_clicks_paused()
                    && window.press_heading(&view, x, y, presses, press.current_event_state())
                {
                    return;
                }
                if window.are_item_clicks_paused() || !window.is_blank_space(&view, x, y) {
                    return;
                }
                if window.is_beside_item(&view, x, y) {
                    return;
                }
                if !press_keeps_selection(press.current_event_state()) {
                    window.folder_pane().model().select_none();
                }
                window.folder_pane().focus_view();
            }
        ));
        press
    }

    /// Whether (`x`, `y`) in `view` is its blank space: inside the list,
    /// not on an item or a group's heading, and not on the column titles.
    /// The empty part of an unselected details row is blank space too
    /// ([`Self::is_beside_item`]), and so is the room around an item's box
    /// in the icon sizes, Tiles and Content, where nothing lights up.
    pub(super) fn is_blank_space(&self, view: &gtk::Widget, x: f64, y: f64) -> bool {
        // A group's heading collapses its group on a click (VIEW-022).
        if super::group_headings::heading_at(view, x, y).is_some() {
            return false;
        }
        let owners = self.folder_pane().owners();
        if owners.position_at(view, x, y).is_some() {
            return self.is_beside_item(view, x, y);
        }
        // Between two icons' boxes, or under a box shorter than its row,
        // GTK's slot for the item reaches; Windows 11 takes it for empty
        // space, as nothing lights up there.
        if owners.is_beside_item_box(view, x, y) {
            return true;
        }
        // The details view's rows are an inner list view; its titles are
        // not inside it. The icon grid is the list itself, and a group's
        // heading row in grouped Tiles and Content is blank space too.
        view.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|picked| {
            &picked == view
                || picked.ancestor(gtk::ListView::static_type()).is_some()
                || crate::folder_view::cells::is_in_group_slot(&picked)
        })
    }

    /// Whether (`x`, `y`) in `view` is on the empty part of an unselected
    /// details row: past the end of its name, or in its other columns. As
    /// in Windows Explorer, only the icon and the name (with the check box
    /// and the expand arrow before them) are the item to drag there, so a
    /// drag from the rest of the row draws a rubber band, even in a folder
    /// whose rows fill the view. A click there still selects the row, as
    /// Windows' full-row select does. A selected row stays the item across
    /// its width, and so does every tile of the icon views. A drop still
    /// goes into the folder of the whole row.
    pub(super) fn is_beside_item(&self, view: &gtk::Widget, x: f64, y: f64) -> bool {
        if !view.is::<gtk::ColumnView>() {
            return false;
        }
        let pane = self.folder_pane();
        let Some(position) = pane.owners().position_at(view, x, y) else {
            return false;
        };
        if pane.model().selection().is_selected(position) {
            return false;
        }
        let Some(cell) = pane.owners().file_cell_at(position, view) else {
            return false;
        };
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let in_view = gtk::graphene::Point::new(x as f32, y as f32);
        view.compute_point(&cell, &in_view)
            .is_some_and(|point| cell.is_past_name(point))
    }

    /// Middle-click on a folder opens it in a tab without selecting it;
    /// files are never launched this way.
    fn folder_middle_click(&self, view: &gtk::Widget) -> gtk::GestureClick {
        gestures::middle_click(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |gesture, x, y| {
                // A sign-in or another dialog in front takes the clicks.
                if window.dialog_in_front() {
                    return;
                }
                let Some(uri) = window.folder_at(&view, x, y) else {
                    return;
                };
                window.reset_typeahead();
                let action = gestures::open_action(gesture.current_event_state());
                action.activate_from(&window, Some(&uri.to_variant()));
            }
        ))
    }

    /// The location of the folder at (`x`, `y`) in `view`, if a folder is
    /// there.
    fn folder_at(&self, view: &gtk::Widget, x: f64, y: f64) -> Option<String> {
        let position = self.folder_pane().owners().position_at(view, x, y)?;
        self.folder_in_view(position)
    }

    /// The location of the folder at `position` of the active pane, if a
    /// folder is there.
    pub(super) fn folder_in_view(&self, position: u32) -> Option<String> {
        let item = self.folder_pane().model().item(position)?;
        match activation_for(item.entry()) {
            Activation::Folder(uri) => Some(uri),
            Activation::File | Activation::Archive | Activation::Refused(_) => None,
        }
    }
}

/// The class the focused row or tile of a folder view has while the
/// window's keyboard focus is on it, which outlines it (folder-views.css).
pub(super) const KEYBOARD_IN_CLASS: &str = "keyboard-in";

impl BrowserWindow {
    /// Marks the row or tile of a folder view that has the keyboard with
    /// [`KEYBOARD_IN_CLASS`], and only it, only while the window is active:
    /// as in Windows 11 File Explorer, the focused item draws its outline
    /// only while the list has the keyboard, whatever state GTK leaves on
    /// the row it last focused once the keyboard moves to the navigation
    /// pane or the address bar. The class is on the item, not the list: a
    /// class the list gained or lost made GTK restyle every row of it, two
    /// hundred at a time, whenever the keyboard came or went, a tab switch
    /// among those times.
    fn follow_keyboard_item(&self) {
        self.connect_focus_widget_notify(BrowserWindow::mark_keyboard_item);
        self.connect_is_active_notify(BrowserWindow::mark_keyboard_item);
    }

    /// Moves [`KEYBOARD_IN_CLASS`] to the item that has the keyboard now.
    fn mark_keyboard_item(&self) {
        let item = gtk::prelude::GtkWindowExt::focus(self)
            .filter(|_| self.is_active())
            .and_then(|focus| keyboard_item(&focus));
        let marked = &self.imp().keyboard_item;
        let old = marked.upgrade();
        if old == item {
            return;
        }
        if let Some(old) = old {
            old.remove_css_class(KEYBOARD_IN_CLASS);
        }
        if let Some(item) = &item {
            item.add_css_class(KEYBOARD_IN_CLASS);
        }
        marked.set(item.as_ref());
    }
}

/// The row of a Details list or the tile of an icon view of the folder
/// views that is `focus` or holds it, if `focus` is in one.
fn keyboard_item(focus: &gtk::Widget) -> Option<gtk::Widget> {
    let mut item = focus.clone();
    loop {
        let parent = item.parent()?;
        let view = if parent.is::<gtk::GridView>() {
            Some(parent.clone())
        } else if parent.is::<gtk::ListView>() {
            parent.parent().filter(ObjectExt::is::<gtk::ColumnView>)
        } else {
            None
        };
        if let Some(view) = view {
            return view.has_css_class("files").then_some(item);
        }
        item = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: SEL-002
    #[test]
    fn ctrl_or_shift_keeps_the_selection_on_blank_space() {
        assert!(!press_keeps_selection(gdk::ModifierType::empty()));
        assert!(press_keeps_selection(gdk::ModifierType::CONTROL_MASK));
        assert!(press_keeps_selection(gdk::ModifierType::SHIFT_MASK));
    }

    /// parity: SEL-029
    #[test]
    fn modifier_keys_keep_the_typed_prefix() {
        for key in [gdk::Key::Shift_L, gdk::Key::Caps_Lock, gdk::Key::ISO_Level3_Shift] {
            assert!(is_modifier_key(key), "{key:?}");
        }
        for key in [gdk::Key::Down, gdk::Key::Home, gdk::Key::Return] {
            assert!(!is_modifier_key(key), "{key:?}");
        }
    }

    /// parity: SEL-021, SEL-029
    #[test]
    fn only_printable_and_dead_keys_become_text() {
        for name in [
            "a",
            "A",
            "space",
            "eacute",
            "dead_acute",
            "dead_grave",
            "Multi_key",
        ] {
            let key = gdk::Key::from_name(name).unwrap_or_else(|| panic!("{name} is a key"));
            assert!(is_text_key(key), "{name}");
        }
        for key in [
            gdk::Key::Return,
            gdk::Key::KP_Enter,
            gdk::Key::Tab,
            gdk::Key::Escape,
            gdk::Key::BackSpace,
            gdk::Key::Delete,
            gdk::Key::Left,
            gdk::Key::F2,
            gdk::Key::Shift_L,
        ] {
            assert!(!is_text_key(key), "{key:?}");
        }
    }
}
