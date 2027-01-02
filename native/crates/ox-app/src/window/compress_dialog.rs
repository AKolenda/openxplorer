// SPDX-License-Identifier: AGPL-3.0-only
//! Compress to › Additional options (ARC-023): the Create archive
//! dialog, laid out as Windows 11's. From the top: the heading, the
//! archive's whole path with Browse…, the archive format, its compression
//! method and level, the link check boxes, and Create and Cancel.
//! Choosing a format or a method changes the path's ending. Only what the
//! app writes is offered: ZIP (deflated), 7z (LZMA2) and TAR, plain or
//! compressed with gzip, bzip2 or XZ. While Settings says so, a password
//! typed twice protects a ZIP or 7z (see `archive_password`); the fields
//! are grayed and empty for a TAR, which can't have one, and Windows'
//! dialog has neither. Links are never kept, so the link check boxes show
//! grayed and clear. A taken name is refused in the dialog; nothing is
//! replaced, and Undo takes the new archive away again.

use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::archive::{ArchiveError, ArchivePassword, CompressionRequest, CreatedArchive, ZipCompressor};
use ox_core::location::{field_text, normalise_shown, parent_location, validate_name, ItemKind};
use ox_core::ops::CreatedItem;
use ox_core::transfer::Cancellation;

use crate::archive_view::{compressed_file_name, left_out_text, ZIP_ENDING};
use crate::dialog::{check_row, DialogFrame, DialogWidth};

use super::archive_password::{chosen_password, password_field, CONFIRM_LABEL};
use super::transfer_panel::TransferKind;
use super::{BrowserWindow, ButtonStyle};

/// The heading.
const HEADING: &str = crate::i18n::message_id("Select a destination and create archive");
/// What the dialog is called by assistive technologies.
const ACCESSIBLE_NAME: &str = crate::i18n::message_id("Create archive");
/// The method of a TAR that is not compressed.
const NO_COMPRESSION: &str = crate::i18n::message_id("None");

/// An archive format the app writes, with its compression methods and
/// the ending each gives the archive.
struct Format {
    label: &'static str,
    methods: &'static [(&'static str, &'static str)],
}

/// The formats offered, in the drop-down's order.
const FORMATS: [Format; 3] = [
    Format {
        label: "zip",
        methods: &[("Deflate", ".zip")],
    },
    Format {
        label: "7z",
        methods: &[("LZMA2", ".7z")],
    },
    Format {
        label: "tar",
        methods: &[
            (NO_COMPRESSION, ".tar"),
            ("GZip", ".tar.gz"),
            ("BZip2", ".tar.bz2"),
            ("XZ", ".tar.xz"),
        ],
    },
];

/// The archive endings a path loses when the format or method changes,
/// longer ones first.
const KNOWN_ENDINGS: [&str; 9] = [
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".tar", ".zip", ".7z",
];

/// The format that can't have a password.
const TAR_FORMAT: &str = "tar";
/// The label of the new archive's password field.
const PASSWORD_LABEL: &str = crate::i18n::message_id("Password (optional):");

/// The level the slider starts at, the formats' usual default.
const DEFAULT_LEVEL: f64 = 6.0;

/// The controls whose values make the request.
#[derive(Clone)]
struct CreateArchiveControls {
    path: gtk::Entry,
    format: gtk::DropDown,
    method: gtk::DropDown,
    level: gtk::Scale,
    /// The password and its confirmation, while Settings offers them.
    password: Option<(gtk::PasswordEntry, gtk::PasswordEntry)>,
}

impl CreateArchiveControls {
    /// The method chosen, as (label, ending).
    fn method(&self) -> (&'static str, &'static str) {
        let format = FORMATS
            .get(self.format.selected() as usize)
            .unwrap_or(&FORMATS[0]);
        *format
            .methods
            .get(self.method.selected() as usize)
            .unwrap_or(&format.methods[0])
    }

    /// The password typed for the archive, `None` when there is none.
    ///
    /// # Errors
    ///
    /// The message to show when the two fields differ.
    fn password(&self) -> Result<Option<ArchivePassword>, &'static str> {
        match &self.password {
            Some((field, confirm)) if field.is_sensitive() => chosen_password(&field.text(), &confirm.text()),
            _ => Ok(None),
        }
    }

    /// Clears the password fields, so none stays in a closed dialog.
    fn forget_password(&self) {
        for field in self.password.iter().flat_map(|(field, confirm)| [field, confirm]) {
            field.set_text("");
        }
    }

    /// Offers the chosen format's methods, the first chosen, and the
    /// password fields only for a format that can have a password.
    fn offer_methods(&self) {
        let format = FORMATS
            .get(self.format.selected() as usize)
            .unwrap_or(&FORMATS[0]);
        let can_have_password = format.label != TAR_FORMAT;
        for field in self.password.iter().flat_map(|(field, confirm)| [field, confirm]) {
            if !can_have_password {
                field.set_text("");
            }
            field.set_sensitive(can_have_password);
        }
        let labels: Vec<String> = format
            .methods
            .iter()
            .map(|(label, _)| ox_core::i18n::gettext(label))
            .collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.method.set_model(Some(&gtk::StringList::new(&labels)));
        self.method.set_selected(0);
        self.follow_method();
    }

    /// Gives the path the chosen method's ending, and grays out the level
    /// for a TAR that is not compressed.
    fn follow_method(&self) {
        let (label, ending) = self.method();
        self.path.set_text(&with_ending(&self.path.text(), ending));
        self.level.set_sensitive(label != NO_COMPRESSION);
    }
}

impl BrowserWindow {
    /// Asks where and how to archive the selection.
    pub(super) fn ask_compress_to(&self) {
        let selected = self.folder_pane().model().selected_items();
        let (Some(first), Some(folder)) = (selected.first(), self.current_uri()) else {
            return;
        };
        let uris: Vec<String> = selected.iter().map(|item| item.entry().uri.clone()).collect();
        self.ask_compress(uris, &folder, &first.entry().name);
    }

    /// Shows the Create archive dialog for `uris` in `folder`, suggesting
    /// an archive named after `first_name` beside them.
    pub(super) fn ask_compress(&self, uris: Vec<String>, folder: &str, first_name: &str) {
        let suggested = compressed_file_name(first_name, ZIP_ENDING)
            .next()
            .unwrap_or_default();
        let frame = DialogFrame::new(ox_core::i18n::gettext_static(HEADING), DialogWidth::Standard);
        frame.add_css_class("create-archive");
        frame.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
            ACCESSIBLE_NAME,
        ))]);
        let body = frame.body();
        let path = path_field(&body, &location_text(folder, &suggested));
        let asks_password = self.context().settings_data().preferences.ask_archive_password;
        // Create and the frame hold the controls, whose own handlers hold
        // them weakly.
        let controls = Rc::new(archive_fields(&frame, &path, asks_password));
        controls.offer_methods();
        controls.format.connect_selected_notify(glib::clone!(
            #[weak]
            controls,
            move |_| controls.offer_methods()
        ));
        controls.method.connect_selected_notify(glib::clone!(
            #[weak]
            controls,
            move |_| controls.follow_method()
        ));
        let create = frame.add_button(&ox_core::i18n::gettext("Create"), ButtonStyle::Accent);
        frame.add_closing_button(&ox_core::i18n::gettext("Cancel"), ButtonStyle::Bordered, || {});
        // No password stays in a closed dialog, however it closed.
        frame.connect_closed(glib::clone!(
            #[strong]
            controls,
            move |_| controls.forget_password()
        ));
        create.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            frame,
            #[strong]
            controls,
            move |_| {
                let password = match controls.password() {
                    Ok(password) => password,
                    Err(message) => {
                        frame.show_error(message);
                        return;
                    }
                };
                match archive_request(&controls, &uris) {
                    Ok(request) => {
                        #[expect(
                            clippy::cast_possible_truncation,
                            clippy::cast_sign_loss,
                            reason = "the slider runs from 1 to 9 in whole steps"
                        )]
                        let level = controls.level.value().round() as u32;
                        window.compress_to(request, &frame, level, password);
                    }
                    Err(message) => frame.show_error(&message),
                }
            }
        ));
        path.connect_activate(glib::clone!(
            #[weak]
            create,
            move |_| create.emit_clicked()
        ));
        self.present_window_dialog(&frame);
        path.grab_focus();
    }

    /// Compresses as `request` says, encrypted with `password` when there
    /// is one; a taken name keeps `frame` open with the reason, anything
    /// else closes it and reports in the folder.
    fn compress_to(
        &self,
        request: CompressionRequest,
        frame: &DialogFrame,
        level: u32,
        password: Option<ArchivePassword>,
    ) {
        if !self.may_start_archive_operation() {
            return;
        }
        let cancel = Cancellation::new();
        if !self.claim_transfer_panel(
            TransferKind::Archive,
            ox_core::i18n::gettext_static("Preparing compression…"),
            &cancel,
        ) {
            return;
        }
        self.update_archive_actions();
        let asker = self.failure_asker(&cancel);
        let mut compressor = ZipCompressor::new()
            .with_level(level)
            .with_write_guard(self.context().write_guard())
            .with_progress(self.progress_reporter(&cancel))
            .with_failure_question(move |item| asker.ask(item));
        if let Some(password) = password {
            compressor = compressor.with_password(password);
        }
        self.describe_compression(&cancel, &request);
        let folder = request.destination_uri.clone();
        let frame = frame.downgrade();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let created = compressor.compress_in_background(request, cancel).await;
                window.finish_archive_operation();
                let frame = frame.upgrade();
                match (created, frame) {
                    (Err(ArchiveError::ArchiveExists), Some(frame)) => {
                        frame.show_error(&ArchiveError::ArchiveExists.to_string());
                    }
                    (outcome, frame) => {
                        if let Some(frame) = frame {
                            frame.close();
                        }
                        // Windows Explorer says nothing after Cancel.
                        if outcome.as_ref().is_err_and(ArchiveError::is_cancelled) {
                            return;
                        }
                        if let Ok(created) = &outcome {
                            window.remember_created_archive(created);
                        }
                        let left_out = outcome.as_ref().ok().and_then(left_out_text);
                        let outcome = outcome
                            .map(|_| String::new())
                            .map_err(|error| crate::archive_view::compression_failure_text(&error));
                        window.report_in_folder(&folder, outcome, crate::archive_view::COMPRESSION_STOPPED);
                        // An archive that lacks selected items says so (ARC-023).
                        if let Some(text) = left_out {
                            window.show_result_dialog(
                                &ox_core::i18n::gettext(crate::archive_view::ITEMS_LEFT_OUT),
                                &text,
                            );
                        }
                    }
                }
            }
        ));
    }

    /// Lets Undo take `created` away again, to the Recycle Bin.
    fn remember_created_archive(&self, created: &CreatedArchive) {
        let item = CreatedItem {
            uri: created.uri.clone(),
            kind: ItemKind::File,
        };
        self.context().record_operation(item.undo_record());
    }
}

/// The request for the archive the dialog's controls describe: the path
/// in the field, given the chosen method's ending when it has none.
fn archive_request(controls: &CreateArchiveControls, uris: &[String]) -> Result<CompressionRequest, String> {
    let (_, ending) = controls.method();
    let typed = controls.path.text().trim().to_owned();
    if typed.is_empty() {
        return Err(ox_core::i18n::gettext("Enter where to create the archive."));
    }
    let path = with_method_ending(&typed, ending);
    let home = glib::home_dir();
    let uri = normalise_shown(&path, None, Path::new(&home)).map_err(|error| error.to_string())?;
    let folder =
        parent_location(&uri).ok_or_else(|| ox_core::i18n::gettext("Enter where to create the archive."))?;
    let name = gio::File::for_uri(&uri).basename().unwrap_or_default();
    // Never created under another name than the one typed.
    let name = name.to_str().map(str::to_owned).ok_or_else(|| {
        ox_core::i18n::gettext("This name contains characters that can't be read. Rename it, then try again.")
    })?;
    validate_name(&name).map_err(|error| error.to_string())?;
    Ok(CompressionRequest {
        uris: uris.to_vec(),
        destination_uri: folder,
        archive_name: name,
    })
}

/// Whether the file name in `path` ends with the archive ending `known`,
/// in any case, and is more than that ending: a name such as `.tgz` is
/// only a name.
fn has_ending(path: &str, known: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).as_bytes();
    name.len() > known.len() && name[name.len() - known.len()..].eq_ignore_ascii_case(known.as_bytes())
}

/// `path` with its archive ending, if any, replaced by `ending`.
fn with_ending(path: &str, ending: &str) -> String {
    let stem = KNOWN_ENDINGS
        .iter()
        .find(|known| has_ending(path, known))
        .map_or(path, |known| &path[..path.len() - known.len()]);
    format!("{stem}{ending}")
}

/// The path Create writes for the typed `path` with the chosen method's
/// `ending`: kept when it already ends so, or in that ending's short
/// form (`.tgz` for `.tar.gz`, `.tbz2` for `.tar.bz2`), which the
/// compressor writes the same way; else the ending the format or method
/// gives, in place of another archive ending, so `Notes.tgz` is never
/// written as `Notes.tgz.tar.gz`.
fn with_method_ending(path: &str, ending: &str) -> String {
    let short = match ending {
        ".tar.gz" => Some(".tgz"),
        ".tar.bz2" => Some(".tbz2"),
        _ => None,
    };
    if has_ending(path, ending) || short.is_some_and(|short| has_ending(path, short)) {
        path.to_owned()
    } else {
        with_ending(path, ending)
    }
}

/// How the field shows the archive `name` in `folder`: a local path, or
/// the location's address ([`field_text`]).
fn location_text(folder: &str, name: &str) -> String {
    field_text(&gio::File::for_uri(folder).child(name).uri())
}

/// A field label, as the other dialogs' (`field-label`).
fn field_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["field-label"])
        .build()
}

/// "Files will be added to this archive:" with the path and Browse….
fn path_field(body: &gtk::Box, text: &str) -> gtk::Entry {
    let caption = field_label(&ox_core::i18n::gettext("Files will be added to this archive:"));
    let entry = gtk::Entry::builder().text(text).hexpand(true).build();
    entry.update_relation(&[gtk::accessible::Relation::LabelledBy(&[caption.upcast_ref()])]);
    caption.set_mnemonic_widget(Some(&entry));
    let browse = gtk::Button::with_label(&ox_core::i18n::gettext("Browse…"));
    browse.add_css_class(ButtonStyle::Bordered.css_class());
    // Drawn as the Extract dialog's Browse…, as tall as the field.
    browse.add_css_class("extract-browse");
    browse.set_valign(gtk::Align::Center);
    browse.connect_clicked(glib::clone!(
        #[weak]
        entry,
        move |button| pick_archive_into(button, &entry)
    ));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&entry);
    row.append(&browse);
    body.append(&caption);
    body.append(&row);
    entry
}

/// The fields under the archive's `path`: its format, method and level,
/// its password when Settings `asks_password`, and the link check boxes.
/// Windows' dialog lists its fields one under the other. With the
/// password's two more, paired fields share a row, so the dialog still
/// fits without scrolling.
fn archive_fields(frame: &DialogFrame, path: &gtk::Entry, asks_password: bool) -> CreateArchiveControls {
    let body = frame.body();
    let (format_column, method_column) = if asks_password {
        frame.add_css_class("with-password");
        columns(&body)
    } else {
        (body.clone(), body.clone())
    };
    let format_labels: Vec<&str> = FORMATS.iter().map(|format| format.label).collect();
    let format = labelled_dropdown(
        &format_column,
        &ox_core::i18n::gettext("Archive format:"),
        &format_labels,
    );
    let method = labelled_dropdown(
        &method_column,
        &ox_core::i18n::gettext("Compression method:"),
        &[],
    );
    if asks_password {
        for dropdown in [&format, &method] {
            dropdown.set_halign(gtk::Align::Fill);
        }
    }
    let level = level_slider(&body);
    let password = asks_password.then(|| password_fields(&body));
    let links = if asks_password {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        row.add_css_class("link-checks");
        body.append(&row);
        row
    } else {
        body
    };
    for label in [
        ox_core::i18n::gettext("Retain symbolic links"),
        ox_core::i18n::gettext("Retain hard links"),
    ] {
        let check = check_row(&label, false);
        check.set_sensitive(false);
        links.append(&check);
    }
    CreateArchiveControls {
        path: path.clone(),
        format,
        method,
        level,
        password,
    }
}

/// Two columns of equal width side by side in `body`.
fn columns(body: &gtk::Box) -> (gtk::Box, gtk::Box) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.set_homogeneous(true);
    let start = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let end = gtk::Box::new(gtk::Orientation::Vertical, 0);
    row.append(&start);
    row.append(&end);
    body.append(&row);
    (start, end)
}

/// A drop-down of `labels` under the label `text`.
fn labelled_dropdown(body: &gtk::Box, text: &str, labels: &[&str]) -> gtk::DropDown {
    let caption = field_label(text);
    let dropdown = gtk::DropDown::from_strings(labels);
    dropdown.set_halign(gtk::Align::Start);
    dropdown.set_size_request(220, -1);
    dropdown.update_relation(&[gtk::accessible::Relation::LabelledBy(&[caption.upcast_ref()])]);
    body.append(&caption);
    body.append(&dropdown);
    dropdown
}

/// "Compression level:", a slider from 1 to 9 with a tick at each step,
/// "Faster" under its start and "Smaller" under its end.
fn level_slider(body: &gtk::Box) -> gtk::Scale {
    let caption = field_label(&ox_core::i18n::gettext("Compression level:"));
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 1.0, 9.0, 1.0);
    scale.set_value(DEFAULT_LEVEL);
    scale.set_draw_value(false);
    scale.set_round_digits(0);
    for step in 1..=9 {
        scale.add_mark(f64::from(step), gtk::PositionType::Bottom, None);
    }
    scale.update_relation(&[gtk::accessible::Relation::LabelledBy(&[caption.upcast_ref()])]);
    let ends = gtk::CenterBox::new();
    let faster = gtk::Label::new(Some(&ox_core::i18n::gettext("Faster")));
    let smaller = gtk::Label::new(Some(&ox_core::i18n::gettext("Smaller")));
    for label in [&faster, &smaller] {
        label.add_css_class("quiet-level");
    }
    ends.set_start_widget(Some(&faster));
    ends.set_end_widget(Some(&smaller));
    body.append(&caption);
    body.append(&scale);
    body.append(&ends);
    scale
}

/// "Password (optional):" and "Confirm password:", each a password field
/// under its label, side by side.
fn password_fields(body: &gtk::Box) -> (gtk::PasswordEntry, gtk::PasswordEntry) {
    let (start, end) = columns(body);
    let labelled = |body: &gtk::Box, label: &'static str| {
        let text = ox_core::i18n::gettext_static(label);
        let caption = field_label(text);
        let field = password_field(text);
        caption.set_mnemonic_widget(Some(&field));
        body.append(&caption);
        body.append(&field);
        field
    };
    (labelled(&start, PASSWORD_LABEL), labelled(&end, CONFIRM_LABEL))
}

/// Lets the user choose where to save the archive, starting at the folder
/// and name the field shows, and writes the chosen path into `entry`.
fn pick_archive_into(button: &gtk::Button, entry: &gtk::Entry) {
    let picker = gtk::FileDialog::builder()
        .title(ox_core::i18n::gettext("Select a destination"))
        .modal(true)
        .build();
    let typed = entry.text();
    let home = glib::home_dir();
    if let Ok(uri) = normalise_shown(&typed, None, Path::new(&home)) {
        let file = gio::File::for_uri(&uri);
        if let Some(name) = file.basename() {
            picker.set_initial_name(Some(&name.to_string_lossy()));
        }
        // Only a local folder is checked here, on the main thread; a share
        // could take long to answer.
        let folder = file.parent().filter(|folder| {
            folder.uri().starts_with("file://")
                && folder.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                    == gio::FileType::Directory
        });
        if let Some(folder) = folder {
            picker.set_initial_folder(Some(&folder));
        }
    }
    let window = button.root().and_downcast::<gtk::Window>();
    picker.save(
        window.as_ref(),
        gio::Cancellable::NONE,
        glib::clone!(
            #[weak]
            entry,
            move |chosen| {
                if let Ok(file) = chosen {
                    entry.set_text(&field_text(&file.uri()));
                }
            }
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: ARC-023
    #[test]
    fn the_ending_follows_the_format_and_method() {
        assert_eq!(with_ending("/a/Notes 2.zip", ".tar.gz"), "/a/Notes 2.tar.gz");
        assert_eq!(with_ending("/a/Notes 2.TAR.GZ", ".zip"), "/a/Notes 2.zip");
        assert_eq!(with_ending("/a/report.txt", ".tar"), "/a/report.txt.tar");
        assert_eq!(with_ending(".zip", ".tar"), ".zip.tar");
    }

    /// parity: ARC-023
    #[test]
    fn create_keeps_a_typed_ending_of_the_chosen_method() {
        assert_eq!(with_method_ending("/a/Site.tgz", ".tar.gz"), "/a/Site.tgz");
        assert_eq!(with_method_ending("/a/Site.TBZ2", ".tar.bz2"), "/a/Site.TBZ2");
        assert_eq!(with_method_ending("/a/Site.tar.xz", ".tar.xz"), "/a/Site.tar.xz");
        assert_eq!(with_method_ending("/a/Site.tgz", ".tar.xz"), "/a/Site.tar.xz");
        assert_eq!(with_method_ending("/a/Site.zip", ".tar"), "/a/Site.tar");
        assert_eq!(with_method_ending("/a/Site", ".zip"), "/a/Site.zip");
        assert_eq!(with_method_ending("/a/.tgz", ".tar.gz"), "/a/.tgz.tar.gz");
    }
}
