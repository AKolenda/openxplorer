// SPDX-License-Identifier: AGPL-3.0-only
//! A browsing window with independent tab histories and listings.
//!
//! Ports the page structure and the controller of `v2.0.0:desktop/ui/app.js`.
//! [`BrowserWindow`] is a `GtkApplicationWindow` subclass whose frame, the
//! static layout of `v2.0.0:desktop/ui/index.html`, is the template
//! `resources/ui/window.ui`. Each part of the frame is a widget with a
//! module of its own: the title bar ([`title_bar`], [`tab_strip`],
//! [`caption_buttons`]), the navigation row ([`navigation_buttons`],
//! [`address_bar`], [`search_box`]), the [`command_bar`], the [`sidebar`],
//! the [`folder_pane`], the [`details_pane`], the [`status_bar`] and the
//! [`toast`]. The running file operations show in the application's
//! separate [`progress_window`], each an action of its own
//! ([`transfer_panel`]). Settings is a location like a folder: its
//! [`SettingsPage`] is shown where the files are ([`settings_tab`]).
//!
//! The controller lives in submodules, one job each: tab state
//! ([`session`], read through [`active_tab`]), changing location
//! ([`navigation`]) and drawing it ([`location_view`]), listing
//! ([`loading`]), the selection ([`selection`]), the desktop's volumes and
//! places ([`environment`]), Quick access ([`quick_access`]), connecting
//! and removing drives ([`mounting`]), network sign-in
//! ([`network_session`]), the network commands ([`network_actions`],
//! [`network_sign_out`]), Network's info bar ([`network_info_bar`]) and
//! the places' menus ([`place_menus`]), the
//! skin ([`appearance`]), activation, actions, input
//! ([`type_to_select`]), the file operations and their [`dialog`]s
//! ([`file_ops`]), dragging and dropping files ([`file_drag`],
//! [`file_drop`]), moving tabs ([`tab_moves`]), the context menus
//! ([`context_menu`], [`tab_menu`]), searching ([`folder_search`],
//! [`cache_folder`]), Properties and previous versions ([`item_dialogs`],
//! [`snapshot_tabs`], [`version_restore`]), split tabs ([`split_view`]), folder sizes
//! ([`folder_size_scan`]), moving a relocated standard folder's files
//! ([`relocated_files`]), ZIP archives ([`archive_actions`]), requests
//! from other applications and the command line ([`external_requests`]),
//! Open with, Open in Terminal and updates ([`integration_actions`]),
//! closing while files are written ([`closing`]), and what the window
//! connects and lets go of ([`connections`]).
//! Widgets run window actions (`win.go-to`, `win.select-tab`, ...)
//! and report typing through calls of their own (such as
//! [`search_box::SearchBox::connect_query_changed`]), so the controller
//! never reaches into another widget's children; it connects directly only
//! to the window's own template children, such as the workspace split.

mod about;
mod actions;
mod activation;
mod active_tab;
mod address_bar;
mod address_completion;
mod address_menu;
mod address_options;
mod address_protocols;
mod administrator;
mod appearance;
mod archive_actions;
mod archive_edit;
mod archive_password;
mod breakpoints;
mod button_style;
mod cache_folder;
mod caller_window;
mod caption_buttons;
mod choose_details;
mod closing;
mod colour_tags;
mod column_header_style;
mod command_bar;
mod command_palette;
mod compact_density;
mod compress_dialog;
pub(crate) mod conflict_window;
mod connections;
mod context_menu;
mod copy_path;
mod crumb_drop;
mod crumb_menus;
mod default_prompt;
mod desktop_link;
mod details_hover;
mod details_pane;
mod disabled_reasons;
mod disk_tools;
mod disk_usage;
mod drag_surface;
mod drive_shortcuts;
mod empty_page;
mod empty_space_double_click;
mod environment;
mod expand_arrows;
mod expanding;
mod explorer_options;
mod external_requests;
pub(crate) mod extra_keys;
mod extract_into;
mod file_drag;
mod file_drop;
mod file_name_extensions;
mod file_ops;
mod first_start;
mod focus_regions;
mod focus_ring;
mod folder_options;
mod folder_pane;
mod folder_preload;
mod folder_search;
mod folder_size_scan;
mod folder_tree;
mod full_screen;
pub(crate) mod gallery;
pub(crate) mod gallery_locations;
mod gestures;
mod git_status;
mod grid_keys;
mod group_day;
mod group_headings;
mod help;
mod history_menu;
mod home_page;
mod imp;
mod input;
mod integration_actions;
mod item_check_boxes;
mod item_dialogs;
mod landing;
mod link_target;
mod listing_state;
mod live_search;
mod loading;
mod location_view;
mod menu_hover;
mod menu_popover;
mod mount_first;
mod mounting;
mod navigation;
mod navigation_buttons;
mod network_actions;
mod network_info_bar;
mod network_pane;
mod network_session;
mod network_sign_out;
mod notice_card;
mod open_several;
mod organizer_bar;
mod organizer_dialog;
mod pane_content;
mod pane_folders;
mod pane_pool;
mod pane_row;
mod picker;
mod place_commands;
mod place_editor;
mod place_menus;
mod preferences;
mod progress_window;
mod quick_access;
mod quick_preview;
mod quiet_tooltips;
mod recycle_bin_place;
mod relocated_files;
mod resting_pointer;
mod result_location;
mod root_places;
mod rubber_band;
mod run_on_open;
mod saved_search;
mod search_box;
mod search_divider;
mod search_layout;
mod search_steps;
mod select_matching;
mod selection;
mod selection_keys;
mod selection_rest;
mod send_to;
mod service_actions;
mod session;
mod session_restore;
mod this_pc_views;
pub(crate) use session_restore::{save_front_session, save_windows_for_quit};
mod settings_column;
mod settings_tab;
mod share;
mod shortcut_registry;
mod shortcuts_window;
mod sidebar;
mod sidebar_hiding;
mod sidebar_resizer;
mod sidebar_toggle;
mod single_click;
mod slow_click_rename;
mod slow_delay;
mod slow_location;
mod snapshot_tabs;
pub(crate) mod software_search;
mod sort_actions;
mod split_view;
mod star_prompt;
mod status_bar;
mod stop_listing;
mod tab_commands;
mod tab_layout;
mod tab_menu;
mod tab_moves;
mod tab_order;
mod tab_sessions;
mod tab_strip;
mod title_bar;
mod title_bar_menu;
mod toast;
mod transfer_panel;
mod type_applications;
mod type_to_select;
mod update_notice;
mod version_restore;
mod view_keys;
mod view_options;
mod view_style;
mod view_zoom;
mod watch_state;
pub(crate) mod widget_tree;
mod window_action;
mod window_keys;
mod window_size;
mod zip_copies;
mod zip_folder;

#[cfg(test)]
mod tests;

use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::app_context::AppContext;
use crate::settings_page::SettingsPage;
use crate::theme::Skin;

use address_bar::AddressBar;
use command_bar::CommandBar;
use details_pane::DetailsPane;
use folder_pane::FolderPane;
use search_box::SearchBox;
use sidebar::Sidebar;
use status_bar::StatusBar;
use tab_strip::TabStrip;

pub(crate) use crate::dialog::Dialog;
pub(crate) use actions::follow_text_size_keys;
pub(crate) use actions::install_accelerators;
pub(crate) use actions::set_command_palette;
pub(crate) use actions::set_extra_keys;
pub(crate) use actions::set_text_size_keys;
pub(crate) use button_style::ButtonStyle;
#[cfg(feature = "fuzzing")]
pub(crate) use caller_window::fuzz_parent;
pub(crate) use closing::{QUIT_WHILE_WRITING, WAIT_FOR_FORMAT};
pub(crate) use compact_density::DENSITY_CLASS as COMPACT_DENSITY_CLASS;
#[cfg(feature = "fuzzing")]
pub(crate) use desktop_link::fuzz_link;
#[cfg(feature = "fuzzing")]
pub(crate) use details_pane::{fuzz_rtf, fuzz_text};
pub(crate) use disk_tools::is_installed as is_disk_tool_installed;
pub(crate) use disk_usage::{
    popup_item_menu as popup_disk_usage_menu, ITEM_MENU_ACTIONS as DISK_USAGE_MENU_ACTIONS,
};
pub(crate) use file_ops::{allow_linux_name_characters, refuse_forbidden_characters, trim_typed_name};
pub(crate) use folder_pane::FolderView;
pub(crate) use item_dialogs::change_hidden_lists;
pub(crate) use menu_popover::OPENING_MOTION as MENU_OPENING_MOTION;
pub(crate) use menu_popover::SUBMENU_DELAY;
#[cfg(feature = "fuzzing")]
pub(crate) use picker::fuzz_quoted_names;
pub(crate) use progress_window::ProgressWindow;
pub(crate) use shortcut_registry::{
    check_key as check_shortcut_key, commands as shortcut_commands, keys_with as shortcut_keys_with,
    labels_of as shortcut_labels, pressed_key as pressed_shortcut_key,
    reset_conflict as shortcut_reset_conflict, same_key as same_shortcut_key, set_custom_shortcuts,
    ShortcutCommand,
};
pub(crate) use shortcuts_window::{query_matches as shortcut_query_matches, Group as ShortcutGroup};
pub(crate) use title_bar::list_open_windows_on_click;
pub(crate) use widget_tree::children;
pub(crate) use window_action::WindowAction;

glib::wrapper! {
    /// One OpenXplorer window: tabs, sidebar, folder views and details.
    pub(crate) struct BrowserWindow(ObjectSubclass<imp::BrowserWindow>)
        @extends gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl BrowserWindow {
    /// Creates an empty window of `app` sharing `context`. Add a tab with
    /// [`Self::add_tab`] before presenting it.
    pub(crate) fn new(app: &gtk::Application, context: &AppContext) -> Self {
        let window: Self = glib::Object::builder().property("application", app).build();
        window
            .imp()
            .context
            .set(context.clone())
            .expect("a new window has no context yet");
        window.start_pane_pool();
        window.start_network();
        window.configure_window_decorations();
        window.install_actions();
        window.install_split_view();
        window.install_size_scans();
        window.install_item_dialogs();
        window.install_quick_preview();
        window.install_network_info_bar();
        window.install_organizer_bar();
        window.install_archive_actions();
        window.install_send_to_actions();
        window.install_colour_tag_actions();
        window.install_input();
        window.install_title_bar_menu();
        window.connect_signals();
        window.connect_settings_page();
        window.watch_environment();
        window.watch_recycle_bin();
        window.install_pane_row();
        window.apply_preferences();
        window.install_sidebar_resizer();
        window.install_day_changes();
        window.focus_file_list_once_shown();
        crate::startup_trace::trace_window(&window);
        window
    }

    /// Whether Settings keeps every Properties window at Windows' one
    /// size, not resizable ("Keep Properties windows a fixed size").
    pub(crate) fn keeps_properties_fixed(&self) -> bool {
        self.context().settings_data().preferences.fixed_properties_size
    }

    /// The state shared by every window of the application.
    /// The context, for a window of its own that outlives this one, as
    /// Properties does.
    pub(crate) fn shared_context(&self) -> AppContext {
        self.context().clone()
    }

    fn context(&self) -> &AppContext {
        self.imp()
            .context
            .get()
            .expect("BrowserWindow::new sets the context")
    }

    fn skin(&self) -> &Skin {
        self.context().skin()
    }

    /// The tabs in the title bar.
    fn tab_strip(&self) -> &TabStrip {
        &self.imp().tab_strip
    }

    /// The breadcrumbs or the editable address.
    fn address_bar(&self) -> &AddressBar {
        &self.imp().address_bar
    }

    /// The divider between the address bar and the search box, for tests.
    #[cfg(test)]
    pub(super) fn search_divider(&self) -> gtk::Paned {
        self.imp().address_search.get()
    }

    /// The search box that filters the folder.
    fn search_box(&self) -> &SearchBox {
        &self.imp().search_box
    }

    /// The command bar under the navigation row.
    fn command_bar(&self) -> &CommandBar {
        &self.imp().command_bar
    }

    /// The split between the sidebar and the panes beside it.
    fn workspace(&self) -> &gtk::Paned {
        &self.imp().workspace
    }

    /// The navigation pane.
    fn sidebar(&self) -> &Sidebar {
        &self.imp().sidebar
    }

    /// The folder pane that shows the active pane of the tab in front:
    /// the left one, or the right one of a split tab ([`split_view`]).
    fn folder_pane(&self) -> &FolderPane {
        self.pane_on(self.imp().active_side.get())
    }

    /// The details pane.
    fn details_pane(&self) -> &DetailsPane {
        &self.imp().details_pane
    }

    /// The status bar.
    fn status_bar(&self) -> &StatusBar {
        &self.imp().status_bar
    }

    /// The Settings page.
    fn settings_page(&self) -> &SettingsPage {
        &self.imp().settings_page
    }

    /// The active folder's sorted, filtered native selection model, for
    /// tests.
    #[cfg(test)]
    pub(crate) fn folder_model(&self) -> &crate::folder_view::model::FolderModel {
        self.folder_pane().model()
    }

    /// The tab in front as a tab action's target, for tests.
    #[cfg(test)]
    pub(crate) fn active_tab_target(&self) -> Option<glib::Variant> {
        let active = self.imp().session.borrow().active_id();
        active.map(session::TabId::to_variant)
    }

    /// Shows a message in the window's toast: a refused command, a
    /// failure, or a recoverable startup or integration problem.
    pub(crate) fn show_message(&self, message: &str) {
        self.imp().toast.show(message);
    }

    /// Shows in the window's toast that an action finished, such as
    /// "Address copied.", unless Settings > Appearance > "Confirm finished
    /// actions with a short message" is off: Windows says nothing then.
    /// A message that also reports something not done is not one of these:
    /// it goes to [`Self::show_message`].
    pub(crate) fn show_info(&self, message: &str) {
        if self
            .context()
            .settings_data()
            .preferences
            .confirm_finished_actions
        {
            self.imp().toast.show(message);
        }
    }

    /// Hides the toast's message at once, as moving to another folder or
    /// tab does.
    pub(crate) fn hide_message(&self) {
        self.imp().toast.hide();
    }

    /// The message the toast showed last, for tests.
    #[cfg(test)]
    pub(crate) fn shown_message(&self) -> glib::GString {
        self.imp().toast.text()
    }
}
