// SPDX-License-Identifier: AGPL-3.0-only
//! The navigation pane (sidebar).
//!
//! Ports `renderSidebar` and `.sidebar` in `v2.0.0:desktop/ui/app.js` and
//! `style.css`: the rows of [`entries::sidebar_entries`], separated by
//! list-row headers so keyboard and screen-reader users never land on an
//! empty separator row. As in Windows 11's navigation pane, nothing is
//! pinned below the list: the Python app's "Map network drive" button
//! (`.sidebar-bottom`) is gone, and Map network drive is in This PC's and
//! Network's menus and in their "…". Rows run [`WindowAction::GoTo`] or
//! [`WindowAction::MountVolume`]; a middle-click or Ctrl+click opens a
//! place in a tab, and the current location highlights the closest place
//! that holds it.
//! A right-click opens the row's menu: a Quick access pin's ([`menu`],
//! `sidebarMenu` in app.js), or a drive's or a network location's
//! (`driveMenu` and `networkLocationMenu`,
//! [`PlaceMenu`](super::place_menus::PlaceMenu)), or This PC's or
//! Network's, laid out as Windows 11's.
//!
//! [`Sidebar`] is a `GtkBox` subclass that keeps the entries its rows show,
//! so the list's header function and its middle-click and right-click
//! handlers read them through the pane itself. Where a drop on it goes is
//! [`drop_spots`]'s; collapsing This PC and Network is [`collapsing`]'s.

mod collapsing;
mod drop_spots;
pub(super) mod entries;
mod keeping;
pub(super) mod menu;
pub(super) mod network_tree;
pub(super) mod row;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::location::same_location;

use super::context_menu::{menu_style_for, MENU_KEY, SHIFT_F10_KEY};
use super::folder_tree::FolderTree;
use super::menu_popover::{MenuPopover, MenuStyle};
use super::window_action::WindowAction;
use super::{gestures, preferences};

pub(super) use drop_spots::SidebarDropSpot;
pub(super) use entries::{recent_and_bin_entries, sidebar_entries};
use entries::{RowLevel, RowTarget, Section, SidebarEntry};

/// Whether a row shows something hidden, listed while "Show all
/// entries" is on (SIDE-010).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum HiddenRow {
    /// A row shown as usual.
    #[default]
    Shown,
    /// A standard folder hidden from Quick access.
    Place,
    /// A row of a hidden section.
    Section,
}

/// The pane's class while the pointer is over it.
const POINTER_OVER_CLASS: &str = "pointer-over";

/// The class that dims a hidden row.
const HIDDEN_ROW_CLASS: &str = "hidden-place";

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{FolderTree, HiddenRow, MenuPopover, Section, SidebarEntry};

    /// Private state of [`super::Sidebar`].
    #[derive(Debug, Default)]
    pub(crate) struct Sidebar {
        /// The rows, built by `constructed`.
        pub(super) list: OnceCell<gtk::ListBox>,
        /// The folder tree below them (SIDE-028).
        pub(super) folder_tree: OnceCell<FolderTree>,
        /// What each row shows and does, in row order.
        pub(super) entries: RefCell<Vec<SidebarEntry>>,
        /// The rows' context menu, built by `constructed`.
        pub(super) menu: OnceCell<MenuPopover>,
        /// The row that menu keeps dark (`menu_hover.rs`).
        pub(super) menu_row: OnceCell<super::super::menu_hover::MenuRow>,
        /// Where in the list the menu last opened, for "Show more options",
        /// which opens the classic menu there.
        pub(super) menu_point: Cell<Option<(f64, f64)>>,
        /// The row the Menu key or Shift+F10 opened the menu from, which
        /// takes the keyboard back when the menu closes.
        pub(super) menu_opener: glib::WeakRef<gtk::Widget>,
        /// The rows' icon size in pixels, 0 for automatic (SIDE-012).
        pub(super) icon_size: Cell<u32>,
        /// Mounted drives show a capacity bar under their name (SIDE-018),
        /// with Settings' "Show more items in the navigation pane".
        pub(super) capacity_bars: Cell<bool>,
        /// A folder dropped on Gallery's lower edge pins it: Quick access
        /// is shown, empty and has no row of its own to drop on (SIDE-034).
        pub(super) pins_after_gallery: Cell<bool>,
        /// Which rows show something hidden, in row order (SIDE-010).
        pub(super) hidden_rows: RefCell<Vec<HiddenRow>>,
        /// Whether anything is hidden, which "Show all entries" lists.
        pub(super) anything_hidden: Cell<bool>,
        /// The sections collapsed with their chevron or the arrow keys
        /// (SIDE-033). Network starts collapsed, as in Windows 11, where
        /// expanding it looks for the computers on the network; so do the
        /// colour tags, which Windows has not, so This PC stays in view.
        pub(super) collapsed: RefCell<Vec<Section>>,
        /// The collapsed section a drag is held over, and the wait before
        /// it expands (DND-027).
        pub(super) drag_expand: RefCell<Option<(Section, glib::SourceId)>>,
        /// The location last given to `select`, whose closest place is
        /// highlighted.
        pub(super) location: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sidebar {
        const NAME: &'static str = "OxSidebar";
        type Type = super::Sidebar;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Sidebar {
        fn constructed(&self) {
            self.parent_constructed();
            self.collapsed.replace(vec![Section::Network, Section::Tags]);
            self.obj().build_pane();
        }

        fn dispose(&self) {
            if let Some(menu) = self.menu.get() {
                menu.unparent();
            }
        }
    }

    impl WidgetImpl for Sidebar {}
    impl BoxImpl for Sidebar {}
}

glib::wrapper! {
    /// The navigation pane: the scrolling list, and the folder tree below
    /// it while shown.
    pub(crate) struct Sidebar(ObjectSubclass<imp::Sidebar>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Sidebar {
    /// The list of rows.
    pub(super) fn list(&self) -> &gtk::ListBox {
        self.imp().list.get().expect("constructed builds the list")
    }

    /// The folder tree below the places.
    pub(super) fn folder_tree(&self) -> &FolderTree {
        self.imp()
            .folder_tree
            .get()
            .expect("constructed builds the folder tree")
    }

    /// Builds the list and the folder tree into the pane.
    fn build_pane(&self) {
        self.set_orientation(gtk::Orientation::Vertical);
        self.add_css_class("sidebar");
        self.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Folders and network locations",
        ))]);
        // Its own class: the sidebar's row rules must not reach the rows
        // of its right-click menu, which the file list's menu rules draw.
        // A tree, as Narrator reads Windows 11's "Navigation pane tree":
        // This PC and Network hold their drives and computers a level
        // down, and expand and collapse.
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .css_classes(["places"])
            .accessible_role(gtk::AccessibleRole::Tree)
            .build();
        list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Navigation pane",
        ))]);
        self.separate_sections(&list);
        self.open_places_on_middle_click(&list);
        self.open_places_in_tabs_on_ctrl_click(&list);
        self.open_menus_on_right_click(&list);
        self.collapse_sections_with_arrow_keys(&list);
        self.track_the_pointer();
        self.toggle_sections_on_double_click(&list);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            // The list is never narrower than the narrowest saved sidebar.
            .min_content_width(*preferences::sidebar_widths().start())
            .vexpand(true)
            .child(&list)
            .build();
        crate::resting_scroll_bar::ignore_made_up_movement(&scroller);
        // The folder tree, while shown, takes the lower part (SIDE-028).
        let folder_tree = FolderTree::default();
        let panes = gtk::Paned::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_child(&scroller)
            .end_child(&folder_tree)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .vexpand(true)
            .build();
        self.append(&panes);
        let imp = self.imp();
        imp.list.set(list).expect("constructed runs once per object");
        imp.folder_tree
            .set(folder_tree)
            .expect("constructed runs once per object");
    }

    /// Marks the pane with `pointer-over` while the pointer is over it or
    /// any row inside it, from which the skin shows the chevrons that
    /// "Hide expand arrows" hides (SIDE-032), as Windows does. A motion
    /// controller's contains-pointer, rather than GTK's :hover on the
    /// pane, so it holds whichever GTK 4 version and compositor run it.
    fn track_the_pointer(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_contains_pointer_notify(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |motion| {
                if motion.contains_pointer() {
                    sidebar.add_css_class(POINTER_OVER_CLASS);
                } else {
                    sidebar.remove_css_class(POINTER_OVER_CLASS);
                }
            }
        ));
        self.add_controller(motion);
    }

    /// Draws a divider above every row that starts a new group of
    /// sections ([`Section::group`]), as Windows 11's navigation pane
    /// divides Home, the pinned folders and This PC with Network.
    fn separate_sections(&self, list: &gtk::ListBox) {
        list.set_header_func(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |row, before| {
                let group = |row: &gtk::ListBoxRow| sidebar.section_of(row).map(Section::group);
                let starts_group = before.is_some_and(|before| group(before) != group(row));
                if starts_group {
                    row.set_header(Some(&section_separator()));
                } else {
                    row.set_header(None::<&gtk::Widget>);
                }
            }
        ));
    }

    /// The section of the entry `row` shows.
    fn section_of(&self, row: &gtk::ListBoxRow) -> Option<Section> {
        let index = usize::try_from(row.index()).ok()?;
        let entries = self.imp().entries.borrow();
        entries.get(index).map(|entry| entry.section)
    }

    /// A middle-click on a place opens it in a tab; volumes that still
    /// have to be mounted do nothing.
    fn open_places_on_middle_click(&self, list: &gtk::ListBox) {
        let gesture = gestures::middle_click(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |gesture, x, y| {
                let Some(uri) = sidebar.clicked_location(x, y) else {
                    return;
                };
                let action = gestures::open_action(gesture.current_event_state());
                action.activate_from(&sidebar, Some(&uri.to_variant()));
            }
        ));
        list.add_controller(gesture);
    }

    /// Ctrl+click on a place opens it in a background tab and
    /// Ctrl+Shift+click in a tab in front, as in Dolphin's Places panel;
    /// a plain click goes on to the row. Like a middle-click it acts on
    /// release, so Ctrl+drag still drags the place: a drag cancels it.
    fn open_places_in_tabs_on_ctrl_click(&self, list: &gtk::ListBox) {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pending: Rc<RefCell<Option<(WindowAction, String)>>> = Rc::default();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            #[strong]
            pending,
            move |gesture, _, x, y| {
                let action = tab_action_for_click(gestures::held_modifiers(gesture));
                let target = action.zip(sidebar.clicked_location(x, y));
                if target.is_none() {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
                pending.replace(target);
            }
        ));
        click.connect_stopped(glib::clone!(
            #[strong]
            pending,
            move |_| {
                pending.take();
            }
        ));
        click.connect_cancel(glib::clone!(
            #[strong]
            pending,
            move |_, _| {
                pending.take();
            }
        ));
        click.connect_released(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |gesture, _, _, _| {
                let Some((action, uri)) = pending.take() else {
                    return;
                };
                // Claiming keeps the row from also opening in this tab.
                gesture.set_state(gtk::EventSequenceState::Claimed);
                action.activate_from(&sidebar, Some(&uri.to_variant()));
            }
        ));
        list.add_controller(click);
    }

    /// A right-click on a row opens its menu there, in the style the file
    /// list's right-click menu takes (the Settings choice "Right-click
    /// menu"), or the classic one while Shift is held, as in Windows 11.
    /// From the keyboard, the Menu key and Shift+F10 open the focused
    /// row's menu, as on the file list, Shift+F10 the classic menu when
    /// the Settings choice "Shift+F10 opens the classic menu" is on.
    fn open_menus_on_right_click(&self, list: &gtk::ListBox) {
        let menu = MenuPopover::new(Vec::new());
        // Placed as the file list's right-click menu is: at the pointer,
        // without a drop-down's offset.
        menu.set_offset(0, 0);
        menu.set_position(gtk::PositionType::Bottom);
        menu.set_parent(self);
        // As on the file list and the tabs, the row a key opened the menu
        // from takes the keyboard back when it closes, Escape included.
        menu.connect_closed(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |_| {
                // Kept for "Show more options", which reopens the menu.
                if let Some(row) = sidebar.imp().menu_opener.upgrade() {
                    if row.is_drawable() {
                        row.grab_focus();
                    }
                }
            }
        ));
        self.imp()
            .menu_row
            .set(super::menu_hover::MenuRow::of(&menu))
            .expect("constructed runs once per object");
        self.imp()
            .menu
            .set(menu)
            .expect("constructed runs once per object");
        // The release opens the menu, as in Windows Explorer, so a
        // right-button drag can start from the press (DND-027).
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.connect_released(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            move |gesture, _, x, y| {
                let style = menu_style_for(sidebar.preferred_menu_style(), gesture.current_event_state());
                sidebar.imp().menu_opener.set(None);
                if sidebar.show_menu(x, y, style, false) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            }
        ));
        list.add_controller(click);
        list.add_controller(self.menu_shortcuts());
    }

    /// The Menu key and Shift+F10 on the list.
    fn menu_shortcuts(&self) -> gtk::ShortcutController {
        let shortcuts = gtk::ShortcutController::new();
        for (key, shift_f10) in [(MENU_KEY, false), (SHIFT_F10_KEY, true)] {
            let action = gtk::CallbackAction::new(glib::clone!(
                #[weak(rename_to = sidebar)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    let style = if shift_f10 {
                        sidebar.shift_f10_menu_style()
                    } else {
                        sidebar.preferred_menu_style()
                    };
                    if sidebar.show_focused_row_menu(style) {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                }
            ));
            let trigger = gtk::ShortcutTrigger::parse_string(key);
            shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
        }
        // Alt+Enter opens the Properties of the focused row's folder or
        // drive, as a drive's menu says, or This PC's where its menu has
        // them. It never reaches the file list's selection.
        let properties = gtk::CallbackAction::new(glib::clone!(
            #[weak(rename_to = sidebar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                let Some(entry) = sidebar.focused_entry() else {
                    return glib::Propagation::Proceed;
                };
                match &entry.target {
                    RowTarget::Location(uri) if !ox_core::location::is_virtual_location(uri) => {
                        WindowAction::PropertiesOf.activate_from(&sidebar, Some(&uri.to_variant()));
                    }
                    RowTarget::Location(_)
                        if entry.level == RowLevel::Group
                            && entry.section == Section::ThisPc
                            && crate::integration::system_information().is_some() =>
                    {
                        WindowAction::SystemProperties.activate_from(&sidebar, None);
                    }
                    _ => {}
                }
                glib::Propagation::Stop
            }
        ));
        // Alt+Enter, or the keys the user gave Properties.
        let keys =
            || super::shortcut_registry::command_keys("win.properties", &["<Alt>Return", "<Alt>KP_Enter"]);
        super::shortcut_registry::add_live_shortcuts(&shortcuts, keys, &properties);
        shortcuts
    }

    /// The drive whose row has the keyboard, if a drive's row has it:
    /// what Ctrl+C copies there, as Windows Explorer copies the focused
    /// item of its navigation pane.
    pub(in crate::window) fn focused_drive(&self) -> Option<String> {
        let row = self.list().focus_child().and_downcast::<gtk::ListBoxRow>()?;
        let focus = self.root().and_then(|root| root.focus())?;
        if !(focus == *row.upcast_ref::<gtk::Widget>() || focus.is_ancestor(&row)) {
            return None;
        }
        let index = usize::try_from(row.index()).ok()?;
        let entries = self.imp().entries.borrow();
        match &entries.get(index)?.menu {
            Some(super::place_menus::PlaceMenu::Drive { uri, .. }) => Some(uri.clone()),
            _ => None,
        }
    }

    /// The entry of the focused row, if any.
    fn focused_entry(&self) -> Option<SidebarEntry> {
        let row = self.list().focus_child().and_downcast::<gtk::ListBoxRow>()?;
        let index = usize::try_from(row.index()).ok()?;
        self.imp().entries.borrow().get(index).cloned()
    }

    /// The style the window's file list opens its right-click menu in;
    /// the compact one outside a window.
    fn preferred_menu_style(&self) -> MenuStyle {
        self.root()
            .and_downcast::<super::BrowserWindow>()
            .map_or(MenuStyle::Compact, |window| window.preferred_menu_style())
    }

    /// The style Shift+F10 opens in the window's file list; the compact
    /// one outside a window.
    fn shift_f10_menu_style(&self) -> MenuStyle {
        self.root()
            .and_downcast::<super::BrowserWindow>()
            .map_or(MenuStyle::Compact, |window| window.shift_f10_menu_style())
    }

    /// Opens the menu of the focused row in `style`, below the start of
    /// its label; false without a focused row.
    fn show_focused_row_menu(&self, style: MenuStyle) -> bool {
        let list = self.list();
        let Some(row) = list.focus_child().and_downcast::<gtk::ListBoxRow>() else {
            return false;
        };
        let Some(bounds) = row.compute_bounds(list) else {
            return false;
        };
        let x = f64::from(bounds.x()) + 24.0;
        let y = f64::from(bounds.y() + bounds.height() / 2.0);
        self.imp().menu_opener.set(Some(row.upcast_ref()));
        self.show_menu(x, y, style, true)
    }

    /// Opens the menu of the row labelled `label` as a right-click on its
    /// label does, for the snapshot hook's `place-menu=` step; false
    /// without such a row or menu.
    pub(crate) fn open_row_menu_as_pointer(&self, label: &str) -> bool {
        let index = self
            .imp()
            .entries
            .borrow()
            .iter()
            .position(|entry| entry.label == label);
        let list = self.list();
        let Some(row) = index
            .and_then(|index| i32::try_from(index).ok())
            .and_then(|index| list.row_at_index(index))
        else {
            return false;
        };
        let Some(bounds) = row.compute_bounds(list) else {
            return false;
        };
        let x = f64::from(bounds.x()) + 60.0;
        let y = f64::from(bounds.y() + bounds.height() / 2.0);
        self.imp().menu_opener.set(None);
        self.show_menu(x, y, self.preferred_menu_style(), false)
    }

    /// "Show more options": the classic menu of the row whose compact
    /// menu was open, where it was.
    pub(super) fn show_more_options(&self) {
        if let Some((x, y)) = self.imp().menu_point.get() {
            let menu = self.imp().menu.get().expect("constructed builds the menu");
            let by_keyboard = menu.keyboard_used_last();
            self.show_menu(x, y, MenuStyle::Classic, by_keyboard);
        }
    }

    /// Opens the menu of the row at (`x`, `y`) of the list in `style`;
    /// false where the row has none. The classic style underlines its
    /// access keys when `by_keyboard` opened it.
    fn show_menu(&self, x: f64, y: f64, style: MenuStyle, by_keyboard: bool) -> bool {
        let Some((entries, strip)) = self.menu_at(y, style) else {
            return false;
        };
        self.imp().menu_point.set(Some((x, y)));
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let in_list = gtk::graphene::Point::new(x as f32, y as f32);
        let Some(point) = self.list().compute_point(self, &in_list) else {
            return false;
        };
        let menu = self.imp().menu.get().expect("constructed builds the menu");
        menu.set_legacy_look(style == MenuStyle::Classic, by_keyboard);
        menu.set_windows_10_look(super::context_menu::windows_10_menus(self));
        menu.set_entries(entries);
        menu.set_style_and_strip(style, strip);
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let target = gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
        menu.set_pointing_to(Some(&target));
        menu.popup();
        if !by_keyboard {
            #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
            let row = self.list().row_at_y(y as i32);
            if let (Some(row), Some(menu_row)) = (row, self.imp().menu_row.get()) {
                menu_row.keep_dark(&row);
            }
        }
        true
    }

    /// Right-clicks the row labelled `label`, pressing and releasing the
    /// button, and returns the sidebar's menu, for tests.
    #[cfg(test)]
    pub(super) fn right_click_row(&self, label: &str) -> MenuPopover {
        // A refresh can replace the rows before GTK lays them out. Resolve
        // the current row each time and hit-test it just as menu_at does.
        let row_middle = || {
            let index = self.labels().iter().position(|shown| shown == label)?;
            let row = self.list().row_at_index(i32::try_from(index).ok()?)?;
            let bounds = row.compute_bounds(self.list())?;
            let middle = bounds.y() + bounds.height() / 2.0;
            #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
            let hit = self.list().row_at_y(middle as i32)?;
            (bounds.height() > 0.0 && hit == row).then_some(f64::from(middle))
        };
        crate::test_support::harness::wait_until(&format!("the sidebar row {label} to be laid out"), || {
            row_middle().is_some()
        });
        let middle = row_middle().expect("the right-clicked row is laid out");
        let right_click = self
            .list()
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .filter_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
            .find(|click| click.button() == gdk::BUTTON_SECONDARY)
            .expect("the sidebar takes right-clicks");
        right_click.emit_by_name::<()>("pressed", &[&1_i32, &1.0_f64, &middle]);
        right_click.emit_by_name::<()>("released", &[&1_i32, &1.0_f64, &middle]);
        self.imp()
            .menu
            .get()
            .expect("constructed builds the menu")
            .clone()
    }

    /// The location of the row at `y` in the list, if it opens one.
    pub(super) fn location_at(&self, y: f64) -> Option<String> {
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let row = self.list().row_at_y(y as i32)?;
        let index = usize::try_from(row.index()).ok()?;
        let entries = self.imp().entries.borrow();
        match &entries.get(index)?.target {
            RowTarget::Location(uri) => Some(uri.clone()),
            RowTarget::MountVolume(_)
            | RowTarget::PinDropTail
            | RowTarget::SavedSearch(_)
            | RowTarget::TagSearch(_)
            | RowTarget::ToggleSection(_) => None,
        }
    }

    /// The location a click at (`x`, `y`) in the list opens: its row's,
    /// unless it lands on a chevron, which only collapses or expands its
    /// section (SIDE-033).
    pub(super) fn clicked_location(&self, x: f64, y: f64) -> Option<String> {
        let picked = self.list().pick(x, y, gtk::PickFlags::DEFAULT);
        if picked.is_some_and(|widget| row::is_on_chevron(&widget)) {
            return None;
        }
        self.location_at(y)
    }

    /// Replaces the rows.
    pub(super) fn set_entries(&self, entries: Vec<SidebarEntry>) {
        // A dimmed row is not told from its entry.
        let is_dimmed = |row: &HiddenRow| *row != HiddenRow::Shown;
        let kept = if self.imp().hidden_rows.borrow().iter().any(is_dimmed) {
            Vec::new()
        } else {
            keeping::kept_rows(&self.imp().entries.borrow(), &entries)
        };
        self.draw_entries(entries, &kept);
    }

    /// Replaces the rows but those `kept`, whose old and new places it
    /// gives.
    fn draw_entries(&self, entries: Vec<SidebarEntry>, kept: &[(usize, usize)]) {
        let list = self.list();
        let row_at = |index: usize| {
            i32::try_from(index)
                .ok()
                .and_then(|index| list.row_at_index(index))
        };
        // The row with the keyboard keeps it when the rows are drawn
        // again, as when a drive's folders arrive while it is expanded
        // from the keyboard.
        let focused = list
            .focus_child()
            .and_downcast::<gtk::ListBoxRow>()
            .filter(WidgetExt::has_focus)
            .and_then(|row| usize::try_from(row.index()).ok())
            .filter(|index| !kept.iter().any(|(old, _)| old == index))
            .and_then(|index| {
                self.imp()
                    .entries
                    .borrow()
                    .get(index)
                    .map(|entry| entry.target.clone())
            });
        if kept.is_empty() {
            list.remove_all();
        } else {
            let mut staying = kept.iter().rev().map(|(old, _)| *old).peekable();
            let count = self.imp().entries.borrow().len();
            for index in (0..count).rev() {
                if staying.next_if_eq(&index).is_none() {
                    if let Some(row) = row_at(index) {
                        list.remove(&row);
                    }
                }
            }
        }
        let mut staying = kept.iter().map(|(_, new)| *new).peekable();
        let rows: Vec<(usize, gtk::ListBoxRow)> = entries
            .iter()
            .enumerate()
            .filter(|(index, _)| staying.next_if_eq(index).is_none())
            .map(|(index, entry)| {
                let is_collapsed = self.is_collapsed(entry.section);
                (index, row::sidebar_row(entry, self.row_look(), is_collapsed))
            })
            .collect();
        // The header function reads the entries as the rows are added.
        self.imp().entries.replace(entries);
        self.imp().hidden_rows.replace(Vec::new());
        // GTK styles every row after one that shows before it has a style,
        // which takes longest where most rows stay: there a new row has its
        // own, which asking for its colour makes GTK work out, before it
        // shows.
        let styles_first = rows.len() < kept.len();
        for (index, row) in &rows {
            let shows = row.get_visible();
            row.set_visible(shows && !styles_first);
            list.insert(row, i32::try_from(*index).unwrap_or(-1));
            if styles_first {
                row.color();
                row.set_visible(shows);
            }
        }
        if !kept.is_empty() {
            // The dividers go by the rows' places, which are right only now,
            // and a drag may be over another row than the highlighted one.
            list.invalidate_headers();
            self.show_drop_spot(None);
        }
        if let Some(target) = focused {
            let index = self
                .imp()
                .entries
                .borrow()
                .iter()
                .position(|entry| entry.target == target);
            if let Some(row) = index.and_then(row_at) {
                row.grab_focus();
            }
        }
    }

    /// Replaces the rows with `rows`, dimming the hidden ones shown, and
    /// records whether `anything_hidden` (SIDE-010).
    pub(super) fn set_rows(&self, rows: Vec<(SidebarEntry, HiddenRow)>, anything_hidden: bool) {
        let (entries, hidden): (Vec<SidebarEntry>, Vec<HiddenRow>) = rows.into_iter().unzip();
        self.set_entries(entries);
        self.mark_hidden(hidden);
        self.imp().anything_hidden.set(anything_hidden);
    }

    /// Redraws the one row that goes to the same place as `entry` as
    /// `entry`, keeping its selection, focus and dimming; the other rows
    /// stay as they are. False when no row goes there.
    pub(super) fn replace_entry(&self, entry: SidebarEntry) -> bool {
        let imp = self.imp();
        let Some(index) = imp
            .entries
            .borrow()
            .iter()
            .position(|row| row.target == entry.target)
        else {
            return false;
        };
        let Ok(position) = i32::try_from(index) else {
            return false;
        };
        let Some(old) = self.list().row_at_index(position) else {
            return false;
        };
        imp.entries.borrow_mut()[index] = entry;
        let row = {
            let entries = imp.entries.borrow();
            let entry = &entries[index];
            row::sidebar_row(entry, self.row_look(), self.is_collapsed(entry.section))
        };
        let hidden = imp.hidden_rows.borrow().get(index).copied().unwrap_or_default();
        if hidden != HiddenRow::Shown {
            row.add_css_class(HIDDEN_ROW_CLASS);
        }
        let (selected, focused) = (old.is_selected(), old.has_focus());
        let list = self.list();
        list.remove(&old);
        list.insert(&row, position);
        if selected {
            list.select_row(Some(&row));
        }
        if focused {
            row.grab_focus();
        }
        true
    }

    /// Dims the rows `hidden` marks and remembers them for the menus.
    fn mark_hidden(&self, hidden: Vec<HiddenRow>) {
        for (index, state) in hidden.iter().enumerate() {
            let row = i32::try_from(index)
                .ok()
                .and_then(|index| self.list().row_at_index(index));
            if let (Some(row), true) = (row, *state != HiddenRow::Shown) {
                row.add_css_class(HIDDEN_ROW_CLASS);
            }
        }
        self.imp().hidden_rows.replace(hidden);
    }

    /// How the rows are drawn now: their icon size and whether drives show
    /// a capacity bar.
    fn row_look(&self) -> row::RowLook {
        row::RowLook {
            icon_size: self.imp().icon_size.get(),
            capacity_bars: self.imp().capacity_bars.get(),
        }
    }

    /// Draws a capacity bar under each mounted drive from the next time
    /// the rows are drawn, when `shown` (SIDE-018, SIDE-034).
    pub(super) fn set_capacity_bars(&self, shown: bool) {
        self.imp().capacity_bars.set(shown);
    }

    /// Lets a folder dropped on Gallery's lower edge pin it, while Quick
    /// access is shown and empty without a row to drop on.
    pub(super) fn set_pins_after_gallery(&self, pins: bool) {
        self.imp().pins_after_gallery.set(pins);
    }

    /// Draws the rows' icons `size` pixels big, or at the automatic size
    /// for 0 (Dolphin's Places panel Icon Size, SIDE-012).
    pub(super) fn set_icon_size(&self, size: u32) {
        if self.imp().icon_size.replace(size) == size {
            return;
        }
        let entries = self.imp().entries.borrow().clone();
        let hidden = self.imp().hidden_rows.borrow().clone();
        let selected = self.list().selected_row().map(|row| row.index());
        self.draw_entries(entries, &[]);
        self.mark_hidden(hidden);
        let row = selected.and_then(|index| self.list().row_at_index(index));
        self.list().select_row(row.as_ref());
    }

    /// Highlights the row for `uri`, else the closest place that holds it
    /// (Dolphin's Places panel), or none. While that place's section is
    /// collapsed, its head is highlighted instead, as Explorer highlights
    /// the collapsed parent (SIDE-033).
    pub(super) fn select(&self, uri: &str) {
        self.imp().location.replace(Some(uri.to_owned()));
        self.highlight_location();
    }

    /// Highlights the place for the location last given to [`Self::select`].
    fn highlight_location(&self) {
        let index = {
            let entries = self.imp().entries.borrow();
            let location = self.imp().location.borrow();
            let closest = location.as_deref().and_then(|uri| closest_place(&entries, uri));
            closest.map(|index| self.shown_holder(&entries, index))
        };
        let row = index
            .and_then(|index| i32::try_from(index).ok())
            .and_then(|index| self.list().row_at_index(index));
        self.list().select_row(row.as_ref());
    }

    /// A pane that shows the same as this one, with every row made anew,
    /// for tests.
    #[cfg(test)]
    pub(super) fn made_anew(&self) -> Self {
        let (new, imp) = (glib::Object::new::<Self>(), self.imp());
        new.imp().collapsed.replace(imp.collapsed.borrow().clone());
        new.imp().icon_size.set(imp.icon_size.get());
        new.imp().capacity_bars.set(imp.capacity_bars.get());
        new.set_entries(imp.entries.borrow().clone());
        new.mark_hidden(imp.hidden_rows.borrow().clone());
        if let Some(location) = imp.location.borrow().as_deref() {
            new.select(location);
        }
        new
    }

    /// Whether this pane was given the same to show as `other`, for tests.
    #[cfg(test)]
    pub(super) fn is_to_show_as(&self, other: &Self) -> bool {
        let (own, other) = (self.imp(), other.imp());
        own.entries == other.entries
            && own.hidden_rows == other.hidden_rows
            && own.collapsed == other.collapsed
            && own.location == other.location
            && own.icon_size == other.icon_size
            && own.capacity_bars == other.capacity_bars
    }

    /// The rows' entries, for tests.
    #[cfg(test)]
    pub(super) fn entries_for_tests(&self) -> Vec<SidebarEntry> {
        self.imp().entries.borrow().clone()
    }

    /// Puts the keyboard on the row labelled `label`, for tests.
    #[cfg(test)]
    pub(super) fn focus_row_for_tests(&self, label: &str) {
        let index = self.labels().iter().position(|shown| shown == label);
        let row = index
            .and_then(|index| i32::try_from(index).ok())
            .and_then(|index| self.list().row_at_index(index))
            .unwrap_or_else(|| panic!("the sidebar shows {label}"));
        row.grab_focus();
    }

    /// The labels shown, for tests.
    #[cfg(test)]
    pub(super) fn labels(&self) -> Vec<String> {
        let entries = self.imp().entries.borrow();
        entries.iter().map(|entry| entry.label.clone()).collect()
    }
}

/// The tab a primary click with `modifiers` opens a place in: with Ctrl,
/// a background tab, or one in front with Shift too; `None` for a click
/// that opens the place in the current tab.
fn tab_action_for_click(modifiers: gdk::ModifierType) -> Option<WindowAction> {
    modifiers
        .contains(gdk::ModifierType::CONTROL_MASK)
        .then(|| gestures::open_action(modifiers))
}

/// The index of the entry for `uri`: the first that opens it, else the one
/// whose folder holds it most closely, as Dolphin highlights Documents in
/// Documents/Reports; `None` when no place holds it.
fn closest_place(entries: &[SidebarEntry], uri: &str) -> Option<usize> {
    let location = |entry: &SidebarEntry| match &entry.target {
        RowTarget::Location(candidate) => Some(candidate.clone()),
        RowTarget::MountVolume(_)
        | RowTarget::PinDropTail
        | RowTarget::SavedSearch(_)
        | RowTarget::TagSearch(_)
        | RowTarget::ToggleSection(_) => None,
    };
    let exact = entries
        .iter()
        .position(|entry| location(entry).is_some_and(|candidate| same_location(&candidate, uri)));
    if exact.is_some() {
        return exact;
    }
    let file = gio::File::for_uri(uri);
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| Some((index, location(entry)?)))
        .filter(|(_, candidate)| file.has_prefix(&gio::File::for_uri(candidate)))
        // The deepest holder wins; among equals, the first row.
        .min_by_key(|(index, candidate)| (std::cmp::Reverse(candidate.trim_end_matches('/').len()), *index))
        .map(|(index, _)| index)
}

/// The line between two sections.
fn section_separator() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.add_css_class("side-separator");
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::{Art, Icon};

    fn place(label: &str, uri: &str) -> SidebarEntry {
        SidebarEntry {
            section: Section::QuickAccess,
            level: entries::RowLevel::Place,
            label: label.to_owned(),
            icon: Art::Glyph(Icon::Folder),
            target: RowTarget::Location(uri.to_owned()),
            tooltip: label.to_owned(),
            pinned: false,
            menu: None,
            eject: None,
            expander: None,
        }
    }

    /// parity: SIDE-004
    #[test]
    fn the_closest_place_that_holds_the_location_is_highlighted() {
        let entries = [
            place("Local Disk", "file:///"),
            place("Home", "file:///home/demo"),
            place("Documents", "file:///home/demo/Documents"),
            place("Docs", "file:///home/demo/Docs"),
        ];
        let at = |uri: &str| closest_place(&entries, uri).map(|index| entries[index].label.as_str());
        assert_eq!(at("file:///home/demo/Documents/Reports/2026"), Some("Documents"));
        assert_eq!(at("file:///home/demo/Documents/"), Some("Documents"));
        assert_eq!(at("file:///home/demo/Docs2"), Some("Home"), "not a name prefix");
        assert_eq!(at("file:///etc"), Some("Local Disk"));
        assert_eq!(at("smb://studio-nas/projects"), None);
    }

    /// parity: SIDE-015
    #[test]
    fn ctrl_click_opens_a_place_in_a_background_tab_and_with_shift_in_front() {
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        assert_eq!(tab_action_for_click(gdk::ModifierType::empty()), None);
        assert_eq!(tab_action_for_click(shift), None);
        assert_eq!(tab_action_for_click(ctrl), Some(WindowAction::OpenTabBackground));
        assert_eq!(tab_action_for_click(ctrl | shift), Some(WindowAction::OpenTab));
    }
}
