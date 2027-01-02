// SPDX-License-Identifier: AGPL-3.0-only
//! The `GObject` side of [`super::BrowserWindow`]: its template children,
//! the state of its tabs and of each feature, and the class and lifetime
//! hooks GTK calls. The frame is the template `resources/ui/window.ui`,
//! the static layout of `v2.0.0:desktop/ui/index.html`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::LocationContext;

use super::activation::Activations;
use super::address_bar::AddressBar;
use super::breakpoints::WindowWidth;
use super::caption_buttons::CaptionButtons;
use super::closing::ClosingState;
use super::command_bar::CommandBar;
use super::connections::ExternalHandlers;
use super::details_pane::DetailsPane;
use super::file_drag::OutgoingDrag;
use super::file_drop::{DropLabels, FirstOffer, PendingDrop, ProgramChecks};
use super::file_ops::{FileOperations, OperationStart};
use super::folder_pane::FolderPane;
use super::menu_popover::MenuPopover;
use super::recycle_bin_place::RecycleBinWatch;
use super::search_box::SearchBox;
use super::session::Session;
use super::session::TabId;
use super::settings_tab::SettingsTabState;
use super::sidebar::Sidebar;
use super::star_prompt::StarPrompt;
use super::status_bar::StatusBar;
use super::tab_commands::ClosedTab;
use super::tab_moves::OutgoingTabDrag;
use super::tab_strip::TabStrip;
use super::toast::Toast;
use super::transfer_panel::TransferPanel;
use super::type_to_select::Typeahead;
use super::update_notice::UpdateNotice;
use crate::app_context::AppContext;
use crate::network::WindowNetwork;
use crate::resizer_control::ResizerControl;
use crate::search::{FolderSearch, SearchInfoStrip};
use crate::settings_page::SettingsPage;
use crate::volumes::VolumeRow;

/// Private state of [`super::BrowserWindow`]: the parts of the frame
/// it updates, then the state of its tabs.
#[derive(Debug, Default, gtk::CompositeTemplate)]
#[template(file = "../../resources/ui/window.ui")]
pub(crate) struct BrowserWindow {
    /// The tab row, either the custom title bar or the first content row.
    #[template_child]
    pub(super) tab_bar: TemplateChild<gtk::WindowHandle>,
    /// The content below the title bar, including tabs in system mode.
    #[template_child]
    pub(super) content_box: TemplateChild<gtk::Box>,
    /// Custom caption controls, hidden when the desktop supplies them.
    #[template_child]
    pub(super) start_caption_buttons: TemplateChild<CaptionButtons>,
    /// Custom caption controls at the end of the tab row.
    #[template_child]
    pub(super) end_caption_buttons: TemplateChild<CaptionButtons>,
    /// The tabs in the title bar.
    #[template_child]
    pub(super) tab_strip: TemplateChild<TabStrip>,
    /// "+", right after the last tab.
    #[template_child]
    pub(super) new_tab_button: TemplateChild<gtk::Button>,
    /// The empty part of the title bar, after "+", where the tab row ends.
    #[template_child]
    pub(super) title_drag: TemplateChild<gtk::Box>,
    /// The history buttons, the address and the search box.
    #[template_child]
    pub(super) navigation_row: TemplateChild<gtk::Box>,
    /// Back, Forward, Up and Refresh.
    #[template_child]
    pub(super) navigation_buttons: TemplateChild<gtk::Box>,
    /// Breadcrumbs or the editable address.
    #[template_child]
    pub(super) address_bar: TemplateChild<AddressBar>,
    /// The search box that filters the folder.
    #[template_child]
    pub(super) search_box: TemplateChild<SearchBox>,
    /// The address bar and the search box with the divider between them
    /// (LOOK-012).
    #[template_child]
    pub(super) address_search: TemplateChild<gtk::Paned>,
    /// New, the edit commands, Sort, View, More, appearance and Details.
    #[template_child]
    pub(super) command_bar: TemplateChild<CommandBar>,
    /// The navigation pane's slot: the pane, or beside a Settings
    /// category the column of categories (`settings_column.rs`).
    #[template_child]
    pub(super) side_slot: TemplateChild<gtk::Stack>,
    /// The column of Settings categories.
    #[template_child]
    pub(super) settings_column: TemplateChild<gtk::ScrolledWindow>,
    /// Its entries: Settings, then the categories.
    #[template_child]
    pub(super) settings_list: TemplateChild<gtk::ListBox>,
    /// "Search has moved here.", under the search box, shown once.
    #[template_child]
    pub(super) search_hint: TemplateChild<gtk::Box>,
    /// What a folder shows beside the navigation pane: its files and the
    /// details pane. Hidden while the tab is at Settings.
    #[template_child]
    pub(super) folder_area: TemplateChild<gtk::Box>,
    /// The split between the sidebar and the folder and details panes
    /// (`.sidebar-resizer`).
    #[template_child]
    pub(super) workspace: TemplateChild<gtk::Paned>,
    /// The resizer's keyboard and screen-reader side, beside the pane
    /// handle.
    #[template_child]
    pub(super) sidebar_resizer: TemplateChild<ResizerControl>,
    /// Whether the sidebar lists its hidden rows (SIDE-010).
    pub(super) sidebar_show_all: Cell<bool>,
    /// How many items the Recycle Bin holds, as its sidebar row shows.
    pub(super) trash_items: Cell<u32>,
    /// The folder last asked whether its drive may be written, and the
    /// answer: true when its file system is read-only (New is greyed).
    pub(super) read_only_drive: RefCell<(String, bool)>,
    /// The SMB share last found writable: its other folders are not asked
    /// about, as each question holds up the share's next listing.
    pub(super) writable_share: RefCell<Option<String>>,
    /// How many times the drive was asked whether it is read-only: only
    /// the newest question's answer counts, as an older one may come
    /// back last.
    pub(super) read_only_asked: Cell<u64>,
    /// The generation of the icons chosen in File icons (LOOK-029) the
    /// details pane last showed.
    pub(super) file_icons_shown: Cell<u32>,
    /// Whether colour tags were on when the window last followed the
    /// settings; `None` before it first did.
    pub(super) colour_tags_shown: Cell<Option<bool>>,
    /// Watches the Recycle Bin for its sidebar row.
    pub(super) recycle_bin_watch: RecycleBinWatch,
    /// The Places button shown in the navigation row while the navigation
    /// pane is hidden.
    pub(super) places_button: OnceCell<gtk::MenuButton>,
    /// The navigation pane.
    #[template_child]
    pub(super) sidebar: TemplateChild<Sidebar>,
    /// What a search looked at, above the columns while searching.
    #[template_child]
    pub(super) search_strip: TemplateChild<SearchInfoStrip>,
    /// The first folder pane of the left side, on the left of a split tab
    /// ([`super::pane_pool`] keeps more).
    #[template_child]
    pub(super) folder_pane: TemplateChild<FolderPane>,
    /// The folder pane on the right of a split tab (VIEW-059).
    #[template_child]
    pub(super) split_pane: TemplateChild<FolderPane>,
    /// The left side's panes, one shown ([`super::pane_pool`]).
    #[template_child]
    pub(super) start_pane_stack: TemplateChild<gtk::Stack>,
    /// The right side's panes, one shown.
    #[template_child]
    pub(super) end_pane_stack: TemplateChild<gtk::Stack>,
    /// The panes beyond the template's two, and the tab each showed last.
    pub(super) pane_pool: super::pane_pool::PanePool,
    /// While a side shows another of its panes, whose keyboard moves
    /// along without making that pane active.
    pub(super) flipping_panes: Cell<bool>,
    /// Whether Ctrl is held, as the window last heard
    /// ([`super::item_check_boxes`]).
    pub(super) ctrl_held: Cell<bool>,
    /// Whether item check boxes show only while Ctrl is held.
    pub(super) item_checks_wait: Cell<bool>,
    /// The row or tile of a folder view marked as having the keyboard
    /// ([`super::input::KEYBOARD_IN_CLASS`]).
    pub(super) keyboard_item: glib::WeakRef<gtk::Widget>,
    /// The two folder panes side by side.
    #[template_child]
    pub(super) pane_split: TemplateChild<gtk::Paned>,
    /// The left folder pane and its caption.
    #[template_child]
    pub(super) start_pane_column: TemplateChild<gtk::Box>,
    /// The right folder pane and its caption, shown while the tab is
    /// split.
    #[template_child]
    pub(super) end_pane_column: TemplateChild<gtk::Box>,
    /// Where the left pane is, while the tab is split.
    #[template_child]
    pub(super) start_pane_caption: TemplateChild<gtk::Label>,
    /// Where the right pane is.
    #[template_child]
    pub(super) end_pane_caption: TemplateChild<gtk::Label>,
    /// The left pane's caption and close button, shown while the tab is
    /// split.
    #[template_child]
    pub(super) start_pane_header: TemplateChild<gtk::Box>,
    /// The right pane's caption and close button.
    #[template_child]
    pub(super) end_pane_header: TemplateChild<gtk::Box>,
    /// Closes the left pane of a split tab.
    #[template_child]
    pub(super) start_pane_close: TemplateChild<gtk::Button>,
    /// Closes the right pane of a split tab.
    #[template_child]
    pub(super) end_pane_close: TemplateChild<gtk::Button>,
    /// Which folder pane shows the active pane of the tab in front.
    pub(super) active_side: Cell<super::session::PaneSide>,
    /// The window opened as a browsing window of its own, so the last one
    /// to close saves its tabs for the next start (TAB-053); snapshot
    /// windows do not.
    pub(super) remembers_session: Cell<bool>,
    /// The tabs as last saved while the window was open, in their saved
    /// form, so an unchanged session is not written again (TAB-053).
    pub(super) saved_session_text: RefCell<Option<String>>,
    /// How many times its 100% size the window's text is drawn, which
    /// widens the sidebar's default width; 0 until it is drawn.
    pub(super) sidebar_text_scale: Cell<f64>,
    /// The sidebar width the user chose, or the text size's default,
    /// which the window shows whenever it is wide enough; `None` until
    /// the sidebar is first placed.
    pub(super) sidebar_wanted: Cell<Option<i32>>,
    /// While the window itself moves the sidebar to fit its width, which
    /// is not a width anyone chose.
    pub(super) fitting_sidebar: Cell<bool>,
    /// Whether a fit of the sidebar to the window's width waits to run.
    pub(super) sidebar_fit_pending: Cell<bool>,
    /// The modifiers held at the last key press or click in a folder view,
    /// which decide how an activated folder opens (TAB-026).
    pub(super) view_modifiers: Cell<Option<gtk::gdk::ModifierType>>,
    pub(super) folder_hover: RefCell<Option<super::folder_preload::Hover>>,
    /// The share's folder being navigated to, already open.
    pub(super) opened_folder: RefCell<Option<super::folder_preload::OpenedFolder>>,
    /// The details pane beside the folder pane.
    #[template_child]
    pub(super) details_pane: TemplateChild<DetailsPane>,
    /// The action of the window's exclusive operation, or of its first
    /// transfer job, in the application's progress window.
    pub(super) transfer_panel: std::cell::OnceCell<TransferPanel>,
    /// The message at the bottom of the workspace.
    #[template_child]
    pub(super) toast: TemplateChild<Toast>,
    /// Pops up when the daily check finds a newer release.
    #[template_child]
    pub(super) update_notice: TemplateChild<UpdateNotice>,
    /// Asks for a GitHub star once the app has started a few times.
    #[template_child]
    pub(super) star_prompt: TemplateChild<StarPrompt>,
    /// Counts, the type-to-select hint and the view buttons.
    #[template_child]
    pub(super) status_bar: TemplateChild<StatusBar>,
    /// The file name, type list and buttons of a window that chooses
    /// files for another application; hidden otherwise (INT-032).
    #[template_child]
    pub(super) picker_bar: TemplateChild<gtk::Box>,
    /// The file dialog this window shows, if it is one.
    pub(super) picker: super::picker::PickerSlot,
    /// Whether the desktop can share by email (Share).
    pub(super) share: super::share::ShareState,
    /// The Settings page, shown on the Settings tab.
    #[template_child]
    pub(super) settings_page: TemplateChild<SettingsPage>,
    /// The folder shown before Settings and the places Settings offers
    /// the search index.
    pub(super) settings_tab: RefCell<SettingsTabState>,
    /// What the command bar's "…" menu keeps of the places the sidebar
    /// was last drawn from, until they are first drawn.
    pub(super) more_menu_places: RefCell<Option<super::location_view::MoreMenuPlaces>>,
    /// The place menu last opened on a page (a This PC tile), its folder
    /// pane and where in it, for "Show more options".
    pub(super) place_menu: RefCell<Option<super::place_menus::OpenPlaceMenu>>,
    /// Where the rows of the Back or Forward history menu open now, for
    /// a middle-click on one.
    pub(super) history_targets: RefCell<Vec<super::history_menu::StepTarget>>,
    /// What every window shares: the skin, settings and places. It
    /// comes from the application, so [`super::BrowserWindow::new`]
    /// sets it.
    pub(super) context: OnceCell<AppContext>,
    /// The window's sign-in prompts and dialogs and its server
    /// discovery; [`super::BrowserWindow::new`] sets it.
    pub(super) network: OnceCell<WindowNetwork>,
    /// The tabs and which one is active.
    pub(super) session: RefCell<Session>,
    /// The lookups still running per tab, so one that answers after its
    /// tab moved on is dropped (SAFE-013).
    pub(super) activations: RefCell<Activations>,
    /// Display names of the home folder and the mounted devices.
    pub(super) locations: RefCell<LocationContext>,
    /// Installed service actions, read on a worker and enabled individually.
    pub(super) service_actions: RefCell<Vec<ox_core::service_actions::ServiceAction>>,
    /// The drives and devices the volume monitor reported last.
    pub(super) volumes: RefCell<Vec<VolumeRow>>,
    /// The type-to-select prefix of the folder views.
    /// The group heading the heading menu opened on, which its commands
    /// act on (VIEW-022).
    pub(super) menu_heading: RefCell<Option<crate::folder_view::grid::GroupSlot>>,
    /// The header class of This PC's group whose heading menu opened
    /// last, which its Collapse group and Expand group act on.
    pub(super) this_pc_menu_group: RefCell<Option<String>>,
    /// The group heading whose row shows the keyboard ring.
    pub(super) focused_row: RefCell<Option<crate::folder_view::grid::GroupSlot>>,
    /// The group heading last clicked or moved to, which keeps the
    /// keyboard while the list has it and no row or tile does.
    pub(super) key_heading: RefCell<Option<crate::folder_view::grid::GroupSlot>>,
    /// The heading a first click selected the group of, and the selection
    /// and the keyboard's place before it, which a double-click puts back.
    pub(super) selection_before_click: RefCell<Option<super::group_headings::BeforeClick>>,
    pub(super) typeahead: RefCell<Typeahead>,
    /// The input method of the view that last had the keyboard, so a dead key
    /// or an IME commit typed on the window's chrome composes as it does in
    /// the view itself; see [`super::input`].
    pub(super) typeahead_input: RefCell<Option<gtk::IMMulticontext>>,
    /// The column Up and Down keep to in the icon grid, across rows of
    /// different lengths; see [`super::grid_keys`].
    pub(super) grid_column: Cell<Option<super::grid_keys::GridColumn>>,
    /// The search box's search.
    pub(super) search: RefCell<FolderSearch>,
    /// Counts the re-reads of changed text matches, so a late one never
    /// removes what a newer one kept; see [`super::live_search`].
    pub(super) content_recheck: Cell<u64>,
    /// Set while the window itself empties the search box, which then
    /// does not leave search results as the user emptying it does; see
    /// [`super::search_steps`].
    pub(super) clears_search_box: Cell<bool>,
    /// Where the active tab was in its search results, put back once they
    /// are found again after it came back to the front; see
    /// [`super::search_steps`].
    pub(super) results_view: RefCell<Option<super::search_steps::ResultsView>>,
    /// Set while the window puts a tab's search back in the search box,
    /// which unlike the user editing it keeps what the tab had selected.
    pub(super) restores_results: Cell<bool>,
    /// The files a search of names and contents last read or listed in the
    /// searched folder, and their size and modification time; see
    /// [`super::live_search`].
    pub(super) contents_checked: RefCell<std::collections::HashMap<String, super::live_search::FileStamp>>,
    /// In tests, a volume id and the root it mounts at, standing in for a
    /// drive the isolated session does not have.
    #[cfg(test)]
    pub(super) test_volume: RefCell<Option<(String, String)>>,
    /// In tests, whether Shift is held when a command runs, standing in
    /// for the keyboard the isolated session cannot press.
    #[cfg(test)]
    pub(super) test_shift_held: Cell<bool>,
    /// Counts the key presses, mouse presses and scrolls in the window,
    /// so a slow New ▸ Text document renames in place only when the user
    /// did nothing meanwhile.
    pub(super) input_generation: Cell<u64>,
    /// Counts what the user selected, or cleared, in the folder panes.
    pub(super) selection_choices: Cell<u64>,
    /// What the window showed when the operation that runs alone began.
    pub(super) operation_start: RefCell<OperationStart>,
    /// The items about to be copied or moved, and what the window showed
    /// when the user asked for it, before the clipboard was read or the
    /// items were taken out of an archive.
    pub(super) awaited_items: RefCell<Option<(HashSet<String>, OperationStart)>>,
    /// The passwords that opened password-protected ZIPs, by archive URI,
    /// in memory until the window closes (`archive_password`).
    pub(super) archive_passwords:
        RefCell<std::collections::HashMap<String, ox_core::archive::ArchivePassword>>,
    /// What the compressed TAR browsed last holds, until the window closes,
    /// so that its next folder opens without unpacking it again.
    pub(super) kept_archive: RefCell<ox_core::archive::KeptIndex>,
    /// In tests, a gate New ▸ Text document waits at before it creates
    /// the file, standing in for a slow share or phone.
    #[cfg(test)]
    pub(super) text_document_gate: RefCell<Option<async_channel::Receiver<()>>>,
    /// Set while the window swaps or reloads the model, so the
    /// selection it restores is not saved over the tab's selection.
    pub(super) changing_model: Cell<bool>,
    /// Set while the window shows a folder's saved display style, so
    /// showing it is not saved as the user's change.
    pub(super) applying_style: Cell<bool>,
    /// The folders of Gallery's collection as last seen, so a change made
    /// in another window or process lists Gallery again (HOME-025).
    pub(super) gallery_collection: RefCell<Vec<(String, String)>>,
    /// The Gallery Locations dialog while it is open (HOME-025).
    pub(super) gallery_locations: RefCell<Option<super::gallery_locations::GalleryLocations>>,
    /// The rubber band being drawn, while one is (SEL-012).
    pub(super) rubber_band: super::rubber_band::BandState,
    /// How many times a press has moved far enough to draw a rubber band,
    /// so a double-click on empty space knows a band came between its
    /// presses.
    pub(super) bands_drawn: Cell<u32>,
    /// Set until the file list takes keyboard focus in a new window or
    /// after Settings hides; see
    /// [`super::BrowserWindow::focus_new_file_list`].
    pub(super) file_list_awaits_focus: Cell<bool>,
    /// The window menu's Move or Size waiting, on Wayland, for the press
    /// that starts it.
    pub(super) armed_frame_drag: Cell<Option<super::title_bar_menu::FrameDrag>>,
    /// The item a folder opened from outside or typed into the address bar
    /// rang without selecting it, until the next key in the file list:
    /// Up or Down then moves on from it, as in Windows 11 (SEL-020).
    pub(super) ringed_item: Cell<Option<u32>>,
    /// Folder Options' "Always search file names and contents" as the
    /// window last followed it; `None` until it first did.
    pub(super) searches_contents: Cell<Option<bool>>,
    /// Settings > Search > "Show the search filter bar" as the window
    /// last followed it (SRCH-046); `None` before it first did.
    pub(super) shows_search_filter_bar: Cell<Option<bool>>,
    /// Settings > Search > "Search options write into the search box" as
    /// the window last followed it (SRCH-044); `None` before it first did.
    pub(super) writes_search_options: Cell<Option<bool>>,
    /// Set while a pin request is being checked and saved; another waits
    /// its turn by being ignored, as `state.pinBusy` in app.js.
    pub(super) pinning: Cell<bool>,
    /// The width band the layout was last fitted to.
    pub(super) window_width: Cell<WindowWidth>,
    /// What the window must disconnect when it goes away.
    pub(super) handlers: RefCell<ExternalHandlers>,
    /// The running file operation, Trash support and the file
    /// clipboard.
    pub(super) file_operations: RefCell<FileOperations>,
    /// Whether a close waits for a running write (TAB-049).
    pub(super) closing: Cell<ClosingState>,
    /// The user agreed to close every tab of the window (SET-010).
    pub(super) closing_tabs_confirmed: Cell<bool>,
    /// The file drag this window started, while it lasts.
    pub(super) outgoing_drag: RefCell<Option<OutgoingDrag>>,
    /// Until when clicks that open items are ignored, around a drag.
    pub(super) item_clicks_resume_at: Cell<Option<std::time::Instant>>,
    /// Which files under a drag are programs (DND-026).
    pub(super) program_checks: RefCell<ProgramChecks>,
    /// Where the last drop happened, in the folder pane's
    /// coordinates, for the drop menu.
    pub(super) drop_point: Cell<(f64, f64)>,
    /// The drop that waits for the drop menu's answer.
    pub(super) pending_drop: RefCell<Option<PendingDrop>>,
    /// What the drag over the window offered when it arrived.
    pub(super) first_offer: RefCell<Option<FirstOffer>>,
    /// What the label on the drag icon says over the window (DND-028).
    pub(super) drop_labels: RefCell<DropLabels>,
    /// Whether the items of this process's drag are all drives, with
    /// the drag generation it was read at: read once per drag, not at
    /// each motion (`file_drop/action.rs`).
    pub(super) drags_drives: Cell<Option<(u64, bool)>>,
    /// The drag the window last said it refuses, so it says so once.
    pub(super) explained_drop: RefCell<Option<glib::WeakRef<glib::Object>>>,
    /// The drop menu, built when first needed.
    pub(super) drop_menu: OnceCell<MenuPopover>,
    /// Why tooltips are off now: a drag of this window's items, the drop
    /// menu, a rename in place and a menu with the keyboard show none, as
    /// in Windows Explorer (DND-027, VIEW-073).
    pub(super) tooltips_off: Cell<super::quiet_tooltips::TooltipsOff>,
    /// The widgets whose tooltips were turned off, to turn them on again.
    pub(super) muted_tooltips: RefCell<Vec<glib::WeakRef<gtk::Widget>>>,
    /// The shortcut controllers of the window's key tables and how each is
    /// filled, to fill them again when the custom keys change
    /// ([`super::shortcut_registry`]).
    pub(super) shortcut_tables: RefCell<Vec<super::shortcut_registry::ShortcutTable>>,
    /// Where the pointer was last seen over the window, in its
    /// coordinates (VIEW-073).
    pub(super) pointer_now: Cell<Option<(f64, f64)>>,
    /// Where the pointer was when a press hid the tooltip shown: tooltips
    /// come back once it moved from there (VIEW-073).
    pub(super) pointer_when_hidden: Cell<Option<(f64, f64)>>,
    /// Whether the window hides GTK's tooltip popup when it shows while
    /// tooltips are off (VIEW-073).
    pub(super) watches_tooltip: Cell<bool>,
    /// The menu or other popover with the keyboard, whose closing lets
    /// tooltips back (VIEW-073).
    pub(super) watched_popover: glib::WeakRef<gtk::Popover>,
    /// The tab a file drag hovers over, and the timer that shows it.
    pub(super) tab_hover: RefCell<Option<(TabId, glib::SourceId)>>,
    /// The scroll of a zone a file drag hovers near the edge of.
    pub(super) drag_scroll: RefCell<Option<super::file_drop::DragScroll>>,
    /// The crumb divider a file drag hovers over, and the timer that
    /// opens its subfolder menu (NAV-021).
    pub(super) divider_hover: RefCell<Option<(String, glib::SourceId)>>,
    /// The subfolder menu a file drag opened, which takes the drop.
    pub(super) drag_crumb_menu: super::crumb_drop::DragCrumbMenu,
    /// The folder listed to complete the typed address (NAV-030).
    pub(super) completion_listing: super::address_completion::CompletionListing,
    /// The command palette, once it was first opened.
    pub(super) command_palette: OnceCell<super::command_palette::CommandPalette>,
    /// The tab drag this window started, while it lasts.
    pub(super) outgoing_tab: RefCell<Option<OutgoingTabDrag>>,
    /// The timer that saves the window's size after a resize.
    pub(super) size_save: RefCell<Option<glib::SourceId>>,
    /// The size and maximized state the timer saves, noted when they
    /// change while the window is not full screen.
    pub(super) size_to_save: Cell<Option<ox_core::settings::WindowSize>>,
    /// Whether the window is full screen, as F11 last asked or the
    /// desktop last said (CMD-036).
    pub(super) wants_full_screen: Cell<bool>,
    /// Whether the window is full screen, as tests play the desktop's
    /// answer: the private test display has no window manager.
    #[cfg(test)]
    pub(super) full_screen_for_tests: Cell<Option<bool>>,
    /// Whether the window is maximized, as tests play the desktop's answer.
    #[cfg(test)]
    pub(super) maximized_for_tests: Cell<Option<bool>>,
    /// The tabs closed in this window, most recent first.
    pub(super) closed_tabs: RefCell<Vec<ClosedTab>>,
    /// The in-window dialogs, Properties by tab, and the tabs that
    /// browse snapshots.
    pub(super) item_dialogs: super::item_dialogs::ItemDialogs,
    /// The quick preview Space opens; set by `install_quick_preview`.
    pub(super) quick_preview: std::cell::OnceCell<super::quick_preview::QuickPreview>,
    /// The computers under Network in the navigation pane.
    pub(super) network_pane: super::network_pane::NetworkPane,
    /// The folder trees of the navigation pane's drives and shares.
    pub(super) pane_folders: super::pane_folders::PaneFolders,
    /// Network's info bar, shown while discovery cannot run.
    pub(super) network_info_bar: OnceCell<super::network_info_bar::NetworkInfoBar>,
    /// The file organizer's suggestion bar.
    pub(super) organizer_bar: OnceCell<super::organizer_bar::OrganizerBar>,
    /// The rename a slow second click on a name scheduled (OPS-011).
    pub(super) slow_click_rename: super::slow_click_rename::SlowClickRename,
    /// Folder Options' single-click mode: the item pressed and the one
    /// the pointer is on (SEL-018).
    pub(super) single_click: super::single_click::SingleClick,
    /// Measured folder sizes and the running folder-size scan.
    pub(super) size_scans: super::folder_size_scan::SizeScans,
}

#[glib::object_subclass]
impl ObjectSubclass for BrowserWindow {
    const NAME: &'static str = "OxBrowserWindow";
    type Type = super::BrowserWindow;
    type ParentType = gtk::ApplicationWindow;

    fn class_init(klass: &mut Self::Class) {
        // GtkBuilder finds the template's own types by name, so they
        // must be registered before the template is parsed.
        CaptionButtons::ensure_type();
        TabStrip::ensure_type();
        AddressBar::ensure_type();
        SearchBox::ensure_type();
        CommandBar::ensure_type();
        Sidebar::ensure_type();
        SearchInfoStrip::ensure_type();
        FolderPane::ensure_type();
        DetailsPane::ensure_type();
        TransferPanel::ensure_type();
        Toast::ensure_type();
        UpdateNotice::ensure_type();
        StarPrompt::ensure_type();
        StatusBar::ensure_type();
        SettingsPage::ensure_type();
        klass.bind_template();
    }

    fn instance_init(window: &glib::subclass::InitializingObject<Self>) {
        window.init_template();
    }
}

impl ObjectImpl for BrowserWindow {
    fn constructed(&self) {
        self.parent_constructed();
        crate::i18n::translate_template(&*self.obj(), "window.ui");
        let window = self.obj();
        // Each window has a window group of its own, which the dialogs
        // over it join, so a modal dialog holds back only the window it
        // belongs to and every other window stays usable, as in Windows.
        // In GTK's one default group a modal dialog held back them all.
        gtk::WindowGroup::new().add_window(&*window);
        window.finish_title_bar();
        // Its edges and corners resize it from inside too (Windows 11).
        crate::resize_edges::install(&*window);
        window.add_navigation_buttons();
        self.transfer_panel
            .set(TransferPanel::for_window(&window))
            .expect("constructed runs once per object");
        window.keep_session_saved();
    }

    fn dispose(&self) {
        // The window menu hangs on the tab row, which GTK finalizes with
        // the window; a popover must leave its parent first.
        self.obj().drop_title_bar_menu();
        self.obj().end_progress_actions();
        self.obj().end_size_scans();
        self.obj().close_properties_windows();
        self.obj().forget_archive_passwords();
        self.obj().end_band();
        self.obj().disconnect_external_handlers();
        self.obj().close_network();
        // Dropping the tabs cancels their listings and folder watches.
        self.folder_hover.take();
        self.session.take();
    }
}

impl WidgetImpl for BrowserWindow {
    fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
        self.parent_size_allocate(width, height, baseline);
        crate::resize_edges::allocate(&*self.obj(), width, height);
        self.obj().follow_width(width);
    }
}

impl WindowImpl for BrowserWindow {
    fn close_request(&self) -> glib::Propagation {
        // Safety rule "an update locks the application" (UPD-005): no
        // window closes while an update installs (closing.rs).
        if let Some(refusal) = self.obj().close_refusal() {
            self.obj().show_message(&refusal);
            self.obj().picking_close_refused();
            return glib::Propagation::Stop;
        }
        // A file dialog asks nothing before it closes: a question over it
        // could end up out of sight and leave it unanswerable. While it
        // writes files it says so and stays usable (INT-032).
        if self.obj().is_picking() {
            if self.obj().is_writing_files() {
                self.obj().show_message(&ox_core::i18n::gettext(
                    "Wait until the files are written, or cancel that, before closing this dialog.",
                ));
                self.obj().picking_close_refused();
                return glib::Propagation::Stop;
            }
        } else if !self.obj().may_close_now() {
            // Nor while it writes files: it asks whether to cancel first
            // (TAB-049).
            return glib::Propagation::Stop;
        }
        // Let go of keyboard focus first. On Wayland, GTK's input method
        // otherwise keeps the focused address entry and later asks a
        // destroyed widget for its cursor position (a Gtk-CRITICAL).
        GtkWindowExt::set_focus(&*self.obj(), None::<&gtk::Widget>);
        self.obj().save_pending_size();
        self.obj().save_session_if_last();
        // A closed window's sign-ins, listings and folder watches end with
        // it, even while something still holds the window (SAFE-011,
        // TAB-050).
        self.obj().close_network();
        self.session
            .borrow_mut()
            .change_panes(super::session::Tab::stop_reading);
        // So do its folder-size scans, and its Properties windows close
        // with the work they started (PROP-029).
        self.obj().end_size_scans();
        self.obj().close_properties_windows();
        self.obj().forget_archive_passwords();
        // A file dialog closed without a choice answers Cancelled
        // (INT-032).
        self.obj().end_picking_on_close();
        self.parent_close_request()
    }
}

impl ApplicationWindowImpl for BrowserWindow {}
