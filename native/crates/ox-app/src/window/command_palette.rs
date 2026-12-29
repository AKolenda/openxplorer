// SPDX-License-Identifier: AGPL-3.0-only
//! The command palette: one search field over the window's commands, the
//! recent folders, Quick access and typed paths, which Windows 11 File
//! Explorer does not have.
//!
//! Ctrl+Shift+P (one of the app's extra keys) and "…" > "Command palette…"
//! open it, while Settings' "Command palette" (`commandPalette`) is on;
//! Pure Windows mode turns it off, and F1 stays Windows' Help key. It
//! lies over the top of the window's content, 560 pixels wide at most and
//! 420 tall, on the menus' flyout surface.
//!
//! Typed words find, by the fuzzy matcher of [`matcher`]: every command
//! the window can run now, named and grouped as the keyboard shortcuts
//! window names them and with the same key ([`super::shortcuts_window`]),
//! the recent folders (SIDE-026) and the Quick access pins. With nothing
//! typed, it lists the recent folders and then the commands. Text that
//! starts as a path does (`/`, `~`, `smb://`, `sftp://`, `ftp://`,
//! `dav://`, `davs://`) lists the path itself and, as the address bar
//! completes it (NAV-030), the names in the folder typed, listed off the
//! main thread ([`super::address_completion`]).
//!
//! Up and Down move through the list, Tab completes a path, Enter runs
//! the command or goes to the location, Escape closes it, and focus goes
//! back where it was. It also closes when focus moves elsewhere.

mod matcher;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, pango};
use ox_core::location::typed_address;

use crate::folder_view::recent_locations::recent_folder_uris;
use crate::icons::Icon;

use super::address_completion::{completions, split_typed, CompletionListing};
use super::folder_pane::FolderView;
use super::shortcuts_window::{bindings, describe, key_labels, Group};
use super::window_action::WindowAction;
use super::BrowserWindow;

pub(super) use matcher::fuzzy_match;

/// The palette's widest, in pixels.
const WIDTH: i32 = 560;
/// The palette's tallest, in pixels.
const MAX_HEIGHT: i32 = 420;
/// The room kept between the palette and the content's edges.
const MARGIN: i32 = 8;
/// The most recent folders the palette offers.
const MAX_RECENT: usize = 20;
/// The most rows the palette lists for a query.
const MAX_ROWS: usize = 50;
/// The recent folders listed while nothing is typed.
const EMPTY_QUERY_RECENT: usize = 5;
/// How far below its score a name matched only by its detail (a folder's
/// path, a command's group) ranks.
const DETAIL_PENALTY: i32 = 40;
/// The starts of text the palette takes for a typed path.
const PATH_STARTS: [&str; 7] = ["/", "~", "smb://", "sftp://", "ftp://", "dav://", "davs://"];

thread_local! {
    /// Whether Settings keeps the command palette, as it last said.
    static ON: Cell<bool> = const { Cell::new(true) };
}

/// Whether Settings keeps the command palette.
pub(super) fn is_on() -> bool {
    ON.get()
}

/// Keeps the command palette, or not, as Settings says.
pub(super) fn set_on(on: bool) {
    ON.set(on);
}

/// What a row does when it is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// Runs the action of this detailed name, such as `win.new-tab` or
    /// `win.view::details`.
    Command(String),
    /// Opens this location in the active tab.
    Location(String),
    /// Goes to this typed path as the address bar goes to a pasted one:
    /// a folder opens, a file is shown in its folder.
    TypedPath(String),
}

/// What a row is, which orders rows that match equally well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    /// A typed path or one of its completions.
    Path,
    /// A folder visited lately.
    Recent,
    /// A folder pinned to Quick access.
    Pinned,
    /// A command of the window or the application.
    Command,
}

/// One thing the palette can offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) kind: Kind,
    /// What the row reads as, and what the query matches first.
    pub(super) title: String,
    /// What the row reads as after it, muted: a command's group, a
    /// folder's location.
    pub(super) detail: String,
    /// The command's key, as the keyboard shortcuts window writes it.
    pub(super) shortcut: Option<String>,
    pub(super) icon: Icon,
    pub(super) target: Target,
}

/// A candidate the query matched, with the letters of its title that did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ranked {
    pub(super) candidate: Candidate,
    pub(super) positions: Vec<usize>,
}

/// Whether `query` is a path being typed.
fn is_path_query(query: &str) -> bool {
    let query = query.trim_start();
    PATH_STARTS.iter().any(|start| {
        query
            .get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start))
    })
}

/// The candidates `query` matches, best first: by score, then the shorter
/// title, then the kind (recent folders, pins, commands), then the order
/// given. A candidate whose title does not match may match by its
/// detail, ranked lower. A location offered twice, as a recent folder and
/// a pin, is listed once. With nothing typed: the first recent folders,
/// then every command.
pub(super) fn rank(query: &str, candidates: &[Candidate]) -> Vec<Ranked> {
    let unmarked = |candidate: &Candidate| Ranked {
        candidate: candidate.clone(),
        positions: Vec::new(),
    };
    if query.trim().is_empty() {
        let recent = candidates
            .iter()
            .filter(|candidate| candidate.kind == Kind::Recent)
            .take(EMPTY_QUERY_RECENT);
        let commands = candidates
            .iter()
            .filter(|candidate| candidate.kind == Kind::Command);
        return recent.chain(commands).map(unmarked).collect();
    }
    let mut found: Vec<(i32, usize, Ranked)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            let (score, positions) = match fuzzy_match(query, &candidate.title) {
                Some(found) => (found.score, found.positions),
                None => (
                    fuzzy_match(query, &candidate.detail)?.score - DETAIL_PENALTY,
                    Vec::new(),
                ),
            };
            let ranked = Ranked {
                candidate: candidate.clone(),
                positions,
            };
            Some((score, index, ranked))
        })
        .collect();
    found.sort_by_key(|(score, index, ranked)| {
        (
            std::cmp::Reverse(*score),
            ranked.candidate.title.chars().count(),
            ranked.candidate.kind,
            *index,
        )
    });
    let mut rows: Vec<Ranked> = Vec::new();
    for (_, _, ranked) in found {
        let seen = rows
            .iter()
            .any(|kept| match (&kept.candidate.target, &ranked.candidate.target) {
                (Target::Location(a), Target::Location(b)) => ox_core::location::same_location(a, b),
                (a, b) => a == b,
            });
        if !seen {
            rows.push(ranked);
        }
        if rows.len() == MAX_ROWS {
            break;
        }
    }
    rows
}

/// `text` as Pango markup, with the characters at `positions` in bold.
fn highlighted(text: &str, positions: &[usize]) -> String {
    let mut markup = String::new();
    let mut bold = false;
    for (index, character) in text.chars().enumerate() {
        let marked = positions.contains(&index);
        if marked != bold {
            markup.push_str(if marked { "<b>" } else { "</b>" });
            bold = marked;
        }
        markup.push_str(&glib::markup_escape_text(&character.to_string()));
    }
    if bold {
        markup.push_str("</b>");
    }
    markup
}

/// The group and name of the command the action `name` runs, as the
/// keyboard shortcuts window names it, or, for a command without a key,
/// as its menu item does; `None` for an action the palette leaves out.
fn describe_command(name: &str) -> Option<(Group, String)> {
    if let Some(found) = describe(name) {
        return Some(found);
    }
    let (group, label) = match name {
        "win.invert-selection" => (
            Group::Selection,
            ox_core::i18n::gettext_static("Invert selection"),
        ),
        "win.select-matching" => (
            Group::Selection,
            ox_core::i18n::gettext_static("Select items matching…"),
        ),
        "win.expand-all-groups" => (Group::View, ox_core::i18n::gettext_static("Expand all groups")),
        "win.collapse-all-groups" => (Group::View, ox_core::i18n::gettext_static("Collapse all groups")),
        "win.choose-details" => (Group::View, ox_core::i18n::gettext_static("Choose details…")),
        "win.compact-density" => (Group::View, ox_core::i18n::gettext_static("Compact view")),
        "win.item-check-boxes" => (Group::View, ox_core::i18n::gettext_static("Item check boxes")),
        "win.file-name-extensions" => (Group::View, ox_core::i18n::gettext_static("File name extensions")),
        "win.calculate-folder-sizes" => (
            Group::View,
            ox_core::i18n::gettext_static("Calculate folder sizes"),
        ),
        "win.folder-options" => (Group::View, ox_core::i18n::gettext_static("Folder Options")),
        "win.pin-folder" => (
            Group::Navigation,
            ox_core::i18n::gettext_static("Pin to Quick access"),
        ),
        "win.copy-address" => (Group::Navigation, ox_core::i18n::gettext_static("Copy address")),
        "win.paste-address" => (Group::Navigation, ox_core::i18n::gettext_static("Paste and go")),
        "win.open-with" => (Group::Files, ox_core::i18n::gettext_static("Open with…")),
        "win.open-in-terminal" => (Group::Files, ox_core::i18n::gettext_static("Open in Terminal")),
        "win.share" => (Group::Files, ox_core::i18n::gettext_static("Share")),
        "win.create-shortcut" => (Group::Files, ox_core::i18n::gettext_static("Create shortcut")),
        "win.compress-to-zip" => (
            Group::Files,
            ox_core::i18n::gettext_static("Compress to ZIP file"),
        ),
        "win.extract-all" => (Group::Files, ox_core::i18n::gettext_static("Extract all…")),
        "win.compare-files" => (Group::Files, ox_core::i18n::gettext_static("Compare files")),
        "win.previous-versions" => (Group::Files, ox_core::i18n::gettext_static("Previous versions")),
        "win.save-search" => (Group::Search, ox_core::i18n::gettext_static("Save search")),
        "win.about" => (
            Group::TabsAndWindows,
            ox_core::i18n::gettext_static("About this build"),
        ),
        "win.license" => (
            Group::TabsAndWindows,
            ox_core::i18n::gettext_static("License & source"),
        ),
        "win.check-updates" => (
            Group::TabsAndWindows,
            ox_core::i18n::gettext_static("Check for updates"),
        ),
        "win.default-file-explorer" => (
            Group::TabsAndWindows,
            ox_core::i18n::gettext_static("Default file explorer"),
        ),
        _ => return None,
    };
    Some((group, label.to_owned()))
}

/// The detailed name that runs the catalogue's command `name`: a tab
/// number's target is a `u32`, which `name::<n>` would give as a string.
fn runnable(name: &str) -> String {
    match name.strip_prefix("win.show-tab-number::") {
        Some(number) => format!("win.show-tab-number(uint32 {number})"),
        None => name.to_owned(),
    }
}

/// The palette's widgets and what it lists.
#[derive(Debug)]
pub(super) struct CommandPalette {
    /// The surface, over the window's content.
    root: gtk::Box,
    /// The search field, which keeps the keyboard while the palette is
    /// open.
    entry: gtk::Entry,
    /// The rows' scroller.
    scroller: gtk::ScrolledWindow,
    /// The rows.
    list: gtk::ListBox,
    /// What the palette offers while it is open, but typed paths.
    candidates: RefCell<Vec<Candidate>>,
    /// What the rows show, in order.
    shown: RefCell<Vec<Ranked>>,
    /// The widget that had the keyboard before the palette opened.
    return_focus: glib::WeakRef<gtk::Widget>,
    /// The folder listed to complete a typed path.
    listing: CompletionListing,
}

/// The listing of the palette of `window`, for path completions.
fn palette_listing(window: &BrowserWindow) -> &CompletionListing {
    &window.command_palette().listing
}

impl CommandPalette {
    /// The palette's widgets, not yet shown.
    fn new() -> Self {
        let entry = gtk::Entry::builder()
            .placeholder_text(ox_core::i18n::gettext_static(
                "Type a command, folder path, or recent location…",
            ))
            .hexpand(true)
            .css_classes(["palette-entry"])
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
            "Command palette",
        ))]);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .activate_on_single_click(true)
            .can_focus(false)
            .css_classes(["palette-list"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
            "Results",
        ))]);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(MAX_HEIGHT - 60)
            .child(&list)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["command-palette"])
            .visible(false)
            .build();
        root.append(&entry);
        root.append(&scroller);
        Self {
            root,
            entry,
            scroller,
            list,
            candidates: RefCell::default(),
            shown: RefCell::default(),
            return_focus: glib::WeakRef::new(),
            listing: CompletionListing::default(),
        }
    }

    /// Whether the palette is open.
    pub(super) fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    /// The search field, for tests.
    #[cfg(test)]
    pub(super) fn entry(&self) -> &gtk::Entry {
        &self.entry
    }

    /// What the rows show, in order, for tests.
    #[cfg(test)]
    pub(super) fn shown(&self) -> Vec<Ranked> {
        self.shown.borrow().clone()
    }

    /// The selected row's index.
    pub(super) fn selected(&self) -> Option<usize> {
        let row = self.list.selected_row()?;
        usize::try_from(row.index()).ok()
    }

    /// Lists `rows` and selects the first.
    fn show_rows(&self, rows: Vec<Ranked>) {
        self.list.remove_all();
        for ranked in &rows {
            self.list.append(&palette_row(ranked));
        }
        self.shown.replace(rows);
        self.select(0);
    }

    /// Selects the row at `index`, scrolled into view.
    fn select(&self, index: usize) {
        let Some(row) = i32::try_from(index)
            .ok()
            .and_then(|index| self.list.row_at_index(index))
        else {
            return;
        };
        self.list.select_row(Some(&row));
        let adjustment = self.scroller.vadjustment();
        if let Some(bounds) = row.compute_bounds(&self.list) {
            let top = f64::from(bounds.y());
            adjustment.clamp_page(top, top + f64::from(bounds.height()));
        } else if index == 0 {
            adjustment.set_value(0.0);
        }
    }

    /// Moves the selection by `steps` rows, stopping at either end.
    fn move_selection(&self, steps: isize) {
        let count = self.shown.borrow().len();
        if count == 0 {
            return;
        }
        let current = self.selected().unwrap_or(0);
        let wanted = current.saturating_add_signed(steps).min(count - 1);
        self.select(wanted);
    }
}

/// The row of `ranked`: its glyph, its title with the matched letters in
/// bold, its detail muted, and its key at the right.
fn palette_row(ranked: &Ranked) -> gtk::ListBoxRow {
    let candidate = &ranked.candidate;
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.append(&crate::icons::image(candidate.icon, 16));
    let title = gtk::Label::builder()
        .use_markup(true)
        .label(highlighted(&candidate.title, &ranked.positions))
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(["palette-title"])
        .build();
    line.append(&title);
    let detail = gtk::Label::builder()
        .label(&candidate.detail)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::Middle)
        .css_classes(["palette-detail"])
        .build();
    line.append(&detail);
    let mut spoken = vec![candidate.title.clone(), candidate.detail.clone()];
    if let Some(keys) = &candidate.shortcut {
        let pill = gtk::Label::builder()
            .label(keys)
            .valign(gtk::Align::Center)
            .css_classes(["palette-shortcut"])
            .build();
        line.append(&pill);
        spoken.push(keys.clone());
    }
    let row = gtk::ListBoxRow::builder()
        .child(&line)
        .focusable(false)
        .css_classes(["palette-row"])
        .build();
    spoken.retain(|part| !part.is_empty());
    row.update_property(&[gtk::accessible::Property::Label(&spoken.join(", "))]);
    row
}

impl BrowserWindow {
    /// The window's command palette, made and put over the content the
    /// first time it is asked for.
    pub(super) fn command_palette(&self) -> &CommandPalette {
        let imp = self.imp();
        if let Some(palette) = imp.command_palette.get() {
            return palette;
        }
        let palette = CommandPalette::new();
        self.connect_palette(&palette);
        imp.command_palette.get_or_init(|| palette)
    }

    /// The window's command palette, if it was made, for tests.
    #[cfg(test)]
    pub(super) fn made_command_palette(&self) -> Option<&CommandPalette> {
        self.imp().command_palette.get()
    }

    /// Puts `palette` over the window's content, at the top, and connects
    /// its field, keys and rows.
    fn connect_palette(&self, palette: &CommandPalette) {
        if let Some(overlay) = self.dialog_layer().parent().and_downcast::<gtk::Overlay>() {
            overlay.add_overlay(&palette.root);
            let root = palette.root.clone();
            overlay.connect_get_child_position(move |overlay, child| {
                (child == root.upcast_ref::<gtk::Widget>()).then(|| palette_area(overlay, &root))
            });
        }
        palette.entry.connect_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.refresh_command_palette()
        ));
        palette.entry.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.run_palette_row(window.command_palette().selected())
        ));
        palette.list.connect_row_activated(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, row| window.run_palette_row(usize::try_from(row.index()).ok())
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| window.palette_key(key, modifiers)
        ));
        palette.entry.add_controller(keys);
        // Focus that moves elsewhere, by a click or from another part of
        // the app, closes it, leaving the keyboard there.
        self.connect_focus_widget_notify(|window| {
            let Some(palette) = window.imp().command_palette.get() else {
                return;
            };
            let inside = GtkWindowExt::focus(window).is_some_and(|focus| focus.is_ancestor(&palette.root));
            if palette.is_open() && !inside {
                window.close_command_palette(false);
            }
        });
    }

    /// Ctrl+Shift+P and "…" > "Command palette…": opens the palette, with
    /// nothing typed, while Settings keeps it.
    pub(super) fn open_command_palette(&self) {
        if !self.context().settings_data().preferences.command_palette {
            return;
        }
        let palette = self.command_palette();
        if !palette.is_open() {
            let focus = GtkWindowExt::focus(self);
            palette.return_focus.set(focus.as_ref());
            palette.candidates.replace(self.palette_candidates());
            palette.root.set_visible(true);
            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = window)]
                self,
                async move {
                    let folders = recent_folder_uris().await;
                    window.offer_recent_folders(folders);
                }
            ));
        }
        if palette.entry.text().is_empty() {
            self.refresh_command_palette();
        } else {
            palette.entry.set_text("");
        }
        palette.entry.grab_focus();
    }

    /// Closes the palette; the keyboard goes back where it was before
    /// when `restore_focus`.
    pub(super) fn close_command_palette(&self, restore_focus: bool) {
        let Some(palette) = self.imp().command_palette.get() else {
            return;
        };
        if !palette.is_open() {
            return;
        }
        palette.root.set_visible(false);
        palette.listing.forget();
        palette.candidates.replace(Vec::new());
        if restore_focus {
            match palette.return_focus.upgrade() {
                Some(widget) if widget.is_mapped() => {
                    widget.grab_focus();
                }
                _ => self.folder_pane().focus_view(),
            }
        }
        palette.return_focus.set(None);
    }

    /// Lists what the typed text finds.
    fn refresh_command_palette(&self) {
        let palette = self.command_palette();
        if !palette.is_open() {
            return;
        }
        let query = palette.entry.text();
        let rows = if is_path_query(&query) {
            self.path_rows(&query)
        } else {
            palette.listing.forget();
            rank(&query, &palette.candidates.borrow())
        };
        palette.show_rows(rows);
    }

    /// The rows of the path `typed`: the path itself, then the names in
    /// its folder that complete it, once that folder is listed.
    fn path_rows(&self, typed: &str) -> Vec<Ranked> {
        let typed = typed.trim();
        let mut rows = vec![Ranked {
            candidate: Candidate {
                kind: Kind::Path,
                title: typed.to_owned(),
                detail: ox_core::i18n::gettext("Go to this location"),
                shortcut: None,
                icon: Icon::Folder,
                target: Target::TypedPath(typed.to_owned()),
            },
            positions: Vec::new(),
        }];
        let split = split_typed(typed);
        let folder = split.and_then(|(base, _)| {
            let expanded = typed_address(base, ox_core::location::environment_variable);
            self.resolve_address(&expanded).ok()
        });
        let (Some((base, prefix)), Some(folder)) = (split, folder) else {
            return rows;
        };
        let names = CompletionListing::names_or_list(self, &folder, palette_listing, |window| {
            window.refresh_command_palette();
        });
        let Some(names) = names else {
            return rows;
        };
        let marked: Vec<usize> = (0..prefix.chars().count())
            .map(|at| base.chars().count() + at)
            .collect();
        for completion in completions(base, prefix, &names) {
            let is_folder = completion.ends_with(['/', '\\']);
            let (detail, icon) = if is_folder {
                (ox_core::i18n::gettext("Folder"), Icon::Folder)
            } else {
                (ox_core::i18n::gettext("File"), Icon::Document)
            };
            rows.push(Ranked {
                candidate: Candidate {
                    kind: Kind::Path,
                    title: completion.clone(),
                    detail,
                    shortcut: None,
                    icon,
                    target: Target::TypedPath(completion),
                },
                positions: marked.clone(),
            });
        }
        rows
    }

    /// What the palette offers besides typed paths and the recent folders:
    /// the Quick access pins and the commands, in that order.
    fn palette_candidates(&self) -> Vec<Candidate> {
        let mut candidates: Vec<Candidate> = self
            .places()
            .quick_access
            .into_iter()
            .map(|place| self.location_candidate(Kind::Pinned, place.label, place.uri, Icon::Pin))
            .collect();
        candidates.extend(self.command_candidates());
        candidates
    }

    /// The row that opens the folder at `uri`.
    fn location_candidate(&self, kind: Kind, title: String, uri: String, icon: Icon) -> Candidate {
        Candidate {
            kind,
            title,
            detail: self.imp().locations.borrow().display_location(&uri),
            shortcut: None,
            icon,
            target: Target::Location(uri),
        }
    }

    /// Offers the recent `folders`, read off the main thread since the
    /// palette opened, before everything else. A row the user already went
    /// to stays selected.
    fn offer_recent_folders(&self, folders: Vec<String>) {
        let palette = self.command_palette();
        if !palette.is_open() || folders.is_empty() {
            return;
        }
        let recent: Vec<Candidate> = folders
            .into_iter()
            .take(MAX_RECENT)
            .map(|uri| {
                let title = self.imp().locations.borrow().title_for(&uri);
                self.location_candidate(Kind::Recent, title, uri, Icon::Clock)
            })
            .collect();
        {
            let mut candidates = palette.candidates.borrow_mut();
            candidates.retain(|candidate| candidate.kind != Kind::Recent);
            candidates.splice(0..0, recent);
        }
        let query = palette.entry.text();
        if is_path_query(&query) {
            return;
        }
        let selected = palette.selected().filter(|index| *index > 0 || !query.is_empty());
        let kept = selected.and_then(|index| palette.shown.borrow().get(index).cloned());
        self.refresh_command_palette();
        let index = kept.and_then(|kept| {
            let shown = palette.shown.borrow();
            shown.iter().position(|row| row.candidate == kept.candidate)
        });
        if let Some(index) = index {
            palette.select(index);
        }
    }

    /// The commands the window and the application can run now, by group
    /// and then name, each with its first key.
    fn command_candidates(&self) -> Vec<Candidate> {
        let Some(app) = self.application() else {
            return Vec::new();
        };
        let mut keys: HashMap<String, Vec<String>> = HashMap::new();
        for (name, trigger) in bindings(&app) {
            keys.entry(name).or_default().push(trigger);
        }
        let mut names: Vec<String> = Vec::new();
        let groups: [(&str, &gio::ActionGroup); 2] = [("win", self.upcast_ref()), ("app", app.upcast_ref())];
        for (prefix, group) in groups {
            for action in group.list_actions() {
                if !group.is_action_enabled(&action) {
                    continue;
                }
                if group.action_parameter_type(&action).is_none() {
                    names.push(format!("{prefix}.{action}"));
                } else if prefix == "win" && action == WindowAction::View.name() {
                    names.extend(
                        FolderView::NAMED
                            .iter()
                            .map(|view| format!("win.view::{}", view.as_str())),
                    );
                } else if prefix == "win" && action == WindowAction::ShowTabNumber.name() {
                    // Go to tab 1 to 9, as far as there are tabs, and Go to
                    // the last tab (0), as the keyboard shortcuts window
                    // names them.
                    let tabs = u32::try_from(self.tab_count()).unwrap_or(u32::MAX).min(9);
                    names.extend(
                        (1..=tabs)
                            .chain([0])
                            .map(|number| format!("win.show-tab-number::{number}")),
                    );
                }
            }
        }
        let own = WindowAction::CommandPalette.detailed_name();
        let mut found: Vec<(Group, Candidate)> = Vec::new();
        for name in names.into_iter().filter(|name| *name != own) {
            let Some((group, label)) = describe_command(&name) else {
                continue;
            };
            if found.iter().any(|(_, kept)| kept.title == label) {
                continue;
            }
            let shortcut = keys
                .get(&name)
                .and_then(|triggers| key_labels(triggers.iter().map(String::as_str)).into_iter().next());
            found.push((
                group,
                Candidate {
                    kind: Kind::Command,
                    title: label,
                    detail: group.label().to_owned(),
                    shortcut,
                    icon: Icon::ChevronRight16,
                    target: Target::Command(runnable(&name)),
                },
            ));
        }
        found.sort_by(|(a, first), (b, second)| (a, &first.title).cmp(&(b, &second.title)));
        found.into_iter().map(|(_, candidate)| candidate).collect()
    }

    /// Runs the row at `index`: closes the palette, gives the keyboard
    /// back, then runs the command or goes to the location.
    fn run_palette_row(&self, index: Option<usize>) {
        let palette = self.command_palette();
        let target = index.and_then(|index| {
            palette
                .shown
                .borrow()
                .get(index)
                .map(|row| row.candidate.target.clone())
        });
        let Some(target) = target else {
            return;
        };
        self.close_command_palette(true);
        match target {
            Target::Command(name) => {
                let Ok((action, value)) = gio::Action::parse_detailed_name(&name) else {
                    return;
                };
                // An action that went away meanwhile has nothing to run.
                let _ = WidgetExt::activate_action(self, &action, value.as_ref());
            }
            Target::Location(uri) => self.navigate_or_report(&uri),
            Target::TypedPath(text) => self.go_to_pasted_address(&text),
        }
    }

    /// The palette's own keys in its field: Up, Down, Page Up and Page
    /// Down move through the rows, Tab completes a path, Escape closes.
    fn palette_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let palette = self.command_palette();
        let page = 8;
        let held = modifiers & gtk::accelerator_get_default_mod_mask();
        match key {
            gdk::Key::Escape => self.close_command_palette(true),
            gdk::Key::Up | gdk::Key::KP_Up => palette.move_selection(-1),
            gdk::Key::Down | gdk::Key::KP_Down => palette.move_selection(1),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => palette.move_selection(-page),
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => palette.move_selection(page),
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab | gdk::Key::KP_Tab if held.is_empty() => {
                let completion = palette.selected().and_then(|index| {
                    let shown = palette.shown.borrow();
                    let row = shown.get(index)?;
                    (row.candidate.kind == Kind::Path).then(|| row.candidate.title.clone())
                });
                if let Some(text) = completion {
                    palette.entry.set_text(&text);
                    palette.entry.set_position(-1);
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }
}

/// Where the palette goes over `overlay`: at the top, centred, at most
/// [`WIDTH`] wide and [`MAX_HEIGHT`] tall, inside the content's edges.
fn palette_area(overlay: &gtk::Overlay, root: &gtk::Box) -> gdk::Rectangle {
    let room_width = (overlay.width() - 2 * MARGIN).max(1);
    let room_height = (overlay.height() - 2 * MARGIN).max(1);
    let minimum = root.measure(gtk::Orientation::Horizontal, -1).0;
    let width = WIDTH.min(room_width).max(minimum);
    let natural = root.measure(gtk::Orientation::Vertical, width).1;
    let height = natural.min(MAX_HEIGHT).min(room_height);
    // Never left of the content, should its least width be wider.
    let x = ((overlay.width() - width) / 2).max(0);
    gdk::Rectangle::new(x, MARGIN, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command candidate named `title`.
    fn command(title: &str, name: &str) -> Candidate {
        Candidate {
            kind: Kind::Command,
            title: title.to_owned(),
            detail: "View".to_owned(),
            shortcut: None,
            icon: Icon::ChevronRight16,
            target: Target::Command(name.to_owned()),
        }
    }

    /// A location candidate of `kind`.
    fn location(kind: Kind, title: &str, uri: &str) -> Candidate {
        Candidate {
            kind,
            title: title.to_owned(),
            detail: uri.trim_start_matches("file://").to_owned(),
            shortcut: None,
            icon: Icon::Folder,
            target: Target::Location(uri.to_owned()),
        }
    }

    /// The titles of the rows `query` finds in `candidates`.
    fn titles(query: &str, candidates: &[Candidate]) -> Vec<String> {
        rank(query, candidates)
            .into_iter()
            .map(|ranked| ranked.candidate.title)
            .collect()
    }

    #[test]
    fn paths_are_told_by_how_they_start() {
        for path in [
            "/",
            "/home/demo",
            "~",
            "~/Documents",
            " smb://nas/share",
            "SFTP://host/",
            "ftp://h",
            "dav://h",
            "davs://h",
        ] {
            assert!(is_path_query(path), "{path}");
        }
        for text in ["", "new tab", "Documents", "smb", "http://example.com"] {
            assert!(!is_path_query(text), "{text}");
        }
    }

    #[test]
    fn the_best_match_comes_first_then_the_shorter_and_the_kind() {
        let candidates = [
            command("Show hidden files", "win.hidden"),
            command("Refresh", "win.refresh"),
            location(Kind::Pinned, "Shared", "file:///home/demo/Shared"),
            location(Kind::Recent, "Shell scripts", "file:///home/demo/Shell%20scripts"),
            command("Next tab", "win.next-tab"),
            command("New tab", "win.new-tab"),
        ];
        assert_eq!(titles("nt", &candidates), ["New tab", "Next tab"]);
        // A tie goes to the shorter title, then to recent folders before
        // pins and pins before commands.
        assert_eq!(
            titles("sh", &candidates),
            ["Shared", "Shell scripts", "Show hidden files", "Refresh"]
        );
        let found = rank("nt", &candidates);
        assert_eq!(found[0].positions, [0, 4]);
        assert_eq!(
            found[0].candidate.target,
            Target::Command("win.new-tab".to_owned())
        );
        assert!(titles("zzz", &candidates).is_empty());
    }

    #[test]
    fn a_location_matches_by_its_path_below_any_title_match() {
        let candidates = [
            location(Kind::Recent, "Invoices", "file:///home/demo/Work/Invoices"),
            command("Wrap", "win.wrap"),
        ];
        assert_eq!(titles("work", &candidates), ["Invoices"]);
        assert_eq!(titles("wr", &candidates), ["Wrap", "Invoices"]);
        assert!(rank("work", &candidates)[0].positions.is_empty());
    }

    #[test]
    fn a_folder_both_recent_and_pinned_is_listed_once() {
        let candidates = [
            location(Kind::Recent, "Plans", "file:///home/demo/Plans"),
            location(Kind::Pinned, "Plans", "file:///home/demo/Plans/"),
        ];
        let found = rank("plans", &candidates);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].candidate.kind, Kind::Recent);
    }

    #[test]
    fn nothing_typed_lists_the_first_recent_folders_then_the_commands() {
        let mut candidates: Vec<Candidate> = (0..8)
            .map(|index| {
                location(
                    Kind::Recent,
                    &format!("Folder {index}"),
                    &format!("file:///home/demo/Folder%20{index}"),
                )
            })
            .collect();
        candidates.push(location(Kind::Pinned, "Pinned", "file:///home/demo/Pinned"));
        candidates.push(command("New tab", "win.new-tab"));
        candidates.push(command("Refresh", "win.refresh"));
        assert_eq!(
            titles("  ", &candidates),
            ["Folder 0", "Folder 1", "Folder 2", "Folder 3", "Folder 4", "New tab", "Refresh"]
        );
    }

    #[test]
    fn at_most_fifty_rows_are_listed() {
        let candidates: Vec<Candidate> = (0..80)
            .map(|index| command(&format!("Command {index}"), &format!("win.command-{index}")))
            .collect();
        assert_eq!(rank("cmd", &candidates).len(), MAX_ROWS);
    }

    #[test]
    fn matched_letters_are_bold_and_the_rest_escaped() {
        assert_eq!(highlighted("New tab", &[0, 4]), "<b>N</b>ew <b>t</b>ab");
        assert_eq!(highlighted("A&B", &[0, 1, 2]), "<b>A&amp;B</b>");
        assert_eq!(highlighted("<x>", &[]), "&lt;x&gt;");
    }

    #[test]
    fn commands_without_a_key_are_named_as_their_menu_items() {
        assert_eq!(
            describe_command("win.new-tab"),
            Some((Group::TabsAndWindows, "New tab".to_owned()))
        );
        assert_eq!(
            describe_command("win.folder-options"),
            Some((Group::View, "Folder Options".to_owned()))
        );
        assert_eq!(describe_command("win.close-window"), None);
        assert_eq!(
            runnable("win.show-tab-number::2"),
            "win.show-tab-number(uint32 2)"
        );
        assert_eq!(runnable("win.view::details"), "win.view::details");
        let (action, target) =
            gio::Action::parse_detailed_name(&runnable("win.show-tab-number::2")).expect("a detailed name");
        assert_eq!(action, "win.show-tab-number");
        assert_eq!(target.and_then(|target| target.get::<u32>()), Some(2));
    }
}
