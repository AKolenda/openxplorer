// SPDX-License-Identifier: AGPL-3.0-only
//! The General tab of one item, laid out as Windows 11's (PROP-003,
//! PROP-004, PROP-005).
//!
//! The item's picture and name, then groups of rows between divider
//! lines: Type of file and Opens with (Change...), Location, Size, Size on
//! disk and, for a folder, Contains; Created, Modified and Accessed (a
//! folder shows Created only); then the Read-only and Hidden attributes.
//! Sizes give every byte (`314 KB (322,003 bytes)`) and dates the long
//! style (`Tuesday, October 20, 2026, 14:24:52`).
//!
//! A folder's Size, Size on disk and Contains count up by themselves
//! while the folder is measured off the main thread
//! ([`super::folder_count`]); closing the window stops the count.
//!
//! A folder a file system is mounted at, when it is not shown as a drive,
//! is a Mounted Volume as Windows shows a drive mounted in a folder: Type
//! says so, and in place of the sizes Target names the volume, with
//! Properties beside it opening the drive's own window; nothing is
//! counted.
//!
//! The name, Read-only and Hidden are held until OK or Apply
//! ([`GeneralEdits`]). Hidden is a leading dot in the name, so ticking it
//! renames `notes.txt` to `.notes.txt`, with the normal refusal when that
//! name is taken. Read-only takes every write permission from a file, or
//! gives its owner write again; a folder's box starts half ticked and
//! changes only the files inside it, as Windows' "Only applies to files in
//! folder" says.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;
use ox_core::entry::Entry;
use ox_core::format;
use ox_core::location::LocationContext;
use ox_core::permissions::hidden_list::{hidden_list_for, is_listed, set_listed};
use ox_core::permissions::{apply_outside_in_background, ModeChange, PermissionRequest};
use ox_core::transfer::Cancellation;
use ox_core::versions::PreviousVersions;

use super::folder_count::FolderCountRows;
use super::item_window::PropertiesContext;
use super::metadata::{ItemProperties, MountFacts};
use super::window::{divider, push_button, ApplyFuture, Pending, PropertiesWindow, Rows};
use crate::folder_view::shown_name::{hidden_extension, shown_name, shows_whole, Extensions};
use crate::icons::{Art, ArtImage};

/// The size of the item's picture beside its name.
pub(super) const HEADER_ART_SIZE: i32 = 32;

/// The CSS class of the dates' rows, whose names take only the room they
/// need (`properties.css`).
const DATES_CLASS: &str = "properties-dates";

/// A file's Opens with row without a default application.
const NO_DEFAULT_APP: &str = crate::i18n::message_id("No default application");

/// What the General tab may change.
#[derive(Debug, Clone, Copy)]
pub(super) struct GeneralRights {
    /// The name, and so Hidden, can be changed (PROP-005): not a standard
    /// folder, a share, a page or a previous version.
    pub can_rename: bool,
    /// The permissions, and so Read-only, can be changed: the user owns
    /// the item, outside previous versions and shares (PROP-007).
    pub can_change_permissions: bool,
    /// Opens with can be changed: a file outside previous versions.
    pub can_change_app: bool,
}

/// The General tab's page and the rows a folder count updates.
pub(super) struct GeneralTab {
    pub page: gtk::Box,
    pub folder_rows: Option<FolderCountRows>,
    /// The Opens with value, read again when the window comes back to
    /// the front after Change....
    pub opens_with: Option<gtk::Label>,
    /// The name, Read-only and Hidden, which follow the item when another
    /// tab changes it.
    pub edits: Rc<GeneralEdits>,
}

/// Fills the General tab of `properties`, registering its changes with
/// `window`.
#[expect(
    clippy::too_many_lines,
    reason = "one row of the tab after another, as Windows lays them out"
)]
pub(super) fn general_tab(
    window: &PropertiesWindow,
    properties: &ItemProperties,
    context: &PropertiesContext,
    rights: GeneralRights,
    uri: &Rc<RefCell<String>>,
) -> GeneralTab {
    let locations = &context.locations;
    let entry = &properties.entry;
    let is_folder = entry.is_dir;
    let page = super::window::page();
    let edits = GeneralEdits::new(
        window,
        properties,
        rights,
        Rc::clone(uri),
        Arc::clone(&context.versions),
        context.extensions,
    );
    page.append(&header(properties, &edits));
    page.append(&divider());

    let kind = Rows::new();
    let mut opens_with = None;
    if properties.mount.is_some() {
        kind.add(
            &ox_core::i18n::gettext("Type"),
            &ox_core::i18n::gettext("Mounted Volume"),
        );
    } else if is_folder {
        kind.add(&ox_core::i18n::gettext("Type"), &entry.type_label);
    } else {
        kind.add(&ox_core::i18n::gettext("Type of file"), &type_of_file(entry));
        // An item in the Recycle Bin opens with nothing until it is
        // restored.
        // Nor does a shortcut, which opens its target.
        let is_shortcut = entry.is_symlink || entry.content_type.as_deref() == Some("application/x-desktop");
        if entry.trash_orig_path.is_none() && !is_shortcut {
            let (row, value) = opens_with_row(properties, rights.can_change_app, uri);
            let caption = kind.add_control(&ox_core::i18n::gettext("Opens with"), &row);
            // The app's name is heard as "Opens with: Text Editor".
            crate::accessible_names::name_value_label(&value, &caption);
            opens_with = Some(value);
        }
    }
    page.append(kind.widget());
    page.append(&divider());

    let place = Rows::new();
    place_row(&place, properties, locations);
    // A shortcut's Description is its target's name, as Windows 11 shows a
    // shortcut's; a symbolic link named for a type shows its Target.
    if let Some(target) = &properties.link_target {
        if properties.entry.is_shortcut() {
            let name = std::path::Path::new(target)
                .file_name()
                .map_or_else(|| target.clone(), |name| name.to_string_lossy().into_owned());
            place.add_line(&ox_core::i18n::gettext("Description"), &name);
        } else {
            place.add_line(&ox_core::i18n::gettext("Target"), target);
        }
    }
    let folder_rows = if let Some(mount) = &properties.mount {
        place.add_control(&ox_core::i18n::gettext("Target"), &volume_row(mount, uri));
        None
    } else if is_folder {
        let size = place.add(&ox_core::i18n::gettext("Size"), "");
        let on_disk = place.add(&ox_core::i18n::gettext("Size on disk"), "");
        let contains = place.add(&ox_core::i18n::gettext("Contains"), "");
        Some(FolderCountRows {
            size,
            on_disk,
            contains,
        })
    } else {
        let size = entry.size.map(format::exact_size_text).unwrap_or_default();
        place.add(&ox_core::i18n::gettext("Size"), &size);
        let on_disk = properties
            .size_on_disk
            .map(format::exact_size_text)
            .unwrap_or_default();
        place.add(&ox_core::i18n::gettext("Size on disk"), &on_disk);
        None
    };
    page.append(place.widget());
    page.append(&divider());

    // The dates' names need less room than the other groups' ("Size on
    // disk:"), so their values take it: Windows 11 writes each date on one
    // line, "Wednesday, November 18, 2026, 8:36:06 PM".
    let dates = Rows::new();
    dates.widget().add_css_class(DATES_CLASS);
    dates.add(
        &ox_core::i18n::gettext("Created"),
        &keep_time_together(&format::weekday_date_time_text(properties.created)),
    );
    if !is_folder {
        dates.add(
            &ox_core::i18n::gettext("Modified"),
            &keep_time_together(&format::weekday_date_time_text(entry.modified)),
        );
        dates.add(
            &ox_core::i18n::gettext("Accessed"),
            &keep_time_together(&format::long_date_time_text(properties.accessed)),
        );
    }
    if entry.trash_orig_path.is_some() {
        dates.add(
            &ox_core::i18n::gettext("Deleted"),
            &keep_time_together(&format::weekday_date_time_text(entry.trash_deletion_date)),
        );
    }
    page.append(dates.widget());
    page.append(&divider());

    let attributes = Rows::new();
    attributes.add_control(&ox_core::i18n::gettext("Attributes"), &edits.attribute_boxes());
    page.append(attributes.widget());
    window.add_pending(Rc::<GeneralEdits>::clone(&edits));
    GeneralTab {
        page,
        folder_rows,
        opens_with,
        edits,
    }
}

/// `date` with a no-break space between its time and a closing word
/// without digits, such as "PM", so a date too long for its line never leaves "PM" alone
/// on the next one.
fn keep_time_together(date: &str) -> String {
    match date.rsplit_once(' ') {
        Some((time, word))
            if !word.is_empty()
                && !word.chars().any(|c| c.is_ascii_digit())
                && time.ends_with(|c: char| c.is_ascii_digit()) =>
        {
            format!("{time}\u{a0}{word}")
        }
        _ => date.to_owned(),
    }
}

/// The row that says where the item is: its folder's Location, or, for an
/// item in the Recycle Bin, the folder it was deleted from, as Windows'
/// Origin does, instead of the Recycle Bin.
fn place_row(place: &Rows, properties: &ItemProperties, locations: &LocationContext) {
    let entry = &properties.entry;
    let origin = entry
        .trash_orig_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|folder| gtk::gio::File::for_path(folder).uri().to_string());
    if let Some(origin) = &origin {
        place.add_line(
            &ox_core::i18n::gettext("Origin"),
            &locations.display_location(origin),
        );
    } else {
        let container = properties.parent_uri.as_deref().unwrap_or(&entry.uri);
        place.add_line(
            &ox_core::i18n::gettext("Location"),
            &locations.display_location(container),
        );
    }
}

/// `PNG File (.png)`: the type and, when the name has one, its extension.
/// A shortcut is just "Shortcut": its name has no extension, and the
/// `.lnk` Windows shows there does not exist here ([`Entry::is_shortcut`]).
fn type_of_file(entry: &Entry) -> String {
    if entry.is_shortcut() {
        return entry.type_label.clone();
    }
    let extension = std::path::Path::new(&entry.name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|_| !entry.name.starts_with('.') || entry.name.matches('.').count() > 1);
    match extension {
        Some(extension) => ox_core::i18n::format_message(
            "{type} (.{extension})",
            &[("type", &entry.type_label), ("extension", extension)],
        ),
        None => entry.type_label.clone(),
    }
}

/// The application's icon and name, as Windows 11 shows them, and
/// Change..., which opens Open with for the file as a dialog of the
/// Properties window.
fn opens_with_row(
    properties: &ItemProperties,
    can_change: bool,
    uri: &Rc<RefCell<String>>,
) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let app = properties
        .default_app
        .as_deref()
        .unwrap_or(ox_core::i18n::gettext_static(NO_DEFAULT_APP));
    let value = gtk::Label::builder()
        .label(app)
        .xalign(0.0)
        .hexpand(true)
        .selectable(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["property-value"])
        .build();
    let icon = gtk::Image::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .valign(gtk::Align::Center)
        .css_classes([APP_ICON_CLASS])
        .build();
    show_app_icon(
        &icon,
        properties.default_app.is_some(),
        properties.default_app_icon.as_deref(),
    );
    let named = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    named.set_hexpand(true);
    named.append(&icon);
    named.append(&value);
    row.append(&named);
    let change = push_button(&ox_core::i18n::gettext("Change..."));
    super::window::give_access_key(&change, 'c');
    change.set_valign(gtk::Align::Center);
    change.set_sensitive(can_change);
    change.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Change the app this file opens with",
    ))]);
    // Open with is a dialog of this Properties window, not of the browser
    // window, which may be behind other windows.
    // The file's location now: a rename on this tab changes it.
    let uri = Rc::clone(uri);
    let shown = value.downgrade();
    change.connect_clicked(move |button| {
        let Some(window) = PropertiesWindow::of(button) else {
            return;
        };
        if let Some(opener) = window.opener() {
            // Opens with shows the new default at once.
            let shown = shown.clone();
            opener.change_app_over(window.upcast_ref(), &uri.borrow(), move |name| {
                if let Some(label) = shown.upgrade() {
                    label.set_text(name);
                }
            });
        }
    });
    row.append(&change);
    (row, value)
}

/// The CSS class of Opens with's application icon.
const APP_ICON_CLASS: &str = "app-icon";

/// The edge of Opens with's application icon.
const APP_ICON_SIZE: i32 = 16;

/// Shows the default application's `icon` in `image`, or the generic
/// application glyph for one without an icon, while there is an
/// application (`has_app`); hides it otherwise.
pub(super) fn show_app_icon(image: &gtk::Image, has_app: bool, icon: Option<&str>) {
    image.set_visible(has_app);
    match icon.and_then(|icon| gtk::gio::Icon::for_string(icon).ok()) {
        Some(icon) => {
            image.set_from_gicon(&icon);
            image.set_pixel_size(APP_ICON_SIZE);
        }
        None => crate::icons::set_icon(image, crate::icons::Icon::Apps, APP_ICON_SIZE),
    }
}

/// A Mounted Volume's Target: the volume's label, else its type, and
/// Properties, which opens the drive's own Properties window, titled
/// with that name.
fn volume_row(mount: &MountFacts, uri: &Rc<RefCell<String>>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = if mount.label.is_empty() {
        mount.drive_type.label()
    } else {
        mount.label.clone()
    };
    row.append(
        &gtk::Label::builder()
            .label(&name)
            .xalign(0.0)
            .hexpand(true)
            .selectable(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["property-value"])
            .build(),
    );
    let properties = push_button(&ox_core::i18n::gettext("Properties"));
    super::window::give_access_key(&properties, 'p');
    properties.set_valign(gtk::Align::Center);
    properties.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Properties of the mounted volume",
    ))]);
    // The folder's location now: a rename on this tab changes it.
    let uri = Rc::clone(uri);
    properties.connect_clicked(move |button| {
        let opener = PropertiesWindow::of(button).and_then(|window| window.opener());
        if let Some(opener) = opener {
            opener.open_drive_properties(&uri.borrow(), &name);
        }
    });
    row.append(&properties);
    row
}

/// The item's picture and its name: a field when it can be renamed,
/// where Enter presses OK.
fn header(properties: &ItemProperties, edits: &GeneralEdits) -> gtk::Box {
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["properties-header"])
        .build();
    // A picture chosen in File icons for the item's kind (LOOK-029), read
    // as the file list reads it, else its art.
    let art = ArtImage::new(Art::for_entry(&properties.entry), HEADER_ART_SIZE);
    // A shortcut's icon carries the shortcut arrow, as Windows shows it.
    art.set_emblems(
        crate::icons::Emblems {
            link: properties.entry.is_shortcut(),
            read_only: false,
        },
        HEADER_ART_SIZE,
    );
    header.append(&art);
    if let Some(picture) = crate::icons::file_icons::picture_for(&properties.entry) {
        let art = art.downgrade();
        glib::spawn_future_local(async move {
            let texture = crate::folder_view::icon_texture(picture).await;
            if let (Some(art), Some(texture)) = (art.upgrade(), texture) {
                let image = gtk::Image::builder()
                    .paintable(&texture)
                    .pixel_size(HEADER_ART_SIZE)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build();
                if let Some(header) = art.parent().and_downcast::<gtk::Box>() {
                    header.insert_child_after(&image, Some(&art));
                    header.remove(&art);
                }
            }
        });
    }
    header.append(&edits.name);
    header
}

/// A folder's Read-only box cycles through three states, as Windows'
/// does: unchanged (half ticked), read-only, and writable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadOnly {
    /// The files inside keep what they have.
    Unchanged,
    Set,
    Cleared,
}

/// The name, Read-only and Hidden as the user left them, until OK or
/// Apply.
pub(super) struct GeneralEdits {
    window: glib::WeakRef<PropertiesWindow>,
    /// The item's location, which a rename changes; the window shares it.
    uri: Rc<RefCell<String>>,
    /// The name the item has now.
    original_name: RefCell<String>,
    /// The extension the name field leaves out, as the view does while
    /// known types' extensions are hidden ("Notes 2" for `Notes 2.txt`),
    /// which a typed name keeps, as a rename in place does.
    hidden_extension: RefCell<Option<String>>,
    /// Whether the opening window shows known types' extensions. A
    /// folder's or a folder link's name always shows whole
    /// ([`Self::always_whole`]); any other name is shown as the view shows
    /// it, again after each rename: a link named with no known type's
    /// extension is a shortcut, named whole, but renamed to `note.txt` it
    /// is a file with an extension ([`Entry::is_shortcut`]).
    extensions: Extensions,
    is_folder: bool,
    /// Renaming asks about a changed extension, except for a link to a
    /// folder, whose name has none (OPS-049).
    links_to_folder: bool,
    /// A symbolic link: while its name has no known type's extension it
    /// is a shortcut, whose name has none either, as Windows keeps a
    /// shortcut's hidden `.lnk` and never asks ([`Entry::is_shortcut`]).
    is_link: bool,
    name: gtk::Entry,
    read_only: gtk::CheckButton,
    /// Whether the item is read-only now; `None` for a folder, whose box
    /// starts half ticked.
    read_only_now: Cell<Option<bool>>,
    folder_read_only: Cell<ReadOnly>,
    hidden: gtk::CheckButton,
    /// The folder's `.hidden` list, where Hidden lists the name as Windows
    /// sets an attribute, without renaming the item; `None` off this
    /// computer, where Hidden adds a leading dot instead.
    hidden_list: Option<std::path::PathBuf>,
    /// Whether the list names the item now.
    listed: Cell<bool>,
    /// Set while the tab changes a box itself.
    is_updating: Cell<bool>,
    /// Which locations are previous versions, which are never changed.
    versions: Arc<PreviousVersions>,
}

impl GeneralEdits {
    fn new(
        window: &PropertiesWindow,
        properties: &ItemProperties,
        rights: GeneralRights,
        uri: Rc<RefCell<String>>,
        versions: Arc<PreviousVersions>,
        extensions: Extensions,
    ) -> Rc<Self> {
        let entry = &properties.entry;
        // A link to a folder shows whole, as the view shows it.
        let whole = shows_whole(entry) || properties.links_to_folder;
        let name = gtk::Entry::builder()
            .text(shown_name(&entry.name, whole, extensions))
            .hexpand(true)
            .valign(gtk::Align::Center)
            .activates_default(true)
            .editable(rights.can_rename)
            .can_focus(true)
            .css_classes(["properties-name"])
            .build();
        name.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext("Name"))]);
        // The characters Windows forbids in names are refused as they are
        // typed, with Windows' balloon, as renaming in place refuses them.
        crate::window::refuse_forbidden_characters(&name);
        let read_only_label = if entry.is_dir {
            ox_core::i18n::gettext("Read-only (Only applies to files in folder)")
        } else {
            ox_core::i18n::gettext("Read-only")
        };
        let read_only = gtk::CheckButton::with_mnemonic(&read_only_label);
        let read_only_now = (!entry.is_dir).then(|| properties.mode.is_some_and(|mode| mode & 0o200 == 0));
        read_only.set_active(read_only_now == Some(true));
        read_only.set_inconsistent(entry.is_dir);
        read_only.set_sensitive(rights.can_change_permissions);
        let hidden = gtk::CheckButton::with_mnemonic(&ox_core::i18n::gettext("Hidden"));
        super::window::give_access_key(&read_only, 'r');
        super::window::give_access_key(&hidden, 'h');
        super::window::wrap_check_label(&read_only);
        super::window::wrap_check_label(&hidden);
        let hidden_list = hidden_list_for(&entry.uri);
        let listed = hidden_list
            .as_deref()
            .is_some_and(|list| is_listed(list, &entry.name));
        hidden.set_active(entry.name.starts_with('.') || listed);
        hidden.set_sensitive(rights.can_rename);
        let edits = Rc::new(Self {
            window: window.downgrade(),
            uri,
            original_name: RefCell::new(entry.name.clone()),
            hidden_extension: RefCell::new(
                hidden_extension(&entry.name, whole, extensions).map(str::to_owned),
            ),
            extensions,
            is_folder: entry.is_dir,
            links_to_folder: properties.links_to_folder,
            is_link: entry.is_symlink,
            name,
            read_only,
            read_only_now: Cell::new(read_only_now),
            folder_read_only: Cell::new(ReadOnly::Unchanged),
            hidden,
            hidden_list,
            listed: Cell::new(listed),
            is_updating: Cell::new(false),
            versions,
        });
        edits.connect_controls();
        edits
    }

    fn connect_controls(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.name.connect_changed(move |_| {
            if let Some(edits) = weak.upgrade() {
                edits.notify_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.hidden.connect_toggled(move |_| {
            if let Some(edits) = weak.upgrade() {
                edits.notify_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.read_only.connect_toggled(move |_| {
            if let Some(edits) = weak.upgrade() {
                edits.read_only_toggled();
            }
        });
    }

    /// A folder's box moves on to its next state; a file's is ticked or
    /// cleared.
    fn read_only_toggled(&self) {
        if self.is_updating.get() {
            return;
        }
        if self.is_folder {
            let next = match self.folder_read_only.get() {
                ReadOnly::Unchanged => ReadOnly::Set,
                ReadOnly::Set => ReadOnly::Cleared,
                ReadOnly::Cleared => ReadOnly::Unchanged,
            };
            self.show_folder_read_only(next);
        }
        self.notify_changed();
    }

    fn show_folder_read_only(&self, state: ReadOnly) {
        self.folder_read_only.set(state);
        self.is_updating.set(true);
        self.read_only.set_inconsistent(state == ReadOnly::Unchanged);
        self.read_only.set_active(state == ReadOnly::Set);
        self.is_updating.set(false);
    }

    /// After Security changed the item's permissions, a file's Read-only
    /// compares with its mode `mode`, and shows it unless the box holds a
    /// change not applied, which stays.
    pub(super) fn follow_mode(&self, mode: Option<u32>) {
        if self.is_folder {
            return;
        }
        let has_choice = self.read_only_change().is_some();
        let read_only = mode.is_some_and(|mode| mode & 0o200 == 0);
        self.read_only_now.set(Some(read_only));
        if !has_choice {
            self.is_updating.set(true);
            self.read_only.set_active(read_only);
            self.is_updating.set(false);
        }
        self.notify_changed();
    }

    fn notify_changed(&self) {
        if let Some(window) = self.window.upgrade() {
            window.changed();
        }
    }

    /// Read-only and Hidden: side by side for a file, one above the other
    /// for a folder, whose Read-only label is long.
    fn attribute_boxes(&self) -> gtk::Box {
        let orientation = if self.is_folder {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        let boxes = gtk::Box::builder()
            .orientation(orientation)
            .css_classes(["properties-attributes"])
            .build();
        boxes.append(&self.read_only);
        boxes.append(&self.hidden);
        boxes
    }

    /// The name the item should have: the field's, without a leading dot
    /// when Hidden is cleared. Hidden adds a dot only where no `.hidden`
    /// list can be written; elsewhere the name stays, as in Windows.
    fn wanted_name(&self) -> String {
        let typed = match self.hidden_extension.borrow().as_deref() {
            // An erased name is refused as it is: it never becomes the
            // extension alone.
            Some(_) if self.name.text().trim().is_empty() => self.name.text().to_string(),
            Some(extension) => format!("{}{extension}", self.name.text()),
            None => self.name.text().to_string(),
        };
        // A changed name loses the periods and spaces at its end, as a
        // rename in place trims them: "Papers. " names a folder "Papers".
        let original = self.original_name.borrow().clone();
        let typed = if self.name.text() == self.shown(&original) {
            typed
        } else {
            crate::window::trim_typed_name(&typed).to_owned()
        };
        let has_dot = self.original_name.borrow().starts_with('.');
        let was_hidden = has_dot || self.listed.get();
        let hide = self.hidden.is_active();
        if hide == was_hidden {
            return typed;
        }
        if hide && self.hidden_list.is_none() {
            format!(".{typed}")
        } else if !hide && has_dot {
            typed.trim_start_matches('.').to_owned()
        } else {
            typed
        }
    }

    /// Whether the `.hidden` list should name the item, when that changes.
    fn listing_change(&self) -> Option<bool> {
        self.hidden_list.as_ref()?;
        let wanted = self.hidden.is_active() && !self.wanted_name().starts_with('.');
        (wanted != self.listed.get()).then_some(wanted)
    }

    /// Lists the item, named `name` now and `old_name` before any rename,
    /// in its folder's `.hidden` list for `hide`, or takes it off, and
    /// lists the folder again in every window. Returns whether a list was
    /// written, also when it failed after that.
    async fn list_as_hidden(
        &self,
        window: Option<&PropertiesWindow>,
        (name, old_name): (String, String),
        hide: bool,
    ) -> (bool, Result<(), String>) {
        let Some(list) = self.hidden_list.clone() else {
            return (false, Ok(()));
        };
        let uri = self.uri.borrow().clone();
        let versions = Arc::clone(&self.versions);
        let opener = window.and_then(PropertiesWindow::opener);
        // The name and Hidden wait while the list is written, as they do
        // for a rename.
        let (editable, can_hide) = (self.name.is_editable(), self.hidden.is_sensitive());
        self.name.set_editable(false);
        self.hidden.set_sensitive(false);
        let (has_written, listing) = crate::window::change_hidden_lists(opener.as_ref(), move || {
            let (has_written, listing) = write_listing(&versions, &uri, &list, (&name, &old_name), hide);
            let folder = gtk::gio::File::for_uri(&uri).parent();
            let folder = folder.filter(|_| has_written || listing.is_ok());
            (
                folder.map(|folder| folder.uri().into()).into_iter().collect(),
                (has_written, listing),
            )
        })
        .await;
        self.name.set_editable(editable);
        self.hidden.set_sensitive(can_hide);
        if listing.is_ok() {
            self.listed.set(hide);
        }
        (has_written, listing)
    }

    /// A folder or a link to a folder, whose name always shows whole.
    fn always_whole(&self) -> bool {
        self.is_folder || self.links_to_folder
    }

    /// How the name field and the title show `name`: without a known
    /// type's extension while extensions are hidden.
    fn shown<'a>(&self, name: &'a str) -> &'a str {
        shown_name(name, self.always_whole(), self.extensions)
    }

    /// The read-only change to make, if any.
    fn read_only_change(&self) -> Option<bool> {
        if self.is_folder {
            return match self.folder_read_only.get() {
                ReadOnly::Unchanged => None,
                ReadOnly::Set => Some(true),
                ReadOnly::Cleared => Some(false),
            };
        }
        let wanted = self.read_only.is_active();
        (Some(wanted) != self.read_only_now.get()).then_some(wanted)
    }

    /// After the item at `uri` was renamed to `wanted`: the tab follows
    /// its new location and name, Hidden shows whether it is hidden
    /// (`listing` when it is about to be listed), and the title its name.
    fn show_renamed(&self, window: Option<&PropertiesWindow>, uri: &str, wanted: &str, listing: bool) {
        let renamed = gtk::gio::File::for_uri(uri)
            .parent()
            .map(|parent| parent.child(wanted).uri().to_string());
        if let Some(renamed) = renamed {
            self.uri.replace(renamed);
        }
        self.original_name.replace(wanted.to_owned());
        self.hidden_extension
            .replace(hidden_extension(wanted, self.always_whole(), self.extensions).map(str::to_owned));
        self.is_updating.set(true);
        self.name.set_text(self.shown(wanted));
        self.hidden
            .set_active(wanted.starts_with('.') || self.listed.get() || listing);
        self.is_updating.set(false);
        if let Some(window) = window {
            window.set_title_text(&ox_core::i18n::format_message(
                "{title} Properties",
                &[("title", self.shown(wanted))],
            ));
        }
    }

    async fn apply_now(self: Rc<Self>) -> Result<(), String> {
        let window = self.window.upgrade();
        let opener = window.as_ref().and_then(PropertiesWindow::opener);
        if let Some(read_only) = self.read_only_change() {
            let uri = self.uri.borrow().clone();
            // A location registered as a previous version since the window
            // opened is never changed (PROP-024).
            self.versions
                .check_writable(&uri)
                .map_err(|refusal| refusal.to_string())?;
            let submitted = self.folder_read_only.get();
            // A folder's change reaches its files only once the user said
            // so, as Windows asks; Cancel makes no change at all.
            let reaches_inside = if self.is_folder {
                let Some(parent) = window.as_ref() else {
                    return Err(super::window::CANCELLED.to_owned());
                };
                super::attribute_confirm::ask_reach(parent, read_only, false)
                    .await
                    .ok_or_else(|| super::window::CANCELLED.to_owned())?
            } else {
                false
            };
            // No drive is formatted while the item changes (DEV-012).
            let _writing = match &opener {
                Some(opener) => Some(opener.hold_write()?),
                None => None,
            };
            // "This folder only" changes nothing: a folder keeps its own
            // bits whatever its Read-only says.
            if !self.is_folder || reaches_inside {
                let request = PermissionRequest {
                    mode: ModeChange::ReadOnlyFiles(read_only),
                    owner: None,
                    group: None,
                    recursive: reaches_inside,
                };
                // Backups inside a folder are left alone too.
                let protected = self.versions.protected_locations();
                let applied = apply_outside_in_background(uri, request, Cancellation::new(), protected).await;
                // One that stops inside a folder may have changed some files there.
                if let Some(window) = window.as_ref().filter(|_| applied.has_changed) {
                    window.note_properties_changed();
                }
                applied.result.map_err(|error| error.to_string())?;
            }
            if self.is_folder {
                // A box changed while the change was made stays to apply.
                if self.folder_read_only.get() == submitted {
                    self.show_folder_read_only(ReadOnly::Unchanged);
                }
            } else {
                self.read_only_now.set(Some(read_only));
            }
        }
        let wanted = self.wanted_name();
        let original = self.original_name.borrow().clone();
        let relisted = self.listed.get() && wanted != original && self.hidden.is_active();
        let listing_change = self.listing_change();
        let listing = listing_change.or(relisted.then_some(true));
        if wanted != original {
            let Some(opener) = opener else {
                return Err(ox_core::i18n::gettext(
                    "The window that opened these properties is closed.",
                ));
            };
            let uri = self.uri.borrow().clone();
            // Asked of the current name: a rename can give a link a known
            // type's extension, or take it away.
            let has_no_extension = self.is_folder
                || self.links_to_folder
                || (self.is_link && ox_core::entry::known_extension(&original).is_none());
            let parent = window.as_ref().map_or_else(
                || opener.clone().upcast::<gtk::Window>(),
                |window| window.clone().upcast(),
            );
            // The name and Hidden wait while the rename runs, so they show
            // what it made rather than losing an edit made meanwhile.
            let (editable, can_hide) = (self.name.is_editable(), self.hidden.is_sensitive());
            self.name.set_editable(false);
            self.hidden.set_sensitive(false);
            let renaming = opener
                .rename_item_at(&parent, &uri, &original, &wanted, has_no_extension)
                .await;
            self.name.set_editable(editable);
            self.hidden.set_sensitive(can_hide);
            if !renaming? {
                // No to the extension question keeps the old name, which
                // the field and Hidden show again, as No ends a rename in
                // place; the other changes still apply.
                self.is_updating.set(true);
                self.name.set_text(self.shown(&original));
                self.hidden
                    .set_active(original.starts_with('.') || self.listed.get());
                self.is_updating.set(false);
                return Ok(());
            }
            self.show_renamed(window.as_ref(), &uri, &wanted, listing == Some(true));
        }
        if let Some(hide) = listing {
            let (has_written, listed) = self
                .list_as_hidden(window.as_ref(), (wanted, original), hide)
                .await;
            // A list that only follows the rename is not a change of its own,
            // nor is one that another program had changed as wanted.
            if let Some(window) = window
                .as_ref()
                .filter(|_| has_written && listing_change.is_some())
            {
                window.note_properties_changed();
            }
            listed?;
        }
        Ok(())
    }
}

/// Lists the item at `uri`, named `name` now and `old_name` before any
/// rename, in the `.hidden` list at `list`, or takes it off, for `hide`.
fn write_listing(
    versions: &PreviousVersions,
    uri: &str,
    list: &std::path::Path,
    (name, old_name): (&str, &str),
    hide: bool,
) -> (bool, Result<(), String>) {
    // A location registered as a previous version since the window opened
    // is never changed (PROP-024).
    if let Err(refusal) = versions.check_writable(uri) {
        return (false, Err(refusal.to_string()));
    }
    let mut has_written = false;
    // The old name's line goes either way: a listed item renamed in the
    // name field stays hidden under its new name.
    let mut set = |name: &str, hide: bool| {
        // The list may be a link into one, too.
        let may_change = |uri: &str| {
            versions
                .check_writable(uri)
                .map_err(|refusal| refusal.to_string())
        };
        set_listed(list, name, hide, &may_change).map(|is_written| {
            has_written |= is_written;
        })
    };
    // One that is to be listed under its old name still is: nothing to do.
    let old_goes = name != old_name || !hide;
    let listing = if old_goes { set(old_name, false) } else { Ok(()) }.and_then(|()| set(name, hide));
    let listing = listing.map_err(|error| {
        ox_core::i18n::format_message(
            "The item could not be hidden or shown. {error}",
            &[("error", &error.to_string())],
        )
    });
    (has_written, listing)
}

impl Pending for GeneralEdits {
    fn has_changes(&self) -> bool {
        self.wanted_name() != *self.original_name.borrow()
            || self.read_only_change().is_some()
            || self.listing_change().is_some()
    }

    fn apply(self: Rc<Self>) -> ApplyFuture {
        Box::pin(self.apply_now())
    }
}
