// SPDX-License-Identifier: AGPL-3.0-only
//! The Analyze disk usage window: a resizable window of its own, as a
//! Properties window is, 920 × 620 when it opens.
//!
//! At the top, Up, a breadcrumb of the folders opened from the scanned
//! one, the shown folder's total, and Rescan or, while a scan runs, Cancel.
//! Below, side by side, the shown folder's contents biggest first (Name,
//! Size, a bar of the share and Items) and the treemap of the same folder.
//! Selecting in either selects in the other; double-clicking or Enter on a
//! folder opens it in both, and Backspace or Alt+Up goes back up. A
//! right-click, Shift+F10 or the Menu key offers Open in new tab, Show in
//! folder, Move to Recycle Bin and Properties, which the browser window
//! that opened it carries out. The window closes with that browser window.

use std::cell::RefCell;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::EntryError;
use ox_core::sizes::{
    scan_disk_usage_in_background, DiskUsageKind, DiskUsageNode, DiskUsageProgress, DiskUsageTree,
    ScanStatus, SizeError,
};
use ox_core::transfer::Cancellation;

use super::{display_name, percent_text, share};
use crate::icons::{self, Art, ArtImage, Icon};
use crate::window::{BrowserWindow, WindowAction};

/// The window's width when it opens.
const WINDOW_WIDTH: i32 = 920;
/// Its height when it opens.
const WINDOW_HEIGHT: i32 = 620;
/// The list's share of the width, the treemap having the rest.
const LIST_SHARE: f64 = 0.45;
/// The size of a row's picture.
const ROW_ART: i32 = 16;
/// The size of the title bar's glyphs.
const CAPTION_GLYPH: i32 = 12;
/// The prefix of a list cell's widget name, before its row.
const ROW_NAME: &str = "disk-usage-row-";

thread_local! {
    /// The analyzer windows open in this process.
    static OPEN: RefCell<Vec<glib::WeakRef<DiskUsageWindow>>> = const { RefCell::new(Vec::new()) };
}

/// One row of the list: a child of the shown folder.
#[derive(Debug, Clone)]
struct Row {
    /// Its index among the shown folder's children.
    index: usize,
    name: String,
    kind: DiskUsageKind,
    bytes: u64,
    items: u64,
    /// Its share of the shown folder, 0–1.
    share: f64,
    percent: String,
    partial: bool,
}

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::subclass::prelude::*;
    use ox_core::transfer::Cancellation;

    use crate::disk_usage::{SharedTree, TreemapView};
    use crate::window::BrowserWindow;

    /// Private state of [`super::DiskUsageWindow`].
    #[derive(Debug, Default)]
    pub(crate) struct DiskUsageWindow {
        /// The scanned folder.
        pub(super) uri: RefCell<String>,
        pub(super) tree: SharedTree,
        /// The shown folder, as child indexes from the scanned one.
        pub(super) path: RefCell<Vec<usize>>,
        /// Stops the running scan.
        pub(super) cancel: RefCell<Option<Cancellation>>,
        /// Counts scans, so a late result of an earlier one is dropped.
        pub(super) generation: Cell<u64>,
        /// True while selecting in the list follows the treemap.
        pub(super) syncing: Cell<bool>,
        pub(super) opener: glib::WeakRef<BrowserWindow>,
        pub(super) title: gtk::Label,
        pub(super) content: gtk::Box,
        pub(super) up: gtk::Button,
        pub(super) crumbs: gtk::Box,
        pub(super) total: gtk::Label,
        pub(super) status: gtk::Label,
        /// What the finished scan says of itself, shown under the total.
        pub(super) scan_status: RefCell<String>,
        pub(super) rescan: gtk::Button,
        pub(super) cancel_button: gtk::Button,
        pub(super) paned: gtk::Paned,
        pub(super) rows: RefCell<Option<gtk::gio::ListStore>>,
        pub(super) selection: RefCell<Option<gtk::SingleSelection>>,
        pub(super) list: RefCell<Option<gtk::ColumnView>>,
        pub(super) treemap: TreemapView,
        /// The list's share was set for the first size.
        pub(super) has_split: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DiskUsageWindow {
        const NAME: &'static str = "OxDiskUsageWindow";
        type Type = super::DiskUsageWindow;
        // An application window, so the app's menus find their actions on
        // it; it joins no application, so the browser window's shortcuts
        // never reach it.
        type ParentType = gtk::ApplicationWindow;
    }

    impl ObjectImpl for DiskUsageWindow {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }
    }

    impl WidgetImpl for DiskUsageWindow {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            crate::resize_edges::allocate(&*self.obj(), width, height);
            if !self.has_split.replace(true) {
                let window = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(window) = window.upgrade() {
                        window.split_panes();
                    }
                });
            }
        }
    }

    impl WindowImpl for DiskUsageWindow {
        fn close_request(&self) -> glib::Propagation {
            if let Some(cancel) = self.cancel.take() {
                cancel.cancel();
            }
            self.parent_close_request()
        }
    }

    impl ApplicationWindowImpl for DiskUsageWindow {}
}

glib::wrapper! {
    /// The Analyze disk usage window.
    pub(crate) struct DiskUsageWindow(ObjectSubclass<imp::DiskUsageWindow>)
        @extends gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl DiskUsageWindow {
    /// Opens the analyzer at the folder or drive `uri` for `opener`, or
    /// brings forward the one that shows it already.
    pub(crate) fn open(opener: &BrowserWindow, uri: &str) -> Self {
        if let Some(open) = Self::open_windows()
            .into_iter()
            .find(|window| *window.imp().uri.borrow() == uri)
        {
            open.present();
            return open;
        }
        let window: Self = glib::Object::new();
        window.imp().opener.set(Some(opener));
        window.imp().uri.replace(uri.to_owned());
        // Closes with the browser window it acts through.
        opener.connect_destroy(glib::clone!(
            #[weak]
            window,
            move |_| window.close()
        ));
        OPEN.with_borrow_mut(|open| {
            open.retain(|window| window.upgrade().is_some());
            open.push(window.downgrade());
        });
        window.present();
        window.scan();
        window
    }

    /// The analyzer windows open now.
    pub(crate) fn open_windows() -> Vec<Self> {
        OPEN.with_borrow(|open| open.iter().filter_map(glib::WeakRef::upgrade).collect())
    }

    fn build(&self) {
        let imp = self.imp();
        self.set_default_size(WINDOW_WIDTH, WINDOW_HEIGHT);
        self.set_hide_on_close(false);
        self.add_css_class("ox");
        self.add_css_class("ox-disk-usage");
        self.set_titlebar(Some(&self.title_bar()));
        crate::window::follow_text_size_keys(self);
        imp.content.set_orientation(gtk::Orientation::Vertical);
        imp.content.append(&self.top_bar());
        imp.paned.set_orientation(gtk::Orientation::Horizontal);
        imp.paned.set_wide_handle(false);
        imp.paned.set_resize_start_child(true);
        imp.paned.set_resize_end_child(true);
        imp.paned.set_shrink_start_child(false);
        imp.paned.set_shrink_end_child(false);
        imp.paned.set_vexpand(true);
        imp.paned.set_start_child(Some(&self.list_pane()));
        imp.treemap.add_css_class("disk-usage-treemap");
        imp.paned.set_end_child(Some(&imp.treemap));
        imp.content.append(&imp.paned);
        self.set_child(Some(&imp.content));
        self.connect_treemap();
        self.install_actions();
        self.add_controller(crate::modal::escape_closes());
        self.add_controller(self.keys());
        self.set_resizable(true);
        crate::resize_edges::install(self);
        self.update_relation(&[gtk::accessible::Relation::LabelledBy(&[imp.title.upcast_ref()])]);
    }

    /// The title, with Maximize and Close, as a handle the window is
    /// dragged by.
    fn title_bar(&self) -> gtk::WindowHandle {
        let imp = self.imp();
        let bar = gtk::Box::builder()
            .css_classes(["ox-titlebar", "disk-usage-titlebar"])
            .build();
        let art = icons::image(Icon::HardDrive, 16);
        art.add_css_class("disk-usage-title-art");
        art.set_valign(gtk::Align::Center);
        bar.append(&art);
        imp.title.set_xalign(0.0);
        imp.title.set_hexpand(true);
        imp.title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        imp.title.set_max_width_chars(1);
        imp.title.add_css_class("disk-usage-title");
        bar.append(&imp.title);
        let maximize = caption_button(Icon::Maximize, &ox_core::i18n::gettext("Maximize"));
        maximize.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| {
                if window.is_maximized() {
                    window.unmaximize();
                } else {
                    window.maximize();
                }
            }
        ));
        bar.append(&maximize);
        let close = caption_button(Icon::Dismiss, &ox_core::i18n::gettext("Close"));
        close.add_css_class("close");
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.close()
        ));
        bar.append(&close);
        gtk::WindowHandle::builder().child(&bar).build()
    }

    /// Up, the breadcrumb, the total and status, and Rescan and Cancel.
    fn top_bar(&self) -> gtk::Box {
        let imp = self.imp();
        let bar = gtk::Box::builder()
            .css_classes(["disk-usage-bar"])
            .spacing(6)
            .build();
        imp.up.set_child(Some(&icons::image(Icon::ArrowUp, 16)));
        imp.up.add_css_class("disk-usage-up");
        let up = ox_core::i18n::gettext("Up one level");
        imp.up.set_tooltip_text(Some(&up));
        imp.up.update_property(&[gtk::accessible::Property::Label(&up)]);
        imp.up.set_sensitive(false);
        imp.up.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.go_up()
        ));
        bar.append(&imp.up);
        imp.crumbs.add_css_class("disk-usage-crumbs");
        imp.crumbs.set_hexpand(true);
        let crumbs = gtk::ScrolledWindow::builder()
            .child(&imp.crumbs)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .build();
        bar.append(&crumbs);
        let figures = gtk::Box::new(gtk::Orientation::Vertical, 0);
        figures.set_valign(gtk::Align::Center);
        imp.total.add_css_class("disk-usage-total");
        imp.total.set_xalign(1.0);
        imp.status.add_css_class("disk-usage-status");
        imp.status.set_xalign(1.0);
        imp.status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        imp.status.set_max_width_chars(48);
        figures.append(&imp.total);
        figures.append(&imp.status);
        bar.append(&figures);
        imp.rescan.set_child(Some(&labelled_glyph(
            Icon::ArrowClockwise,
            &ox_core::i18n::gettext("Rescan"),
        )));
        imp.rescan.add_css_class("disk-usage-command");
        imp.rescan.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.scan()
        ));
        bar.append(&imp.rescan);
        imp.cancel_button.set_child(Some(&labelled_glyph(
            Icon::Dismiss,
            &ox_core::i18n::gettext("Cancel"),
        )));
        imp.cancel_button.add_css_class("disk-usage-command");
        imp.cancel_button.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.cancel_scan()
        ));
        bar.append(&imp.cancel_button);
        bar
    }

    /// The list of the shown folder's contents, biggest first.
    fn list_pane(&self) -> gtk::ScrolledWindow {
        let imp = self.imp();
        let rows = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(rows.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        let list = gtk::ColumnView::new(Some(selection.clone()));
        list.add_css_class("disk-usage-list");
        list.set_reorderable(false);
        list.set_show_column_separators(false);
        list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Folder contents by size",
        ))]);
        for (title, column) in [
            (ox_core::i18n::gettext("Name"), Column::Name),
            (ox_core::i18n::gettext("Size"), Column::Size),
            (ox_core::i18n::gettext("Percent"), Column::Percent),
            (ox_core::i18n::gettext("Items"), Column::Items),
        ] {
            let view_column = gtk::ColumnViewColumn::new(Some(&title), Some(column.factory()));
            view_column.set_expand(column == Column::Name);
            view_column.set_resizable(true);
            if column == Column::Percent {
                view_column.set_fixed_width(110);
            }
            list.append_column(&view_column);
        }
        selection.connect_selected_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |selection| window.list_selected(selection.selected())
        ));
        list.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, position| window.open_row(position)
        ));
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |gesture, _, x, y| {
                let Some(list) = gesture.widget() else {
                    return;
                };
                if let Some(index) = row_at(&list, x, y) {
                    window.select_row(index);
                    window.popup_menu_for(&[index], &list, x, y);
                }
            }
        ));
        list.add_controller(click);
        imp.rows.replace(Some(rows));
        imp.selection.replace(Some(selection));
        imp.list.replace(Some(list.clone()));
        gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .css_classes(["disk-usage-list-scroller"])
            .build()
    }

    /// Wires the treemap's clicks to the list and the folder shown.
    fn connect_treemap(&self) {
        let treemap = &self.imp().treemap;
        treemap.connect_select(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |path| window.treemap_selected(path)
        ));
        treemap.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |path| window.open_path(path)
        ));
        treemap.connect_menu(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |path, x, y| {
                window.treemap_selected(path);
                let treemap = window.imp().treemap.clone();
                window.popup_menu_for(path, &treemap, x, y);
            }
        ));
    }

    /// Backspace and Alt+Up go up; Shift+F10 and the Menu key open the
    /// selected item's menu.
    fn keys(&self) -> gtk::ShortcutController {
        let shortcuts = gtk::ShortcutController::new();
        let up = gtk::CallbackAction::new(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                window.go_up();
                glib::Propagation::Stop
            }
        ));
        for (key, modifiers) in [
            (gdk::Key::BackSpace, gdk::ModifierType::empty()),
            (gdk::Key::Up, gdk::ModifierType::ALT_MASK),
        ] {
            let trigger = gtk::KeyvalTrigger::new(key, modifiers);
            shortcuts.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(up.clone())));
        }
        let menu = gtk::CallbackAction::new(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                window.popup_menu_for_selection();
                glib::Propagation::Stop
            }
        ));
        for (key, modifiers) in [
            (gdk::Key::F10, gdk::ModifierType::SHIFT_MASK),
            (gdk::Key::Menu, gdk::ModifierType::empty()),
        ] {
            let trigger = gtk::KeyvalTrigger::new(key, modifiers);
            shortcuts.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(menu.clone())));
        }
        shortcuts
    }

    /// The actions the item menu runs, carried out by the browser window
    /// that opened the analyzer.
    fn install_actions(&self) {
        for action in crate::window::DISK_USAGE_MENU_ACTIONS {
            let entry = gio::ActionEntry::builder(action.name())
                .parameter_type(Some(glib::VariantTy::STRING))
                .activate(move |window: &Self, _, target| {
                    if let Some(uri) = target.and_then(glib::Variant::str) {
                        window.run_item_command(action, uri);
                    }
                })
                .build();
            self.add_action_entries([entry]);
        }
    }

    /// Runs the item menu's `action` on `uri`.
    fn run_item_command(&self, action: WindowAction, uri: &str) {
        let Some(opener) = self.imp().opener.upgrade() else {
            return;
        };
        if action == WindowAction::TrashFolder {
            // Delete's confirmation shows over the browser window.
            opener.present();
            let uri = uri.to_owned();
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = window)]
                self,
                async move {
                    opener.trash_dropped(vec![uri.clone()]).await;
                    let file = gio::File::for_uri(&uri);
                    if !file.query_exists(None::<&gio::Cancellable>) {
                        window.forget(&uri);
                    }
                }
            ));
            return;
        }
        let target = uri.to_variant();
        let _ = WidgetExt::activate_action(&opener, &format!("win.{}", action.name()), Some(&target));
        if action != WindowAction::PropertiesOf {
            opener.present();
        }
    }

    /// Scans the folder again, or for the first time.
    pub(crate) fn scan(&self) {
        let imp = self.imp();
        if let Some(cancel) = imp.cancel.take() {
            cancel.cancel();
        }
        let cancel = Cancellation::new();
        imp.cancel.replace(Some(cancel.clone()));
        let generation = imp.generation.get() + 1;
        imp.generation.set(generation);
        let shown_uri = self.shown_uri();
        imp.tree.replace(None);
        imp.treemap.clear();
        self.fill_rows(None);
        imp.rescan.set_visible(false);
        imp.cancel_button.set_visible(true);
        imp.total.set_text("");
        imp.status.set_text(&ox_core::i18n::gettext("Scanning…"));
        let uri = imp.uri.borrow().clone();
        self.show_crumbs_for_uri(&uri);
        let (sender, receiver) = async_channel::unbounded::<DiskUsageProgress>();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(progress) = receiver.recv().await {
                let Some(window) = window.upgrade() else {
                    break;
                };
                if window.imp().generation.get() == generation {
                    window.show_progress(progress);
                }
            }
        });
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let outcome = scan_disk_usage_in_background(uri, cancel, move |progress| {
                let _ = sender.send_blocking(progress);
            })
            .await;
            if let Some(window) = window.upgrade() {
                if window.imp().generation.get() == generation {
                    window.finish_scan(outcome, shown_uri.as_deref());
                }
            }
        });
    }

    /// Stops the running scan; what it counted stays.
    pub(crate) fn cancel_scan(&self) {
        if let Some(cancel) = self.imp().cancel.borrow().as_ref() {
            cancel.cancel();
        }
    }

    /// Whether a scan is running.
    #[cfg(test)]
    pub(crate) fn is_scanning(&self) -> bool {
        self.imp().cancel_button.is_visible()
    }

    fn show_progress(&self, progress: DiskUsageProgress) {
        // A report that arrives after the scan finished changes nothing.
        if self.imp().cancel.borrow().is_none() {
            return;
        }
        let items = ox_core::format::grouped(progress.entries);
        let message = ox_core::i18n::ngettext(
            "Scanning… {count} item, {size}",
            "Scanning… {count} items, {size}",
            progress.entries,
        );
        let size = ox_core::format::short_size(progress.bytes);
        let text = ox_core::i18n::format_message(&message, &[("count", &items), ("size", &size)]);
        self.imp().status.set_text(&text);
    }

    /// Shows the scan's tree, opened at the folder `shown_uri` showed
    /// before a rescan, or why it failed.
    fn finish_scan(&self, outcome: Result<DiskUsageTree, SizeError>, shown_uri: Option<&str>) {
        let imp = self.imp();
        imp.cancel.replace(None);
        imp.cancel_button.set_visible(false);
        imp.rescan.set_visible(true);
        match outcome {
            Ok(tree) => {
                let status = match tree.status {
                    ScanStatus::Complete | ScanStatus::Scanning => String::new(),
                    other => other.reason().to_owned(),
                };
                imp.scan_status.replace(status);
                let path = shown_uri
                    .and_then(|uri| path_to(&tree.root, uri))
                    .unwrap_or_default();
                imp.tree.replace(Some(tree));
                self.show_folder(&path);
            }
            Err(error) => {
                let text = if error == SizeError::Read(EntryError::Cancelled) {
                    ScanStatus::Cancelled.reason().to_owned()
                } else {
                    error.to_string()
                };
                imp.status.set_text(&text);
                imp.total.set_text("");
            }
        }
    }

    /// Shows the folder at `path` from the scanned one in the list and the
    /// treemap.
    pub(crate) fn show_folder(&self, path: &[usize]) {
        let imp = self.imp();
        let folder = {
            let tree = imp.tree.borrow();
            tree.as_ref().and_then(|tree| {
                let node = tree.root.descendant(path).filter(|node| node.is_folder())?;
                Some((shallow_copy(node), crumbs_of(&tree.root, path)))
            })
        };
        let Some((folder, crumbs)) = folder else {
            return;
        };
        // A folder past the tree's bound has its total but not its
        // contents.
        let status = if folder.pruned {
            ox_core::i18n::gettext("This folder holds too many items to list them all.")
        } else {
            imp.scan_status.borrow().clone()
        };
        imp.status.set_text(&status);
        imp.path.replace(path.to_vec());
        self.fill_rows(Some(&folder));
        imp.treemap.show(&imp.tree, path);
        imp.up.set_sensitive(!path.is_empty());
        let size = ox_core::format::short_size(folder.bytes);
        let count = ox_core::format::grouped(folder.items);
        let items = ox_core::i18n::ngettext("{size} · {count} item", "{size} · {count} items", folder.items);
        imp.total.set_text(&ox_core::i18n::format_message(
            &items,
            &[("size", &size), ("count", &count)],
        ));
        self.show_crumbs(&crumbs);
        let title = ox_core::i18n::format_message("Disk usage of {name}", &[("name", &folder.name)]);
        imp.title.set_text(&title);
        self.set_title(Some(&title));
    }

    /// The list's rows for `folder`'s children, or none.
    fn fill_rows(&self, folder: Option<&DiskUsageNode>) {
        let imp = self.imp();
        let Some(rows) = imp.rows.borrow().clone() else {
            return;
        };
        imp.syncing.set(true);
        let items: Vec<glib::BoxedAnyObject> = folder
            .map(|folder| {
                folder
                    .children
                    .iter()
                    .enumerate()
                    .map(|(index, child)| {
                        glib::BoxedAnyObject::new(Row {
                            index,
                            name: display_name(child),
                            kind: child.kind,
                            bytes: child.bytes,
                            items: child.items,
                            share: share(child.bytes, folder.bytes),
                            percent: percent_text(child.bytes, folder.bytes),
                            partial: child.partial,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        rows.splice(0, rows.n_items(), &items);
        if let Some(selection) = imp.selection.borrow().as_ref() {
            selection.set_selected(gtk::INVALID_LIST_POSITION);
        }
        imp.syncing.set(false);
    }

    /// The breadcrumb: the scanned folder, then each folder opened below
    /// it, each a button that shows it.
    fn show_crumbs(&self, crumbs: &[(String, Vec<usize>)]) {
        let holder = &self.imp().crumbs;
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        let last = crumbs.len().saturating_sub(1);
        for (position, (name, path)) in crumbs.iter().enumerate() {
            if position > 0 {
                let chevron = icons::image(Icon::ChevronRight16, 12);
                chevron.add_css_class("disk-usage-chevron");
                holder.append(&chevron);
            }
            let button = gtk::Button::with_label(name);
            button.add_css_class("disk-usage-crumb");
            if position == last {
                button.add_css_class("current");
            }
            let path = path.clone();
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.show_folder(&path)
            ));
            holder.append(&button);
        }
    }

    /// The breadcrumb while scanning: the scanned folder's name.
    fn show_crumbs_for_uri(&self, uri: &str) {
        let name = gio::File::for_uri(uri)
            .basename()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| name != "/")
            .unwrap_or_else(|| uri.to_owned());
        self.show_crumbs(&[(name.clone(), Vec::new())]);
        let title = ox_core::i18n::format_message("Disk usage of {name}", &[("name", &name)]);
        self.imp().title.set_text(&title);
        self.set_title(Some(&title));
    }

    /// The shown folder's URI, while a tree is shown.
    fn shown_uri(&self) -> Option<String> {
        let imp = self.imp();
        let tree = imp.tree.borrow();
        let node = tree.as_ref()?.root.descendant(&imp.path.borrow())?;
        Some(node.uri.clone())
    }

    /// Shows the folder above the shown one.
    pub(crate) fn go_up(&self) {
        let mut path = self.imp().path.borrow().clone();
        if path.pop().is_some() {
            self.show_folder(&path);
        }
    }

    /// The path of the shown folder from the scanned one.
    #[cfg(test)]
    pub(crate) fn shown_path(&self) -> Vec<usize> {
        self.imp().path.borrow().clone()
    }

    /// The list's row names, in order.
    #[cfg(test)]
    pub(crate) fn row_names(&self) -> Vec<String> {
        let Some(rows) = self.imp().rows.borrow().clone() else {
            return Vec::new();
        };
        (0..rows.n_items())
            .filter_map(|position| rows.item(position).and_downcast::<glib::BoxedAnyObject>())
            .map(|row| row.borrow::<Row>().name.clone())
            .collect()
    }

    /// The selected row, if any.
    pub(crate) fn selected_row(&self) -> Option<usize> {
        let selected = self.imp().selection.borrow().as_ref()?.selected();
        (selected != gtk::INVALID_LIST_POSITION).then(|| usize::try_from(selected).unwrap_or(usize::MAX))
    }

    /// The treemap.
    #[cfg(test)]
    pub(crate) fn treemap(&self) -> super::TreemapView {
        self.imp().treemap.clone()
    }

    /// The status line under the total.
    #[cfg(test)]
    pub(crate) fn status_text(&self) -> String {
        self.imp().status.text().to_string()
    }

    /// The total of the shown folder.
    #[cfg(test)]
    pub(crate) fn total_text(&self) -> String {
        self.imp().total.text().to_string()
    }

    /// Selects the row of the shown folder's child `index`.
    pub(crate) fn select_row(&self, index: usize) {
        let imp = self.imp();
        let (Some(selection), Ok(position)) = (imp.selection.borrow().clone(), u32::try_from(index)) else {
            return;
        };
        selection.set_selected(position);
        if let Some(list) = imp.list.borrow().as_ref() {
            list.scroll_to(position, None, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    /// The list selected the row at `position`: the treemap follows.
    fn list_selected(&self, position: u32) {
        let imp = self.imp();
        if imp.syncing.get() {
            return;
        }
        let path = usize::try_from(position)
            .ok()
            .filter(|_| position != gtk::INVALID_LIST_POSITION)
            .map(|index| vec![index]);
        imp.treemap.set_selected(path.as_deref());
    }

    /// The treemap selected the tile at `path`: the list selects the row
    /// that holds it, and the treemap keeps the tile itself outlined.
    fn treemap_selected(&self, path: &[usize]) {
        let imp = self.imp();
        let Some(&index) = path.first() else {
            return;
        };
        imp.syncing.set(true);
        self.select_row(index);
        imp.syncing.set(false);
        imp.treemap.set_selected(Some(path));
    }

    /// Enter or a double-click on the row at `position`: a folder opens.
    fn open_row(&self, position: u32) {
        if let Ok(index) = usize::try_from(position) {
            self.open_path(&[index]);
        }
    }

    /// Opens the folder at `path` from the shown one; a file is selected.
    pub(crate) fn open_path(&self, path: &[usize]) {
        let mut full = self.imp().path.borrow().clone();
        full.extend_from_slice(path);
        let is_folder = {
            let tree = self.imp().tree.borrow();
            tree.as_ref()
                .and_then(|tree| tree.root.descendant(&full))
                .is_some_and(DiskUsageNode::is_folder)
        };
        if is_folder {
            self.show_folder(&full);
        } else {
            self.treemap_selected(path);
        }
    }

    /// The menu of the item at `path` from the shown folder, pointing at
    /// `x`, `y` in `widget`.
    fn popup_menu_for(&self, path: &[usize], widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let imp = self.imp();
        let mut full = imp.path.borrow().clone();
        full.extend_from_slice(path);
        let target = {
            let tree = imp.tree.borrow();
            tree.as_ref()
                .and_then(|tree| tree.root.descendant(&full))
                .filter(|node| node.kind != DiskUsageKind::OtherFiles)
                .map(|node| (node.uri.clone(), node.is_folder()))
        };
        let Some((uri, is_folder)) = target else {
            return;
        };
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let point = widget
            .compute_point(&imp.content, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(0.0, 0.0));
        crate::window::popup_disk_usage_menu(
            &imp.content,
            &uri,
            is_folder,
            f64::from(point.x()),
            f64::from(point.y()),
        );
    }

    /// Shift+F10 or the Menu key: the selected item's menu, at its row.
    fn popup_menu_for_selection(&self) {
        let imp = self.imp();
        let path = imp
            .treemap
            .selected()
            .or_else(|| self.selected_row().map(|index| vec![index]));
        let Some(path) = path else {
            return;
        };
        let Some(list) = imp.list.borrow().clone() else {
            return;
        };
        let cell = path.first().and_then(|&index| cell_of_row(&list, index));
        match cell {
            Some(cell) => {
                let height = f64::from(cell.height());
                self.popup_menu_for(&path, &cell, 12.0, height / 2.0);
            }
            None => self.popup_menu_for(&path, &list, 24.0, 24.0),
        }
    }

    /// The item at `uri` went to the Recycle Bin: it leaves the tree, and
    /// its folders' totals drop by what it took.
    pub(crate) fn forget(&self, uri: &str) {
        let imp = self.imp();
        let removed = {
            let mut tree = imp.tree.borrow_mut();
            let Some(tree) = tree.as_mut() else {
                return;
            };
            let Some(path) = path_to(&tree.root, uri).filter(|path| !path.is_empty()) else {
                return;
            };
            remove_at(&mut tree.root, &path);
            path
        };
        // A shown folder inside what went shows the folder that held it.
        let mut shown = imp.path.borrow().clone();
        if shown.starts_with(&removed) {
            shown.truncate(removed.len() - 1);
        } else if shown.len() >= removed.len() && shown[..removed.len() - 1] == removed[..removed.len() - 1] {
            // A later sibling moved up one place.
            let at = removed.len() - 1;
            if shown[at] > removed[at] {
                shown[at] -= 1;
            }
        }
        self.show_folder(&shown);
    }

    /// Gives the list its share of the width once the window has one.
    #[expect(clippy::cast_possible_truncation, reason = "a width of a window")]
    fn split_panes(&self) {
        let paned = &self.imp().paned;
        let width = paned.width();
        if width > 0 {
            paned.set_position((f64::from(width) * LIST_SHARE).round() as i32);
        }
    }
}

/// The columns of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Size,
    Percent,
    Items,
}

impl Column {
    /// The factory that makes and fills this column's cells.
    fn factory(self) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let cell = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            cell.add_css_class("disk-usage-cell");
            match self {
                Column::Name => {
                    let art = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    art.add_css_class("disk-usage-art");
                    cell.append(&art);
                    let label = gtk::Label::builder()
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::Middle)
                        .hexpand(true)
                        .build();
                    cell.append(&label);
                }
                Column::Size | Column::Items => {
                    let label = gtk::Label::builder().xalign(1.0).hexpand(true).build();
                    label.add_css_class("numeric");
                    cell.append(&label);
                }
                Column::Percent => {
                    let bar = gtk::LevelBar::builder()
                        .min_value(0.0)
                        .max_value(1.0)
                        .hexpand(true)
                        .valign(gtk::Align::Center)
                        .build();
                    bar.add_css_class("disk-usage-share");
                    bar.set_accessible_role(gtk::AccessibleRole::Presentation);
                    cell.append(&bar);
                    let label = gtk::Label::builder().xalign(1.0).width_chars(4).build();
                    label.add_css_class("numeric");
                    cell.append(&label);
                }
            }
            item.set_child(Some(&cell));
        });
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let (Some(cell), Some(row)) = (
                item.child().and_downcast::<gtk::Box>(),
                item.item().and_downcast::<glib::BoxedAnyObject>(),
            ) else {
                return;
            };
            let row = row.borrow::<Row>();
            cell.set_widget_name(&format!("{ROW_NAME}{}", row.index));
            self.fill(&cell, &row);
        });
        factory
    }

    /// Shows `row` in `cell`.
    fn fill(self, cell: &gtk::Box, row: &Row) {
        match self {
            Column::Name => {
                if let Some(art) = cell.first_child().and_downcast::<gtk::Box>() {
                    while let Some(child) = art.first_child() {
                        art.remove(&child);
                    }
                    let picture = match row.kind {
                        DiskUsageKind::Folder => Art::Folder,
                        DiskUsageKind::File => Art::for_file_name(&row.name),
                        DiskUsageKind::OtherFiles => Art::File(crate::icons::FileType::Document),
                    };
                    art.append(&ArtImage::new(picture, ROW_ART));
                }
                if let Some(label) = cell.last_child().and_downcast::<gtk::Label>() {
                    label.set_text(&row.name);
                    if row.partial {
                        label.set_tooltip_text(Some(&ox_core::i18n::gettext(
                            "Some items in this folder could not be counted.",
                        )));
                    } else {
                        label.set_tooltip_text(None);
                    }
                }
            }
            Column::Size => {
                if let Some(label) = cell.first_child().and_downcast::<gtk::Label>() {
                    label.set_text(&ox_core::format::short_size(row.bytes));
                }
            }
            Column::Percent => {
                if let Some(bar) = cell.first_child().and_downcast::<gtk::LevelBar>() {
                    bar.set_value(row.share);
                }
                if let Some(label) = cell.last_child().and_downcast::<gtk::Label>() {
                    label.set_text(&row.percent);
                }
            }
            Column::Items => {
                if let Some(label) = cell.first_child().and_downcast::<gtk::Label>() {
                    let text = if row.kind == DiskUsageKind::File {
                        String::new()
                    } else {
                        ox_core::format::grouped(row.items)
                    };
                    label.set_text(&text);
                }
            }
        }
    }
}

/// A title-bar button showing `glyph`, named `name`.
fn caption_button(glyph: Icon, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&icons::image(glyph, CAPTION_GLYPH))
        .css_classes(["caption"])
        .focus_on_click(false)
        .tooltip_text(name)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

/// A glyph beside a label, for a command button.
fn labelled_glyph(glyph: Icon, label: &str) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&icons::image(glyph, 16));
    content.append(&gtk::Label::new(Some(label)));
    content
}

/// The row index of the list cell at `x`, `y` in `list`.
fn row_at(list: &gtk::Widget, x: f64, y: f64) -> Option<usize> {
    let mut widget = list.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(current) = widget {
        if let Some(index) = current.widget_name().strip_prefix(ROW_NAME) {
            return index.parse().ok();
        }
        if current == *list {
            return None;
        }
        widget = current.parent();
    }
    None
}

/// The first cell shown for the row `index` in `list`.
fn cell_of_row(list: &gtk::ColumnView, index: usize) -> Option<gtk::Widget> {
    let name = format!("{ROW_NAME}{index}");
    let mut pending: Vec<gtk::Widget> = vec![list.clone().upcast()];
    while let Some(widget) = pending.pop() {
        if widget.widget_name() == name {
            return Some(widget);
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            pending.push(current);
        }
    }
    None
}

/// `node` without its children, for the figures of the shown folder.
fn shallow_copy(node: &DiskUsageNode) -> DiskUsageNode {
    let mut copy = node.clone_without_children();
    copy.children = node
        .children
        .iter()
        .map(WithoutChildren::clone_without_children)
        .collect();
    copy
}

/// Copies of tree nodes without their contents.
trait WithoutChildren {
    fn clone_without_children(&self) -> DiskUsageNode;
}

impl WithoutChildren for DiskUsageNode {
    fn clone_without_children(&self) -> DiskUsageNode {
        DiskUsageNode {
            name: self.name.clone(),
            uri: self.uri.clone(),
            kind: self.kind,
            bytes: self.bytes,
            items: self.items,
            children: Vec::new(),
            partial: self.partial,
            pruned: self.pruned,
        }
    }
}

/// The breadcrumb of the folder at `path` below `root`: each folder's name
/// and path, the scanned one first.
fn crumbs_of(root: &DiskUsageNode, path: &[usize]) -> Vec<(String, Vec<usize>)> {
    let mut crumbs = vec![(root_name(root), Vec::new())];
    let mut node = root;
    for (depth, &index) in path.iter().enumerate() {
        let Some(child) = node.children.get(index) else {
            break;
        };
        crumbs.push((child.name.clone(), path[..=depth].to_vec()));
        node = child;
    }
    crumbs
}

/// The scanned folder's name: its file name, or its address for a drive's
/// root.
fn root_name(root: &DiskUsageNode) -> String {
    gio::File::for_uri(&root.uri)
        .basename()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name != "/")
        .unwrap_or_else(|| root.name.clone())
}

/// The child indexes from `root` to the item at `uri`.
fn path_to(root: &DiskUsageNode, uri: &str) -> Option<Vec<usize>> {
    if root.uri == uri {
        return Some(Vec::new());
    }
    let mut path = Vec::new();
    let mut node = root;
    loop {
        let (index, child) = node.children.iter().enumerate().find(|(_, child)| {
            !child.uri.is_empty()
                && (child.uri == uri || (child.is_folder() && uri.starts_with(&format!("{}/", child.uri))))
        })?;
        path.push(index);
        if child.uri == uri {
            return Some(path);
        }
        node = child;
    }
}

/// Removes the node at `path` below `root`, taking what it held off each
/// folder above it.
fn remove_at(root: &mut DiskUsageNode, path: &[usize]) {
    let Some((&last, parents)) = path.split_last() else {
        return;
    };
    // A folder counts itself and its contents; a file, or the smaller
    // files folded together, their own count.
    let Some((bytes, items)) = root
        .descendant(path)
        .map(|node| (node.bytes, node.items + u64::from(node.is_folder())))
    else {
        return;
    };
    let mut node = root;
    node.bytes = node.bytes.saturating_sub(bytes);
    node.items = node.items.saturating_sub(items);
    for &index in parents {
        node = &mut node.children[index];
        node.bytes = node.bytes.saturating_sub(bytes);
        node.items = node.items.saturating_sub(items);
    }
    node.children.remove(last);
}
