// SPDX-License-Identifier: AGPL-3.0-only
//! The folder views' context menus: right-click, the Menu key and
//! Shift+F10 (CMD-008 to CMD-015).
//!
//! Ports the rows' `contextmenu` handlers, `entryMenu`, `backgroundMenu`
//! and the `ContextMenu`/Shift+F10 keys of `onKey` in `v2.0.0:desktop/ui/app.js`.
//! A right-click on an unselected item selects only it first and opens
//! that item's menu; on blank space it clears the selection and opens the
//! folder's menu. The Settings choice "Right-click menu" picks the
//! classic or the compact style for a right-click, and the Menu key and
//! Shift+F10 open the same style, as Windows 11 Explorer opens its new
//! menu on both; Shift+right-click and "Show more options" open the
//! classic one. The Settings choice "Shift+F10 opens the classic menu"
//! gives Shift+F10 the classic menu back (CMD-013). The keyboard's menus
//! point at the first selected item as in Windows 11 and Dolphin
//! (CMD-014). The compact menu's "Show more options" and the folder
//! menu's "New…" open their menus at the same point. What the menus list
//! is in [`entries`].

mod entries;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use ox_core::entry::Entry;
use ox_core::integration::{is_disk_image, DiskTool};
use ox_core::location::{is_smb_location, is_smb_server, RECENT_LOCATIONS_URI};
use ox_core::ops::JournalDirection;
use ox_core::settings::ContextMenu as MenuStyleChoice;

use crate::integration::{self, ApplicationChoice, Tool};
use crate::locations::Page;

use super::actions::{plain_action, text_action};
use super::command_bar::{group_by_menu, new_menu, sort_menu};
use super::disk_tools::is_installed;
use super::group_headings::heading_at;
use super::menu_popover::{MenuAction, MenuEntry, MenuItem, MenuPopover, MenuStyle};
use super::widget_tree::children;
use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::folder_view::grid::GroupSlot;

use entries::{
    background_menu, compact_background_menu, compact_recycle_bin_background_menu,
    compact_recycle_bin_item_menu, compact_zip_background_menu, item_menu, page_background_menu,
    recycle_bin_background_menu, recycle_bin_item_menu, zip_background_menu, zip_item_menu,
    BackgroundSubmenus, Comparison, ContextMenu, ItemFacts, ItemLocation, ItemShape, UndoRedo,
};
pub(super) use entries::{
    classic_look, more_options_item, windows_10_look, SendToDrive, SendToPhone, SendToTargets,
};

/// How far into a row, and from the view's corner without one, a menu
/// opened from the keyboard points.
const KEYBOARD_MENU_INSET: i32 = 40;

/// The most applications the item menu's Open with offers (OPEN-013): the
/// default and three others.
const MENU_APPLICATIONS: usize = 4;

/// True for an archive the app extracts itself, by its name or its type
/// (`isZipEntry`): a ZIP, or a TAR plain or compressed (ARC-024).
fn is_zip(name: &str, content_type: Option<&str>) -> bool {
    ox_core::archive::is_supported_archive(name, content_type)
}

/// What `entry` is, as its menu cares.
fn item_shape(entry: &Entry) -> ItemShape {
    if entry.is_dir {
        ItemShape::Folder
    } else if is_zip(&entry.name, entry.content_type.as_deref()) {
        ItemShape::ZipArchive
    } else {
        ItemShape::File
    }
}

/// Whether `entry` is a row of Recent files (the `recent:` items of `GVfs`).
pub(super) fn is_recent_row(entry: &Entry) -> bool {
    ox_core::location::scheme(&entry.uri).as_deref() == Some("recent")
}

/// Where the item at `uri` is, as its menu cares.
fn item_location(uri: &str) -> ItemLocation {
    if is_smb_server(uri) {
        ItemLocation::SmbServer
    } else if is_smb_location(uri) {
        ItemLocation::SmbShare
    } else {
        ItemLocation::Local
    }
}

impl BrowserWindow {
    /// Gives `view` its context menu and the gestures and keys that open it.
    pub(super) fn attach_context_menu(&self, view: &gtk::Widget) {
        let popover = MenuPopover::new(Vec::new());
        // Context menus open at the pointer, without the offset of a
        // button's drop-down.
        popover.set_offset(0, 0);
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_parent(view);
        // Escape, a click outside and a choice all give the keyboard back
        // to the file pane; a chosen command runs after this, so a
        // rename field or a dialog still takes it.
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |_| {
                // The folder may have filled or emptied while the menu was
                // open, hiding `view`: the keyboard goes to the page that
                // shows now.
                if view.is_drawable() {
                    view.grab_focus();
                } else if let Some(side) = window.side_holding(&view) {
                    window.pane_on(side).focus_view();
                }
            }
        ));
        view.connect_destroy(glib::clone!(
            #[weak]
            popover,
            move |_| popover.unparent()
        ));
        view.add_controller(self.context_menu_shortcuts());
        // As in Windows Explorer, the press selects and the release opens
        // the menu, so a right-button drag can start from the press
        // (DND-027): a drag cancels the click before its release.
        let right_click = gtk::GestureClick::new();
        right_click.set_button(gdk::BUTTON_SECONDARY);
        right_click.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |_, _, x, y| window.select_for_context_menu(&view, x, y)
        ));
        right_click.connect_released(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
                let point = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                let style = menu_style_for(window.preferred_menu_style(), gesture.current_event_state());
                // On a group heading's row, the menu of the group's items,
                // headed by the group's commands, as in Windows 11.
                let heading = heading_at(&view, x, y);
                window.open_context_menu(&view, &point, style, heading.as_ref(), false);
            }
        ));
        view.add_controller(right_click);
    }

    /// The style the Settings choice "Right-click menu" asks for.
    pub(super) fn preferred_menu_style(&self) -> MenuStyle {
        match self.context().settings_data().preferences.context_menu {
            MenuStyleChoice::Win10 => MenuStyle::Classic,
            MenuStyleChoice::Win11 => MenuStyle::Compact,
        }
    }

    /// Whether the classic right-click menus take Windows 10's look: the
    /// Settings choice "Right-click menu" is Windows 10. Under Windows 11,
    /// "Show more options" and Shift+right-click keep Windows 11's classic
    /// menu.
    pub(super) fn menus_look_like_windows_10(&self) -> bool {
        self.context().settings_data().preferences.context_menu == MenuStyleChoice::Win10
    }

    /// A right-click on an unselected item selects only it; on blank space
    /// it clears the selection.
    fn select_for_context_menu(&self, view: &gtk::Widget, x: f64, y: f64) {
        // A right-click on a group heading's row selects the group's
        // items, as in Windows 11.
        if let Some(heading) = heading_at(view, x, y) {
            if let Some((model, index)) = heading.model().zip(heading.group_index()) {
                model.select_group(index, false, false);
            }
            return;
        }
        let model = self.folder_pane().model();
        match self.folder_pane().owners().position_at(view, x, y) {
            Some(position) if !model.selection().is_selected(position) => model.select_only(position),
            Some(_) => {}
            None => model.select_none(),
        }
    }

    /// Opens the menu of the selection, or of the folder without one, in
    /// `style`, pointing at `point` in `view`; opened on a group
    /// `heading`, the group's commands head it (VIEW-022). The classic
    /// style is Windows 11's Win32 menu, which underlines its access keys
    /// when `by_keyboard` opened it (Shift+F10, the Menu key).
    pub(super) fn open_context_menu(
        &self,
        view: &gtk::Widget,
        point: &gdk::Rectangle,
        style: MenuStyle,
        heading: Option<&GroupSlot>,
        by_keyboard: bool,
    ) {
        let Some(popover) = context_menu_of(view) else {
            return;
        };
        self.imp().menu_heading.replace(None);
        // Inside a ZIP, an item's menu is Windows 11's short classic one,
        // whichever style is chosen.
        let in_zip = self.command_facts().folder.is_zip;
        let style = if in_zip && !self.folder_pane().model().selected_items().is_empty() {
            MenuStyle::Classic
        } else {
            style
        };
        let mut menu = self.menu_for_selection(style);
        if let Some(heading) = heading {
            let mut entries = self.heading_menu_for(heading);
            entries.append(&mut menu.entries);
            menu.entries = entries;
        }
        let mut extras = Vec::new();
        // Service actions run programs on files: the Recycle Bin's items
        // and those inside a ZIP (ARC-026) are not files they can open.
        let folder = self.command_facts().folder;
        if !folder.is_recycle_bin && !folder.is_zip && self.page_shown().is_none() {
            // "Configure service actions…" is the app's own (CMD-041); the
            // actions themselves are the installed programs' commands.
            let configure = style == MenuStyle::Classic && self.own_menu_commands();
            self.append_service_actions(&mut extras, configure);
        }
        // Windows 11 has no "Open as administrator" on a folder: it goes
        // with the app's own commands (CMD-041).
        if self.own_menu_commands() && self.administrator_target().is_some() {
            extras.push(
                super::menu_popover::MenuItem::new(
                    ox_core::i18n::gettext_static("Open as administrator…"),
                    crate::icons::Icon::ShieldLock,
                    WindowAction::OpenAsAdministrator,
                )
                .into(),
            );
        }
        add_extras(&mut menu.entries, extras);
        let windows_10 = style == MenuStyle::Classic && self.menus_look_like_windows_10();
        if windows_10 {
            menu.entries = windows_10_look(menu.entries);
        } else if style == MenuStyle::Classic {
            menu.entries = classic_look(menu.entries);
        }
        popover.set_legacy_look(style == MenuStyle::Classic, by_keyboard);
        popover.set_windows_10_look(windows_10);
        popover.set_entries(menu.entries);
        popover.set_style_and_strip(style, menu.strip);
        popover.set_pointing_to(Some(point));
        popover.popup();
    }

    /// What the menu lists for the selection now.
    fn menu_for_selection(&self, style: MenuStyle) -> ContextMenu {
        let items = self.folder_pane().model().selected_items();
        let facts = self.command_facts();
        let compact = style == MenuStyle::Compact;
        let entries = if facts.folder.is_zip {
            let editable = facts.folder.is_editable_archive;
            match (items.is_empty(), compact) {
                (false, _) => zip_item_menu(editable),
                (true, true) => {
                    compact_zip_background_menu(&self.undo_redo(), self.background_submenus(), editable)
                }
                (true, false) => zip_background_menu(editable),
            }
        } else if let Some(page) = self.page_shown().filter(|_| items.is_empty()) {
            let properties = page == Page::ThisPc && integration::system_information().is_some();
            page_background_menu(
                page,
                &self.undo_redo(),
                properties,
                self.background_submenus(),
                style,
            )
        } else {
            Vec::new()
        };
        if !entries.is_empty() {
            return ContextMenu {
                entries,
                strip: Vec::new(),
            };
        }
        let in_recycle_bin = facts.folder.is_recycle_bin;
        let mut strip = Vec::new();
        let entries = match (items.first(), in_recycle_bin) {
            (None, true) if compact => {
                compact_recycle_bin_background_menu(&self.undo_redo(), self.background_submenus())
            }
            (None, true) => recycle_bin_background_menu(&self.undo_redo(), self.background_submenus()),
            (None, false) if style == MenuStyle::Compact => {
                let menu = compact_background_menu(&self.undo_redo(), self.background_submenus());
                strip = menu.strip;
                menu.entries
            }
            (None, false) => {
                self.refresh_template_menu();
                background_menu(
                    &self.journal_label(JournalDirection::Undo),
                    &self.journal_label(JournalDirection::Redo),
                    &self.folder_applications(),
                    BackgroundSubmenus {
                        view: self.background_view_menu(),
                        sort: sort_menu(self.menu_extras()),
                        group: group_by_menu(),
                        new: new_menu(self.template_menu_entries()),
                    },
                    self.own_menu_commands(),
                )
            }
            (Some(first), true) if compact => {
                let facts = self.item_facts(first.entry(), items.len() == 1);
                return compact_recycle_bin_item_menu(&facts);
            }
            (Some(_), true) => recycle_bin_item_menu(items.len() == 1),
            (Some(first), false) if style == MenuStyle::Compact && self.shows_gallery() => {
                let facts = self.item_facts(first.entry(), items.len() == 1);
                return entries::gallery_photo_menu(&facts);
            }
            (Some(first), false) => {
                let mut facts = self.item_facts(first.entry(), items.len() == 1);
                let two_files = items.len() == 2 && items.iter().all(|item| !item.entry().is_dir);
                if two_files && Tool::Diff.installed().is_some() {
                    facts.comparison = Comparison::TwoFiles;
                }
                return item_menu(&facts, style);
            }
        };
        // No terminal opens on a page such as Network or Gallery, as the
        // navigation pane's menus say (OPEN-017).
        let shown = self.current_uri().unwrap_or_default();
        let entries = if items.is_empty() && !super::place_menus::terminal_opens_at(&shown) {
            gray_terminal(entries)
        } else {
            entries
        };
        ContextMenu { entries, strip }
    }

    /// The widget whose context menu shows for the page shown: the
    /// landing page's scroller on Home and This PC, else the file list's
    /// view or the empty page.
    fn menu_widget(&self) -> gtk::Widget {
        let pane = self.folder_pane();
        let landing = pane.landing().ancestor(gtk::ScrolledWindow::static_type());
        match landing {
            Some(scroll) if pane.page() == Some(super::folder_pane::PanePage::Landing) => scroll,
            _ => pane.input_widget(),
        }
    }

    /// The page whose blank space a menu opens on: This PC, Home or
    /// Network, as shown now.
    fn page_shown(&self) -> Option<Page> {
        self.current_uri()
            .and_then(|uri| Page::from_uri(&uri))
            .filter(|page| matches!(page, Page::ThisPc | Page::Home | Page::Network))
    }

    /// Undo and Redo, named for their step, where each can run now.
    fn undo_redo(&self) -> UndoRedo {
        let can = |action: WindowAction| {
            self.lookup_action(action.name())
                .is_some_and(|action| action.is_enabled())
        };
        UndoRedo {
            undo: can(WindowAction::Undo).then(|| self.journal_label(JournalDirection::Undo)),
            redo: can(WindowAction::Redo).then(|| self.journal_label(JournalDirection::Redo)),
        }
    }

    /// The folder menus' View, Sort by, Group by and New submenus.
    fn background_submenus(&self) -> BackgroundSubmenus {
        self.refresh_template_menu();
        // This PC sorts and groups its drives by Windows' choices there.
        let on_this_pc = self.page_shown() == Some(Page::ThisPc);
        BackgroundSubmenus {
            view: self.background_view_menu(),
            sort: if on_this_pc {
                super::command_bar::this_pc_sort_menu()
            } else {
                sort_menu(self.menu_extras())
            },
            group: if on_this_pc {
                super::command_bar::this_pc_group_by_menu()
            } else {
                group_by_menu()
            },
            new: new_menu(self.template_menu_entries()),
        }
    }

    /// The applications the folder menu offers for the folder shown.
    fn folder_applications(&self) -> Vec<ApplicationChoice> {
        match self.current_uri() {
            Some(uri) if Page::from_uri(&uri).is_none() => {
                integration::menu_applications(&uri, None, true, MENU_APPLICATIONS)
            }
            _ => Vec::new(),
        }
    }

    /// The facts the menu of `entry` reads; `is_single` when it is the
    /// only item selected. A row of Recent files is the file it stands
    /// for, as its commands act on that file.
    fn item_facts(&self, entry: &Entry, is_single: bool) -> ItemFacts {
        let caching = if entry.is_dir {
            self.caching_of(entry.opened_uri())
        } else {
            None
        };
        ItemFacts {
            navigation_uri: entry.opened_uri().to_owned(),
            shape: item_shape(entry),
            location: item_location(entry.item_uri()),
            is_read_only: self
                .imp()
                .locations
                .borrow()
                .is_snapshot_location(entry.item_uri()),
            is_single,
            has_file_location: self.located_file(entry).is_some(),
            is_symlink: entry.is_symlink,
            comparison: Comparison::Unavailable,
            editors: self.context().desktop_integration().known_editor_shortcuts(),
            text_editor: if is_single && !entry.is_dir {
                integration::text_editor_for(entry.content_type.as_deref())
            } else {
                None
            },
            applications: if is_single {
                let content_type = entry.content_type.as_deref();
                integration::menu_applications(
                    entry.item_uri(),
                    content_type,
                    entry.is_dir,
                    MENU_APPLICATIONS,
                )
            } else {
                Vec::new()
            },
            caching,
            delete_label: self.delete_label(),
            disk_tool: disk_tool_of(entry),
            send_to: self.send_to_targets(),
            can_share: self.share_offered(),
            favorite: self.favorite_fact(entry, is_single),
            is_recent: is_recent_row(entry),
            own_commands: self.own_menu_commands(),
            disk_usage: entry.is_dir && self.offers_disk_usage(entry.opened_uri()),
            linux_file_manager_commands: self.linux_file_manager_commands(),
            bulk_rename: self.offers_bulk_rename(),
            colour_tags: if is_recent_row(entry) {
                None
            } else {
                self.colour_tags_for_menu(entry)
            },
            compress_dialog: self.compress_to_opens_dialog(),
        }
    }

    /// Whether Compress to opens the Create archive dialog at once rather
    /// than Windows 11's submenu: the Settings switch
    /// `compressToOpensDialog`, read each time a menu opens.
    pub(super) fn compress_to_opens_dialog(&self) -> bool {
        self.context()
            .settings_data()
            .preferences
            .compress_to_opens_dialog
    }

    /// Whether the menus list the app's own commands beside Windows 11's:
    /// the Settings switch `ownMenuCommands`
    /// (CMD-041), read each time a menu opens.
    pub(super) fn own_menu_commands(&self) -> bool {
        self.context().settings_data().preferences.own_menu_commands
    }

    /// What a Home Recent row's menu offers for `entry`, its file, where
    /// this computer has it: Share, Share with and the text editor's "Edit
    /// in", built as the file list builds them (HOME-036).
    pub(super) fn recent_row_extras(&self, entry: &Entry) -> super::home_page::RecentRowExtras {
        let facts = self.item_facts(entry, true);
        super::home_page::RecentRowExtras {
            share: entries::share_item(&facts),
            share_with: entries::share_with_item(&facts),
            editors: entries::editor_items(&facts),
            default_icon: facts
                .applications
                .first()
                .and_then(|application| application.icon.clone()),
            open_with: Some(entries::open_with_submenu(&facts)),
            classic_open_with: entries::classic_application_items(&facts),
            send_to: Some(entries::send_to_item(&facts)),
            create_shortcut: Some(entries::create_shortcut_item()),
            compress_dialog: facts.compress_dialog,
        }
    }

    /// What a file's menu says of Favorites (HOME-014): the real file, a
    /// Recent row's included, and whether it is one already. Every file's
    /// menu offers it, as Windows 11's does, whatever Home shows.
    fn favorite_fact(&self, entry: &Entry, is_single: bool) -> Option<(String, bool)> {
        if !is_single || entry.is_dir {
            return None;
        }
        let uri = entry.meta.recent_target.as_deref().unwrap_or(&entry.uri);
        // Only a file Favorites can keep: not one inside an archive, on a
        // web address or in a virtual place.
        ox_core::settings::favorite_key(uri)?;
        Some((uri.to_owned(), self.is_favorite(uri)))
    }

    /// Opens Shift+F10's menu ([`Self::shift_f10_menu_style`]), pointing
    /// at the selected item the keyboard is on ([`keyboard_menu_item`]),
    /// or near the top of the view without a selection.
    pub(super) fn open_context_menu_from_keyboard(&self) {
        self.open_keyboard_menu(self.shift_f10_menu_style(), true);
    }

    /// Opens the menu of the item called `name`, or of the folder with
    /// `None`, as a right-click on it does, for the snapshot hook's
    /// `right-click=` step: the right-click menu's style, pointing into the
    /// item's row, with no underlined access keys. False without such an
    /// item.
    pub(crate) fn open_context_menu_as_pointer(&self, name: Option<&str>) -> bool {
        match name {
            Some(name) => {
                if !self.select_named(name) {
                    return false;
                }
            }
            None => self.folder_pane().model().select_none(),
        }
        self.open_keyboard_menu(self.preferred_menu_style(), false);
        true
    }

    /// Opens the navigation pane's menu of the row labelled `label` as a
    /// right-click does, for the snapshot hook's `place-menu=` step.
    pub(crate) fn open_place_menu_as_pointer(&self, label: &str) -> bool {
        self.imp().sidebar.open_row_menu_as_pointer(label)
    }

    /// The style Shift+F10 opens: the right-click menu's, as the Menu key
    /// opens it and as Windows 11 Explorer opens its new menu on both
    /// keys, or the classic menu when the Settings choice "Shift+F10
    /// opens the classic menu" is on.
    pub(super) fn shift_f10_menu_style(&self) -> MenuStyle {
        if self.context().settings_data().preferences.shift_f10_classic {
            MenuStyle::Classic
        } else {
            self.preferred_menu_style()
        }
    }

    /// Opens the menu the Menu key opens, the right-click menu's style,
    /// as Windows 11 Explorer's Menu key opens its compact menu.
    pub(super) fn open_context_menu_from_menu_key(&self) {
        self.open_keyboard_menu(self.preferred_menu_style(), true);
    }

    /// Opens a menu in `style` from the keyboard, pointing at the
    /// selected item the keyboard is on ([`keyboard_menu_item`]), or near
    /// the top of the view without a selection. An item out of sight
    /// comes into view first, and the menu opens once it is drawn there.
    fn open_keyboard_menu(&self, style: MenuStyle, by_keyboard: bool) {
        let view = self.folder_pane().input_widget();
        if let Some(heading) = self.focused_heading() {
            let row = GtkWindowExt::focus(self).and_then(|focus| focus.compute_bounds(&view));
            self.open_context_menu(
                &view,
                &keyboard_menu_anchor(row),
                style,
                Some(&heading),
                by_keyboard,
            );
            return;
        }
        let pane = self.folder_pane();
        let Some(position) = keyboard_menu_item(&pane.model().selected_positions(), pane.focused_position())
        else {
            self.open_context_menu(&view, &keyboard_menu_anchor(None), style, None, by_keyboard);
            return;
        };
        let was_shown = self.item_is_shown(&view, position);
        pane.reveal(position);
        let clock = view.frame_clock().filter(|_| !was_shown);
        let Some(clock) = clock else {
            self.open_keyboard_menu_at(&view, position, style, by_keyboard);
            return;
        };
        // GTK lays the item out in its new place in the next frame; until
        // then its row is where it was before the scroll.
        let handler = std::rc::Rc::new(std::cell::Cell::new(None));
        let id = clock.connect_after_paint(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            view,
            #[strong]
            handler,
            move |clock| {
                if let Some(id) = handler.take() {
                    clock.disconnect(id);
                }
                window.open_keyboard_menu_at(&view, position, style, by_keyboard);
            }
        ));
        handler.set(Some(id));
        view.queue_allocate();
    }

    /// Opens a menu in `style` pointing at the item at `position` of
    /// `view`, the keyboard's menu.
    fn open_keyboard_menu_at(&self, view: &gtk::Widget, position: u32, style: MenuStyle, by_keyboard: bool) {
        let row = self.folder_pane().owners().widget_at(position);
        let bounds = row.and_then(|row| row.compute_bounds(view));
        self.open_context_menu(view, &keyboard_menu_anchor(bounds), style, None, by_keyboard);
    }

    /// Whether the item at `position` shows in `view`: a press in the
    /// middle of its row or tile lands on it. GTK keeps the row with
    /// keyboard focus where it was when the list scrolls it away.
    fn item_is_shown(&self, view: &gtk::Widget, position: u32) -> bool {
        let owners = self.folder_pane().owners();
        let Some(bounds) = owners
            .widget_at(position)
            .and_then(|row| row.compute_bounds(view))
        else {
            return false;
        };
        let center = bounds.center();
        owners.position_at(view, f64::from(center.x()), f64::from(center.y())) == Some(position)
    }

    /// "Show more options": the classic menu where the compact one was.
    pub(super) fn show_more_options(&self) {
        let view = self.menu_widget();
        let Some(popover) = context_menu_of(&view) else {
            return;
        };
        let point = popover.pointing_to().1;
        // Underlined access keys when the keyboard chose "Show more
        // options" (or opened the menu it was in), as in Windows.
        let by_keyboard = popover.keyboard_used_last();
        // Opened on a group heading, the classic menu keeps its commands.
        let heading = self.imp().menu_heading.borrow().clone();
        let heading = heading.filter(|heading| heading.model().is_some());
        self.open_context_menu(&view, &point, MenuStyle::Classic, heading.as_ref(), by_keyboard);
    }

    /// The folder menu's "New…", "Sort by" and "View": `entries`, the
    /// command bar's menu, where the folder menu was.
    fn show_menu_in_place(&self, entries: Vec<MenuEntry>) {
        let view = self.menu_widget();
        let Some(popover) = context_menu_of(&view) else {
            return;
        };
        popover.set_legacy_look(false, false);
        popover.set_entries(entries);
        popover.set_style_and_strip(MenuStyle::Classic, Vec::new());
        popover.popup();
    }

    /// Gives the folder menus that are open the New menu `new`, read again
    /// after they opened: the folder menu's New submenu, or the New menu
    /// "New…" opened in place. Only a menu whose New changed is redrawn.
    pub(super) fn update_open_new_menus(&self, new: &[MenuEntry]) {
        for pane in self.folder_panes() {
            let Some(popover) = context_menu_of(&pane.input_widget()) else {
                continue;
            };
            if !popover.is_visible() {
                continue;
            }
            let classic = popover.is_classic();
            let entries = popover.entries();
            let updated = with_new_menu(&entries, new, classic);
            if updated != entries {
                popover.set_entries(updated);
            }
        }
    }

    /// Adds the actions the context menus run themselves: "Show more
    /// options", "New…", "Sort by", "View", "Unpin from Quick access",
    /// "Open windows…" and a group heading's collapse and expand commands.
    pub(super) fn install_context_menu_actions(&self) {
        self.install_sidebar_hiding();
        self.install_place_commands();
        self.add_action_entries([
            plain_action(WindowAction::ShowMoreOptions, BrowserWindow::show_more_options),
            plain_action(WindowAction::ShowNewMenu, |window| {
                window.refresh_template_menu();
                window.show_menu_in_place(new_menu(window.template_menu_entries()));
            }),
            plain_action(WindowAction::ShowSortMenu, |window| {
                window.show_menu_in_place(sort_menu(window.menu_extras()));
            }),
            plain_action(WindowAction::ShowViewMenu, |window| {
                window.show_menu_in_place(window.background_view_menu());
            }),
            text_action(WindowAction::Unpin, BrowserWindow::unpin),
            plain_action(WindowAction::AddPlace, |window| {
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move { window.add_place().await }
                ));
            }),
            text_action(WindowAction::EditPin, |window, uri| {
                let uri = uri.to_owned();
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move { window.edit_pin(uri).await }
                ));
            }),
            plain_action(WindowAction::OpenWindows, BrowserWindow::show_open_windows),
            plain_action(
                WindowAction::ClearRecentLocations,
                BrowserWindow::clear_recent_locations,
            ),
        ]);
    }

    /// "Clear recent locations": forgets the visited folders, and lists
    /// Recent locations again where it is shown (SIDE-026).
    fn clear_recent_locations(&self) {
        crate::folder_view::recent_locations::clear_recent_locations();
        if self.current_uri().as_deref() == Some(RECENT_LOCATIONS_URI) {
            WindowAction::Refresh.activate_from(self, None);
        }
        self.show_info(&ox_core::i18n::gettext("Recent locations cleared."));
    }

    /// The context menu of the view shown, for tests.
    #[cfg(test)]
    pub(super) fn context_menu(&self) -> MenuPopover {
        context_menu_of(&self.menu_widget()).expect("every view has a context menu")
    }

    /// Opens the submenu labelled `label` of the open context menu, for
    /// the snapshot hook's `submenu=` step; false when there is none.
    pub(crate) fn open_context_submenu(&self, label: &str) -> bool {
        context_menu_of(&self.menu_widget())
            .is_some_and(|menu| menu.is_visible() && menu.open_submenu_labelled(label))
    }

    /// Opens the context menu as a right-click at the item at `position`,
    /// or on blank space below the items without one, for tests: the
    /// selection changes as [`Self::select_for_context_menu`] decides.
    #[cfg(test)]
    pub(super) fn right_click(&self, position: Option<u32>) {
        let view = self.folder_pane().input_widget();
        let (x, y) = match position {
            Some(position) => {
                let point_on_item = || self.point_on_item(&view, position);
                crate::test_support::harness::wait_until("the right-clicked item to be laid out", || {
                    point_on_item().is_some()
                });
                point_on_item().expect("the right-clicked item is laid out")
            }
            None => (4.0, f64::from(view.height()) - 4.0),
        };
        self.select_for_context_menu(&view, x, y);
        let point = gdk::Rectangle::new(KEYBOARD_MENU_INSET, KEYBOARD_MENU_INSET, 1, 1);
        self.open_context_menu(&view, &point, self.preferred_menu_style(), None, false);
    }

    /// The view's right-button gesture and a point on the item at
    /// `position`, to press and release it there, for tests.
    #[cfg(test)]
    pub(super) fn right_button_on_item(&self, position: u32) -> (gtk::GestureClick, f64, f64) {
        let view = self.folder_pane().input_widget();
        crate::test_support::harness::wait_until("the item to be laid out", || {
            self.point_on_item(&view, position).is_some()
        });
        let (x, y) = self.point_on_item(&view, position).expect("the item is laid out");
        let gesture = view
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .filter_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
            .find(|gesture| gesture.button() == gdk::BUTTON_SECONDARY)
            .expect("the view takes right-clicks");
        (gesture, x, y)
    }

    /// A point in `view` on the item at `position`, once it is laid out
    /// there, for tests.
    #[cfg(test)]
    fn point_on_item(&self, view: &gtk::Widget, position: u32) -> Option<(f64, f64)> {
        let owners = self.folder_pane().owners();
        let cell: gtk::Widget = match owners.file_cell_at(position, view) {
            Some(cell) => cell.upcast(),
            // Gallery's tiles are pictures, not icon-and-name cells.
            None => owners.widget_at(position).filter(|cell| cell.is_ancestor(view))?,
        };
        let bounds = cell.compute_bounds(view)?;
        let (x, y) = (
            f64::from(bounds.x()) + 4.0,
            f64::from(bounds.y() + bounds.height() / 2.0),
        );
        (owners.position_at(view, x, y) == Some(position)).then_some((x, y))
    }
}

/// The item a menu opened from the keyboard is for, among the `selected`
/// positions, ascending: the one with keyboard focus, `focused`, when it
/// is selected, as Windows 11 File Explorer opens it at the item the
/// keyboard moved to last (Shift+Down three times from a click opens it
/// at the fourth item); else the first selected item. `None` without a
/// selection.
fn keyboard_menu_item(selected: &[u32], focused: Option<u32>) -> Option<u32> {
    focused
        .filter(|focused| selected.contains(focused))
        .or_else(|| selected.first().copied())
}

/// Where a menu opened from the keyboard points: into the selected row,
/// [`KEYBOARD_MENU_INSET`] from its start, or near the top of the view
/// without one.
fn keyboard_menu_anchor(row_bounds: Option<graphene::Rect>) -> gdk::Rectangle {
    let Some(bounds) = row_bounds else {
        return gdk::Rectangle::new(KEYBOARD_MENU_INSET, KEYBOARD_MENU_INSET, 1, 1);
    };
    let x = whole_pixels(bounds.x()) + KEYBOARD_MENU_INSET;
    let y = whole_pixels(bounds.y());
    let height = whole_pixels(bounds.height());
    gdk::Rectangle::new(x, y, 1, height)
}

/// A widget coordinate cut to whole pixels.
#[expect(clippy::cast_possible_truncation, reason = "widget bounds are small")]
fn whole_pixels(coordinate: f32) -> i32 {
    coordinate as i32
}

/// `entries` with Open in Terminal grayed out, where no terminal opens.
fn gray_terminal(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    entries
        .into_iter()
        .map(|entry| match entry {
            MenuEntry::Item(item)
                if item.action == super::menu_popover::MenuAction::Window(WindowAction::OpenInTerminal) =>
            {
                MenuEntry::Item(item.disabled_when(true))
            }
            other => other,
        })
        .collect()
}

/// Whether the classic menus of `widget`'s window take Windows 10's look
/// ([`BrowserWindow::menus_look_like_windows_10`]).
pub(super) fn windows_10_menus(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .root()
        .and_downcast::<BrowserWindow>()
        .is_some_and(|window| window.menus_look_like_windows_10())
}

/// The context menu popover attached to `view`.
/// `entries` of an open menu with `new` as its New menu: in place of the
/// New submenu of a folder menu, or of the whole menu when it is the New
/// menu itself; in the classic look, without shortcut text, as
/// [`classic_look`] draws it.
fn with_new_menu(entries: &[MenuEntry], new: &[MenuEntry], classic: bool) -> Vec<MenuEntry> {
    let new = if classic {
        classic_look(new.to_vec())
    } else {
        new.to_vec()
    };
    let is_new_menu = |entries: &[MenuEntry]| {
        matches!(entries.first(), Some(MenuEntry::Item(item))
            if item.action == MenuAction::Window(WindowAction::NewFolder))
    };
    if is_new_menu(entries) {
        return new;
    }
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item)
                if item.action == MenuAction::Window(WindowAction::ShowNewMenu)
                    && is_new_menu(&item.submenu) =>
            {
                MenuEntry::Item(MenuItem {
                    submenu: new.clone(),
                    ..item.clone()
                })
            }
            other => other.clone(),
        })
        .collect()
}

fn context_menu_of(view: &gtk::Widget) -> Option<MenuPopover> {
    children(view).find_map(|child| child.downcast::<MenuPopover>().ok())
}

/// The key that opens the right-click menu's style from the keyboard.
pub(super) const MENU_KEY: &str = "Menu";

/// Shift+F10, `win.context-menu`: the right-click menu's style, or the
/// classic menu when the Settings choice says so
/// ([`BrowserWindow::shift_f10_menu_style`]).
pub(super) const SHIFT_F10_KEY: &str = "<Shift>F10";

impl BrowserWindow {
    /// The Menu key and Shift+F10 open the right-click menu's style, as in
    /// Windows 11 Explorer, Shift+F10 the classic menu when the Settings
    /// choice says so. They are view shortcuts, not application
    /// accelerators, so the address and search entries keep their own
    /// text menus on those keys.
    fn context_menu_shortcuts(&self) -> gtk::ShortcutController {
        let shortcuts = gtk::ShortcutController::new();
        let menu_key = gtk::CallbackAction::new(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                window.open_context_menu_from_menu_key();
                glib::Propagation::Stop
            }
        ));
        let menu_key_trigger = gtk::ShortcutTrigger::parse_string(MENU_KEY);
        shortcuts.add_shortcut(gtk::Shortcut::new(menu_key_trigger, Some(menu_key)));
        let shift_f10 = gtk::ShortcutTrigger::parse_string(SHIFT_F10_KEY);
        let action = gtk::NamedAction::new(&WindowAction::ContextMenu.detailed_name());
        shortcuts.add_shortcut(gtk::Shortcut::new(shift_f10, Some(action)));
        shortcuts
    }
}

/// The installed disk tool the menu of `entry` offers: Mount disk image
/// for a local disk image, Analyse disk usage for a local folder.
fn disk_tool_of(entry: &Entry) -> Option<DiskTool> {
    if !entry.navigation_uri().starts_with("file:") {
        return None;
    }
    let tool = if entry.is_dir {
        DiskTool::AnalyseUsage
    } else if is_disk_image(&entry.name) {
        DiskTool::MountImage
    } else {
        return None;
    };
    is_installed(tool).then_some(tool)
}

/// The style of a right-click menu: `preferred`, or the classic menu when
/// Shift is held, as Shift+right-click opens it in Windows 11 Explorer.
pub(super) fn menu_style_for(preferred: MenuStyle, modifiers: gdk::ModifierType) -> MenuStyle {
    if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
        MenuStyle::Classic
    } else {
        preferred
    }
}

/// Adds `extras`, the service actions and "Open as administrator…", in a
/// group of their own: in Windows 11's compact menu above its last item,
/// "Show more options", as Explorer puts the commands other programs add
/// there; in the classic menu above Properties, which ends Windows'
/// classic menu; at the end of a menu with neither.
fn add_extras(entries: &mut Vec<MenuEntry>, extras: Vec<MenuEntry>) {
    if extras.is_empty() {
        return;
    }
    let more = entries.iter().rposition(|entry| {
        matches!(
            entry,
            MenuEntry::Item(item)
                if item.action == super::menu_popover::MenuAction::Window(WindowAction::ShowMoreOptions)
        )
    });
    if let Some(at) = more {
        let group = std::iter::once(MenuEntry::Divider).chain(extras);
        // Before the divider that sets "Show more options" apart.
        let before = if at > 0 && matches!(entries[at - 1], MenuEntry::Divider) {
            at - 1
        } else {
            at
        };
        entries.splice(before..before, group);
    } else {
        // The classic menu ends with Properties, as Windows' does.
        let properties = entries.iter().rposition(|entry| {
            matches!(
                entry,
                MenuEntry::Item(item)
                    if item.action == super::menu_popover::MenuAction::Window(WindowAction::Properties)
            )
        });
        match properties {
            Some(at) => {
                let after_divider = at == 0 || matches!(entries[at - 1], MenuEntry::Divider);
                let lead = (!after_divider).then_some(MenuEntry::Divider);
                let group = lead.into_iter().chain(extras).chain([MenuEntry::Divider]);
                entries.splice(at..at, group);
            }
            None => entries.extend(extras),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    fn entry(label: &str, action: WindowAction) -> MenuEntry {
        super::super::menu_popover::MenuItem::new(label, crate::icons::Icon::Info, action).into()
    }

    /// The keyboard's menu is for the selected item the keyboard is on,
    /// else for the first selected one.
    ///
    /// parity: CMD-014
    #[test]
    fn the_keyboards_menu_is_for_the_focused_selected_item() {
        assert_eq!(keyboard_menu_item(&[1, 2, 3, 4], Some(4)), Some(4), "Shift+Down");
        assert_eq!(keyboard_menu_item(&[1, 2, 3, 4], Some(1)), Some(1), "Shift+Up");
        assert_eq!(
            keyboard_menu_item(&[1, 2], Some(5)),
            Some(1),
            "the keyboard on an item not selected"
        );
        assert_eq!(keyboard_menu_item(&[3], None), Some(3));
        assert_eq!(keyboard_menu_item(&[], Some(2)), None, "nothing selected");
    }

    /// The service actions and "Open as administrator…" go above "Show
    /// more options" in a group of their own, in the classic menu above
    /// Properties, which ends it as Windows' does, and at the end of a
    /// menu without either.
    ///
    /// parity: CMD-010
    #[test]
    fn extras_sit_above_show_more_options_or_at_the_end() {
        let extras = || vec![entry("Open as administrator…", WindowAction::OpenAsAdministrator)];
        let mut compact = vec![
            entry("Properties", WindowAction::Properties),
            MenuEntry::Divider,
            entry("Show more options", WindowAction::ShowMoreOptions),
        ];
        add_extras(&mut compact, extras());
        assert_eq!(
            labels(&compact),
            [
                "Properties",
                "-",
                "Open as administrator…",
                "-",
                "Show more options"
            ]
        );
        // The classic menu ends with Properties, as Windows' does: the
        // extras go above it, in a group of their own.
        let mut classic = vec![
            entry("Copy", WindowAction::Copy),
            MenuEntry::Divider,
            entry("Properties", WindowAction::Properties),
        ];
        add_extras(&mut classic, extras());
        assert_eq!(
            labels(&classic),
            ["Copy", "-", "Open as administrator…", "-", "Properties"]
        );
        let mut background = vec![
            entry("Previous versions", WindowAction::PreviousVersions),
            entry("Properties", WindowAction::Properties),
        ];
        add_extras(&mut background, extras());
        assert_eq!(
            labels(&background),
            [
                "Previous versions",
                "-",
                "Open as administrator…",
                "-",
                "Properties"
            ]
        );
        let mut without = vec![entry("Copy", WindowAction::Copy)];
        add_extras(&mut without, extras());
        assert_eq!(labels(&without), ["Copy", "Open as administrator…"]);
        let mut unchanged = classic.clone();
        add_extras(&mut unchanged, Vec::new());
        assert_eq!(unchanged, classic, "no extras, no divider");
    }

    /// Shift+right-click opens the classic menu whatever the choice, as in
    /// Windows 11 Explorer.
    ///
    /// parity: CMD-010
    #[test]
    fn shift_right_click_opens_the_classic_menu() {
        let shift = gdk::ModifierType::SHIFT_MASK;
        assert_eq!(menu_style_for(MenuStyle::Compact, shift), MenuStyle::Classic);
        assert_eq!(
            menu_style_for(MenuStyle::Compact, gdk::ModifierType::empty()),
            MenuStyle::Compact
        );
        assert_eq!(
            menu_style_for(MenuStyle::Classic, gdk::ModifierType::empty()),
            MenuStyle::Classic
        );
    }

    #[test]
    fn zip_archives_are_known_by_name_or_type() {
        assert!(is_zip("Photos.ZIP", None));
        assert!(is_zip("download", Some("application/x-zip-compressed")));
        assert!(!is_zip("notes.txt", Some("text/plain")));
        assert!(is_zip("backup.tar.gz", None));
    }
}
