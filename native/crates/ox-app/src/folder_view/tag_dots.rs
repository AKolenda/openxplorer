// SPDX-License-Identifier: AGPL-3.0-only
//! The dots of an item's colour tags ([`ox_core::tags`]): one 8 px circle
//! per colour, drawn by the skin's `.tag-dot` rule, never in code, by the
//! item's name and in the item menu's Tags.

use gtk::prelude::*;
use ox_core::tags::{ColourTags, TagColour};

/// The CSS class of the box that holds an item's dots.
pub(crate) const TAG_DOTS_CLASS: &str = "tag-dots";

/// One colour's dot.
pub(crate) fn tag_dot(colour: TagColour) -> gtk::Box {
    let dot = gtk::Box::builder()
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .css_classes(["tag-dot", tag_class(colour)])
        .build();
    dot.set_accessible_role(gtk::AccessibleRole::Presentation);
    dot
}

/// The class that gives a dot its colour, such as `tag-red`.
fn tag_class(colour: TagColour) -> &'static str {
    match colour {
        TagColour::Red => "tag-red",
        TagColour::Orange => "tag-orange",
        TagColour::Yellow => "tag-yellow",
        TagColour::Green => "tag-green",
        TagColour::Blue => "tag-blue",
        TagColour::Purple => "tag-purple",
        TagColour::Gray => "tag-gray",
    }
}

/// An empty, hidden box for an item's dots.
pub(crate) fn tag_dots_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(2)
        .valign(gtk::Align::Center)
        .visible(false)
        .css_classes([TAG_DOTS_CLASS])
        .build()
}

/// Shows `colours` in `dots`, a box from [`tag_dots_box`], hidden while
/// there are none or colour tags are off. Its tooltip and accessible
/// name list the colours by name.
pub(crate) fn show_tag_dots(dots: &gtk::Box, colours: Option<ColourTags>) {
    let colours = colours.filter(|_| ox_core::tags::enabled()).unwrap_or_default();
    let shown: Vec<TagColour> = dots
        .observe_children()
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|child| child.downcast::<gtk::Widget>().ok())
        .filter_map(|child| {
            TagColour::ALL
                .into_iter()
                .find(|colour| child.has_css_class(tag_class(*colour)))
        })
        .collect();
    if shown == colours.iter().collect::<Vec<_>>() {
        dots.set_visible(!colours.is_empty());
        return;
    }
    while let Some(child) = dots.first_child() {
        dots.remove(&child);
    }
    for colour in colours.iter() {
        dots.append(&tag_dot(colour));
    }
    let names = colours.labels();
    dots.set_tooltip_text((!names.is_empty()).then_some(names.as_str()));
    dots.update_property(&[gtk::accessible::Property::Label(&names)]);
    dots.set_visible(!colours.is_empty());
}

/// The choices of Search options' Tag, in the menu and the search filter
/// bar: Any tag, then the colours.
pub(crate) fn tag_option_labels() -> Vec<&'static str> {
    std::iter::once(ox_core::i18n::gettext_static("Any tag"))
        .chain(TagColour::ALL.map(TagColour::label))
        .collect()
}
