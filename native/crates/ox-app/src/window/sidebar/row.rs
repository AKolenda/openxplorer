// SPDX-License-Identifier: AGPL-3.0-only
//! One sidebar row as a widget: the `.side-entry` button of `renderSidebar`
//! in `v2.0.0:desktop/ui/app.js`, styled by `.side-entry` in `style.css`.
//!
//! A row is an expander chevron (This PC, Network), a 16-pixel icon, the
//! name (with a capacity bar under a drive's, when Settings asks for one)
//! and, on Quick access rows, the
//! pin. The accent bar of the selected
//! row (`.side-entry.selected:before`) is an overlay at the row's left
//! edge, outside the padding, as the web page positions it.

use gtk::prelude::*;

use crate::icons::{self, Art, ArtImage, Icon};
use crate::window::landing;
use crate::window::place_menus::{removal_action, PlaceMenu};
use crate::window::widget_tree::descendants;
use crate::window::window_action::WindowAction;

use super::super::saved_search::saved_search_target;
use super::entries::{EjectButton, ExpanderKind, RowExpander, RowLevel, RowTarget, Section, SidebarEntry};

/// Glyphs and art are 16 pixels, as Windows 11's navigation pane icons
/// (owner decision 2026-11-06; the web's were 18 and 19).
const GLYPH_SIZE: i32 = 16;
const ART_SIZE: i32 = 16;

/// The expander chevron of This PC and Network (`icon('down')` at 9px).
const EXPANDER_SIZE: i32 = 9;

/// How much further in each level of the tree sits, in pixels.
const LEVEL_STEP: i32 = 16;

/// The class of the chevron of This PC and Network.
const CHEVRON_CLASS: &str = "side-expander";

/// The square of a Quick access row's pin: 14 pixels, so the app's own
/// pin inks 10 pixels, as Windows 11's does (measured at 1x).
const PIN_SIZE: i32 = 14;

/// The eject glyph of a removable drive's row.
const EJECT_SIZE: i32 = 14;

/// The class of the dashed drop tail of an empty Quick access.
const PIN_DROP_TAIL_CLASS: &str = "quick-drop-tail";

/// A row's icon at its size, with the class the skin spaces it by: the
/// automatic size for `chosen_size` 0, else the size chosen in pixels
/// (SIDE-012).
fn row_icon(icon: Art, chosen_size: u32) -> ArtImage {
    let (size, class) = match icon {
        Art::Glyph(_) | Art::TintedGlyph(..) | Art::RemovableDrive(_) | Art::SystemDrive => {
            (GLYPH_SIZE, "side-glyph")
        }
        Art::Folder
        | Art::StandardFolder(_)
        | Art::ZipFolder
        | Art::ZipDocument
        | Art::File(_)
        | Art::Network(_) => (ART_SIZE, "side-art"),
    };
    let size = i32::try_from(chosen_size)
        .ok()
        .filter(|chosen| *chosen > 0)
        .unwrap_or(size);
    let image = ArtImage::new(icon, size);
    image.add_css_class(class);
    image
}

/// The tooltip `row` shows now: as in Windows 11's navigation pane,
/// only while its name is cut short with an ellipsis, and then the full
/// name; `None` while the whole name shows.
pub(in crate::window) fn shown_tooltip(row: &gtk::ListBoxRow) -> Option<String> {
    let name = descendants::<gtk::Label>(row)
        .into_iter()
        .find(|label| label.has_css_class("name"))?;
    name.layout().is_ellipsized().then(|| name.text().to_string())
}

/// Shows `row`'s tooltip only while its name is cut short.
fn tooltip_when_cut_short(row: &gtk::ListBoxRow) {
    row.connect_query_tooltip(|row, _, _, _, tooltip| match shown_tooltip(row) {
        Some(text) => {
            tooltip.set_text(Some(&text));
            true
        }
        None => false,
    });
}

fn name_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["name"])
        .build()
}

/// How every row is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowLook {
    /// The icon size in pixels, 0 for automatic (SIDE-012).
    pub icon_size: u32,
    /// Mounted drives show a capacity bar (SIDE-018); off, as Windows 11's
    /// navigation pane draws them (SIDE-034).
    pub capacity_bars: bool,
}

/// The location whose capacity the row of `entry` shows, drawn as `look`
/// says: a mounted drive's or share's.
pub(super) fn measured_location(entry: &SidebarEntry, look: RowLook) -> Option<&str> {
    if !look.capacity_bars {
        return None;
    }
    // 已连接的网络共享与 fstab 挂载在有容量信息时同样显示容量条，GIO 无法测出空间时会静默跳过。
    match &entry.menu {
        Some(PlaceMenu::Drive { uri, .. }) => Some(uri),
        Some(PlaceMenu::Network(location))
            if location.is_connected || location.kind == ox_core::places::NetworkKind::Mount =>
        {
            Some(&location.uri)
        }
        _ => None,
    }
}

/// The name of `entry`, with room for the bar of [`show_capacity`] when it
/// is `measured`.
fn name_and_capacity(entry: &SidebarEntry, measured: bool) -> gtk::Widget {
    let name = name_label(&entry.label);
    if !measured {
        return name.upcast();
    }
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    texts.append(&name);
    texts.upcast()
}

/// Shows how full the drive of `row` is as a thin bar under its name, as
/// Dolphin's Places panel shows (SIDE-018), or no bar when its `capacity`
/// is not known; the bar turns red when the drive is nearly full. Windows'
/// navigation pane shows no tooltip; screen readers hear how full it is.
pub(super) fn show_capacity(row: &gtk::ListBoxRow, capacity: Option<landing::Capacity>) {
    let texts = descendants::<gtk::Label>(row)
        .into_iter()
        .find(|label| label.has_css_class("name"))
        .and_then(|name| name.parent())
        .and_downcast::<gtk::Box>();
    let Some(texts) = texts else {
        return;
    };
    let shown = texts.last_child().and_downcast::<gtk::ProgressBar>();
    let Some(capacity) = capacity else {
        if let Some(bar) = shown {
            texts.remove(&bar);
        }
        return;
    };
    let new = landing::capacity_bar(capacity);
    let bar = if let Some(bar) = shown {
        bar.set_fraction(new.fraction());
        bar.set_css_classes(
            &new.css_classes()
                .iter()
                .map(gtk::glib::GString::as_str)
                .collect::<Vec<_>>(),
        );
        bar
    } else {
        texts.append(&new);
        new
    };
    bar.update_property(&[gtk::accessible::Property::Description(&capacity.text())]);
}

/// The chevron, icon, name and pin of `entry`, drawn as `look` says, and
/// the chevron as `collapsed` says.
fn row_content(entry: &SidebarEntry, look: RowLook, collapsed: bool) -> gtk::Box {
    // The gaps are CSS margins on the parts (see `.side-entry` in
    // resources/skin/sidebar.css), so no box spacing.
    let content = gtk::Box::builder().css_classes(["side-entry"]).build();
    // Each level past the second sits one 16-pixel step further in, as
    // Windows' tree indents its folders; the CSS places the first two.
    if let RowLevel::Nested(depth) = entry.level {
        content.set_margin_start(i32::from(depth.saturating_sub(2)) * LEVEL_STEP);
    }
    if entry.level == RowLevel::Group {
        if let Some(chevron) = section_chevron(entry.section, !collapsed) {
            content.append(&chevron);
        }
    }
    if let Some(expander) = &entry.expander {
        content.append(&row_chevron(expander, &entry.label));
    }
    let icon = row_icon(entry.icon, look.icon_size);
    if matches!(entry.icon, Art::Network(_)) {
        // The network pipe says what it means to screen readers; Windows
        // shows no tooltip on the pane's glyphs.
        icon.update_property(&[gtk::accessible::Property::Description(&ox_core::i18n::gettext(
            "Network share",
        ))]);
    }
    content.append(&icon);
    content.append(&name_and_capacity(
        entry,
        measured_location(entry, look).is_some(),
    ));
    if entry.pinned {
        let pin = icons::image(Icon::PinFilled, PIN_SIZE);
        pin.add_css_class("pin");
        content.append(&pin);
    }
    // Network controls follow “Show more items in the navigation pane”.
    if let Some(eject) = entry
        .eject
        .as_ref()
        .filter(|_| look.capacity_bars || !matches!(entry.menu, Some(PlaceMenu::Network(_))))
    {
        content.append(&eject_button(eject));
    }
    content
}

/// The eject button of a removable drive: runs Eject, or Disconnect for a
/// drive that can only be unmounted.
fn eject_button(eject: &EjectButton) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&icons::image(Icon::ArrowEject, EJECT_SIZE))
        .tooltip_text(eject.label)
        .valign(gtk::Align::Center)
        .css_classes(["side-eject"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(eject.label)]);
    removal_action(eject.removal).assign_with_target_to(&button, &eject.uri.to_variant());
    button
}

/// The chevron of This PC or Network, `expanded` or collapsed: a button
/// of its own that collapses and expands the section, as in Windows
/// Explorer's navigation pane, with its own highlight; clicking the name
/// still opens the place (SIDE-033). It takes no focus: Left and Right on
/// the row collapse and expand the section from the keyboard
/// (`collapsing.rs`).
fn section_chevron(section: Section, expanded: bool) -> Option<gtk::Button> {
    let (key, name) = section.hiding()?;
    let button = gtk::Button::builder()
        .css_classes([CHEVRON_CLASS])
        .valign(gtk::Align::Center)
        .focus_on_click(false)
        .can_focus(false)
        .build();
    WindowAction::ToggleSidebarSection.assign_with_target_to(&button, &key.to_variant());
    draw_chevron(&button, name, expanded);
    Some(button)
}

/// The chevron of a row that expands on its own, such as a computer
/// under Network, called `name`: it expands the row to its shares or
/// collapses it, as in Windows 11's navigation pane, and takes no focus
/// (Right and Left on the row do the same).
fn row_chevron(expander: &RowExpander, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .css_classes([CHEVRON_CLASS])
        .valign(gtk::Align::Center)
        .focus_on_click(false)
        .can_focus(false)
        .build();
    let action = match expander.kind {
        ExpanderKind::Computer => WindowAction::ToggleComputer,
        ExpanderKind::Folder => WindowAction::ToggleFolder,
    };
    action.assign_with_target_to(&button, &expander.uri.to_variant());
    draw_chevron(&button, name, expander.expanded);
    button
}

/// Points `chevron` down while the row or section `name` is `expanded` and
/// right while it is collapsed, and names what a click on it does.
fn draw_chevron(chevron: &gtk::Button, name: &str, expanded: bool) {
    let (glyph, label) = if expanded {
        (
            Icon::ChevronDown16,
            ox_core::i18n::format_message("Collapse {section}", &[("section", name)]),
        )
    } else {
        (
            Icon::ChevronRight16,
            ox_core::i18n::format_message("Expand {section}", &[("section", name)]),
        )
    };
    chevron.set_child(Some(&icons::image(glyph, EXPANDER_SIZE)));
    // Windows' chevrons show no tooltip; screen readers hear the label.
    chevron.update_property(&[gtk::accessible::Property::Label(&label)]);
}

/// Shows `row`, which expands `name`, a section or what the row stands
/// for, expanded or collapsed: its chevron, and the state screen readers
/// announce.
pub(super) fn show_expanded(row: &gtk::ListBoxRow, name: &str, expanded: bool) {
    let chevron = descendants::<gtk::Button>(row)
        .into_iter()
        .find(|button| button.has_css_class(CHEVRON_CLASS));
    if let Some(chevron) = chevron {
        draw_chevron(&chevron, name, expanded);
    }
    row.update_state(&[gtk::accessible::State::Expanded(Some(expanded))]);
}

/// Whether `widget` is a row's chevron or inside one.
pub(super) fn is_on_chevron(widget: &gtk::Widget) -> bool {
    std::iter::successors(Some(widget.clone()), WidgetExt::parent)
        .take_while(|widget| !widget.is::<gtk::ListBoxRow>())
        .any(|widget| widget.has_css_class(CHEVRON_CLASS))
}

/// The accent bar that marks the selected row.
fn selection_bar() -> gtk::Box {
    gtk::Box::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .can_target(false)
        .css_classes(["pill"])
        .build()
}

/// The CSS classes that place a row: a group head, indented inside a
/// group, or one of the pinned folders.
fn placement_classes(entry: &SidebarEntry) -> Vec<&'static str> {
    let mut classes = Vec::new();
    match entry.level {
        RowLevel::Place => {}
        RowLevel::Group => classes.push("group"),
        RowLevel::Child => classes.push("indent"),
        RowLevel::Grandchild | RowLevel::Nested(_) => classes.push("indent2"),
    }
    if entry.expander.is_some() {
        classes.push("expandable");
    }
    if entry.section == Section::QuickAccess {
        classes.push("quick-access");
    }
    classes
}

/// The row for `entry`, which runs `win.go-to` or `win.mount-volume`,
/// drawn for its section `collapsed` or expanded: a head shows it, and
/// the rows inside a collapsed section are hidden (SIDE-033).
pub(super) fn sidebar_row(entry: &SidebarEntry, look: RowLook, collapsed: bool) -> gtk::ListBoxRow {
    let overlay = gtk::Overlay::builder()
        .child(&row_content(entry, look, collapsed))
        .build();
    overlay.add_overlay(&selection_bar());
    let row = gtk::ListBoxRow::builder()
        .child(&overlay)
        .has_tooltip(true)
        .css_classes(placement_classes(entry))
        .accessible_role(gtk::AccessibleRole::TreeItem)
        .build();
    tooltip_when_cut_short(&row);
    // The visible label names the row; the address is its description.
    // GTK 4.16 and later send the level to screen readers; 4.14 does not.
    let level = match entry.level {
        RowLevel::Place | RowLevel::Group => 1,
        RowLevel::Child => 2,
        RowLevel::Grandchild => 3,
        RowLevel::Nested(depth) => i32::from(depth) + 1,
    };
    row.update_property(&[
        gtk::accessible::Property::Label(&entry.label),
        gtk::accessible::Property::Description(&entry.tooltip),
        gtk::accessible::Property::Level(level),
    ]);
    match entry.level {
        RowLevel::Place => {}
        RowLevel::Group => row.update_state(&[gtk::accessible::State::Expanded(Some(!collapsed))]),
        RowLevel::Child | RowLevel::Grandchild | RowLevel::Nested(_) => row.set_visible(!collapsed),
    }
    if let Some(expander) = &entry.expander {
        row.update_state(&[gtk::accessible::State::Expanded(Some(expander.expanded))]);
    }
    let (action, target) = match &entry.target {
        RowTarget::Location(uri) => (WindowAction::GoTo, uri.to_variant()),
        RowTarget::MountVolume(id) => (WindowAction::MountVolume, id.to_variant()),
        RowTarget::SavedSearch(search) => (WindowAction::OpenSavedSearch, saved_search_target(search)),
        RowTarget::TagSearch(colour) => (WindowAction::SearchColourTag, colour.key().to_variant()),
        RowTarget::ToggleSection(key) => (WindowAction::ToggleSidebarSection, key.to_variant()),
        RowTarget::PinDropTail => {
            row.set_activatable(false);
            row.set_selectable(false);
            row.add_css_class(PIN_DROP_TAIL_CLASS);
            return row;
        }
    };
    row.set_action_name(Some(&action.detailed_name()));
    row.set_action_target_value(Some(&target));
    row
}
