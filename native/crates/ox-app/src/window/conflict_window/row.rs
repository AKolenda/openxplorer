// SPDX-License-Identifier: AGPL-3.0-only
//! One file of the File Conflict window: its row, the conflict it is about
//! and the sides chosen for it, all in one object, so that an answer can't
//! be another file's.
//!
//! A paste can meet thousands of taken names, so a row far from the part on
//! screen is empty until it comes near it or the keyboard reaches it
//! ([`ConflictRow::fill`]). It is as high as when it is filled, so nothing
//! moves then, and from then on it stays as it is.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::{NameConflict, Resolution};

use super::{resolution, FileConflictWindow, THUMBNAIL_SIZE};

/// The space between a row's name and its two sides.
const SPACING: i32 = 6;

/// What a filled row shows.
#[derive(Debug, Clone)]
pub(super) struct Contents {
    pub(super) name: gtk::Label,
    /// The two sides next to each other.
    pub(super) sides: gtk::Grid,
    /// The check boxes, the incoming side's first.
    pub(super) checks: [gtk::CheckButton; 2],
    /// The thumbnails of the two sides.
    pub(super) pictures: [gtk::Image; 2],
}

/// What the rows of a window have in common.
#[derive(Debug)]
pub(super) struct Shared {
    /// What the folders of the two sides are called.
    pub(super) folders: [String; 2],
    /// The first row's contents, which an empty row takes its height from.
    pub(super) sample: std::cell::OnceCell<Contents>,
}

mod imp {
    use std::cell::{Cell, OnceCell};
    use std::rc::Rc;

    use gtk::glib;
    use gtk::subclass::prelude::*;
    use ox_core::ops::NameConflict;

    use super::{Contents, Shared};

    /// Private state of [`super::ConflictRow`].
    #[derive(Debug, Default)]
    pub(crate) struct ConflictRow {
        pub(super) conflict: OnceCell<NameConflict>,
        pub(super) shared: OnceCell<Rc<Shared>>,
        /// Whether each side is kept, the incoming one first.
        pub(super) kept: [Cell<bool>; 2],
        /// Skipped for its same date and size.
        pub(super) skipped: Cell<bool>,
        pub(super) contents: OnceCell<Contents>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ConflictRow {
        const NAME: &'static str = "OxConflictRow";
        type Type = super::ConflictRow;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for ConflictRow {}

    impl WidgetImpl for ConflictRow {
        /// The size of an empty row, which has no layout manager; a filled
        /// one is measured by its own.
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let height = match orientation {
                gtk::Orientation::Vertical => self.obj().empty_height(),
                _ => 0,
            };
            (height, height, -1, -1)
        }

        /// GTK moves the keyboard focus into the row: an empty one is
        /// filled first, unless none of its check boxes would take it.
        fn focus(&self, direction: gtk::DirectionType) -> bool {
            if self.contents.get().is_none() {
                if self.skipped.get() {
                    return false;
                }
                self.obj().fill_in_place();
            }
            self.parent_focus(direction)
        }
    }

    impl BoxImpl for ConflictRow {}
}

glib::wrapper! {
    /// The row of one conflict.
    pub(crate) struct ConflictRow(ObjectSubclass<imp::ConflictRow>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl ConflictRow {
    /// An empty row of `conflict`.
    pub(super) fn new(conflict: &NameConflict, shared: &std::rc::Rc<Shared>) -> Self {
        let row: Self = glib::Object::builder()
            .property("orientation", gtk::Orientation::Vertical)
            .property("accessible-role", gtk::AccessibleRole::ListItem)
            .build();
        row.add_css_class("file-conflict");
        row.set_layout_manager(None::<gtk::LayoutManager>);
        // Until its labels say it to a screen reader.
        row.update_property(&[gtk::accessible::Property::Label(&conflict.name())]);
        row.imp().conflict.set(conflict.clone()).expect("set once");
        row.imp().shared.set(shared.clone()).expect("set once");
        row
    }

    fn conflict(&self) -> &NameConflict {
        self.imp().conflict.get().expect("new sets it")
    }

    /// Shows the file, unless it does already: its name, and each side with
    /// the choice made for it.
    pub(super) fn fill(&self) {
        let imp = self.imp();
        if imp.contents.get().is_some() {
            return;
        }
        let shared = imp.shared.get().expect("new sets it");
        let contents = super::conflict_contents(self.conflict(), &shared.folders);
        let layout = gtk::BoxLayout::new(gtk::Orientation::Vertical);
        layout.set_spacing(SPACING.unsigned_abs());
        self.set_layout_manager(Some(layout));
        self.reset_property(gtk::AccessibleProperty::Label);
        self.append(&contents.name);
        self.append(&contents.sides);
        for (side, check) in contents.checks.iter().enumerate() {
            check.set_active(imp.kept[side].get());
            check.set_sensitive(!imp.skipped.get());
            check.connect_toggled(glib::clone!(
                #[weak(rename_to = row)]
                self,
                move |check| {
                    row.imp().kept[side].set(check.is_active());
                    if let Some(window) = row.root().and_downcast::<FileConflictWindow>() {
                        window.refresh();
                    }
                }
            ));
        }
        super::load_pictures(self.conflict(), &contents.pictures, THUMBNAIL_SIZE);
        let _ = shared.sample.set(contents.clone());
        imp.contents.set(contents).expect("filled once");
    }

    /// Fills the row and lays it out where it is, for GTK to scroll to the
    /// check box that takes the focus.
    fn fill_in_place(&self) {
        let bounds = self.parent().and_then(|list| self.compute_bounds(&list));
        self.fill();
        if let Some(bounds) = bounds {
            #[expect(clippy::cast_possible_truncation, reason = "GTK lays widgets out in i32")]
            let [x, y, width, height] =
                [bounds.x(), bounds.y(), bounds.width(), bounds.height()].map(|place| place as i32);
            let _ = self.measure(gtk::Orientation::Vertical, -1);
            self.size_allocate(&gtk::Allocation::new(x, y, width, height), -1);
        }
    }

    /// The height of the row's contents before they exist: those of the
    /// first row, with this file's name, whose script or second line may
    /// make it higher.
    fn empty_height(&self) -> i32 {
        let sample = self.imp().shared.get().and_then(|shared| shared.sample.get());
        sample.map_or(0, |sample| {
            let name = sample.name.create_pango_layout(Some(&self.conflict().name()));
            let sides = sample.sides.measure(gtk::Orientation::Vertical, -1).0;
            name.pixel_size().1 + SPACING + sides
        })
    }

    /// Both files have the same date and size.
    pub(super) fn is_same(&self) -> bool {
        self.conflict().same_date_and_size()
    }

    /// Whether the incoming file is kept, or the existing one.
    pub(super) fn keeps(&self, incoming: bool) -> bool {
        self.imp().kept[usize::from(!incoming)].get()
    }

    /// Keeps the incoming file, or the existing one, or no longer.
    pub(super) fn keep(&self, incoming: bool, keep: bool) {
        let side = usize::from(!incoming);
        self.imp().kept[side].set(keep);
        if let Some(contents) = self.imp().contents.get() {
            contents.checks[side].set_active(keep);
        }
    }

    /// Greys the check boxes of a file `skipped` for its same date and size.
    pub(super) fn set_skipped(&self, skipped: bool) {
        self.imp().skipped.set(skipped);
        if let Some(contents) = self.imp().contents.get() {
            for check in &contents.checks {
                check.set_sensitive(!skipped);
            }
        }
    }

    /// The answer for the file.
    pub(super) fn answer(&self) -> Resolution {
        resolution(self.keeps(true), self.keeps(false), self.imp().skipped.get())
    }

    /// The row's contents, if it is filled, for tests.
    #[cfg(test)]
    pub(super) fn contents(&self) -> Option<&Contents> {
        self.imp().contents.get()
    }
}
