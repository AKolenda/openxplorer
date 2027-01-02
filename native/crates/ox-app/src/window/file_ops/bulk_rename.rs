// SPDX-License-Identifier: AGPL-3.0-only
//! Bulk rename… (OPS-053): a power tool Windows 11 File Explorer lacks,
//! for several selected items, while Settings › Files & folders "Offer
//! Bulk Rename for multiple selected items" is on (off in Pure Windows
//! mode). F2 stays Windows' numbered rename ([`super::numbered_rename`]).
//!
//! The dialog, 740 pixels wide, has the controls on the left: the
//! template with chips that insert `{name}`, `{ext}`, `{n:03}` and
//! `{date}`, the first number and the step, find and replace with
//! "Regular expression" and "Match case", what they apply to, the case
//! change, and the prefix and suffix ([`ox_core::ops::BulkRenamePlan`]).
//! On the right a live preview lists each item's name and new name: an
//! unchanged name muted, a new one in the accent colour, and one that
//! cannot be given in the error colour with the reason as its tooltip,
//! under "N conflicts". Rename is disabled while a name conflicts, the
//! template or the pattern is not valid, or nothing changes. The renames
//! run as the window's one operation, the renamed items are selected
//! afterwards, and Undo renames the whole batch back as one step.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use ox_core::entry::Entry;
use ox_core::ops::{
    folder_names, folder_of, rename_bulk, BulkItem, BulkPreview, BulkRename, BulkRenamePlan, CaseChange,
    FolderNames, NamePart, DEFAULT_BULK_TEMPLATE,
};
use ox_core::transfer::Cancellation;

use super::rename::has_no_extension;
use super::running::FinishedOperation;
use super::unfinished::mark_folders_of;
use super::FileCommand;
use crate::dialog::{check_row, DialogFrame, DialogWidth};
use crate::window::{BrowserWindow, ButtonStyle};

/// The dialog's heading.
const TITLE: &str = crate::i18n::message_id("Bulk rename");

/// The panel's label while the items are renamed.
const RENAMING: &str = crate::i18n::message_id("Renaming items…");

/// The tokens the chips insert into the template.
const TOKENS: [&str; 4] = ["{name}", "{ext}", "{n:03}", "{date}"];

/// The parts find and replace and the case change apply to, in the
/// drop-down's order.
const PARTS: [(NamePart, &str); 3] = [
    (NamePart::Name, crate::i18n::message_id("Name")),
    (NamePart::Extension, crate::i18n::message_id("Extension")),
    (NamePart::Whole, crate::i18n::message_id("Name and extension")),
];

/// The case changes, in the drop-down's order.
const CASES: [(CaseChange, &str); 5] = [
    (CaseChange::Unchanged, crate::i18n::message_id("Unchanged")),
    (CaseChange::Lower, crate::i18n::message_id("lowercase")),
    (CaseChange::Upper, crate::i18n::message_id("UPPERCASE")),
    (CaseChange::Title, crate::i18n::message_id("Title Case")),
    (CaseChange::Sentence, crate::i18n::message_id("Sentence case")),
];

/// The highest first number and step the fields take.
const MAX_NUMBER: f64 = 999_999.0;

/// The width of the controls' column, in pixels.
const CONTROLS_WIDTH: i32 = 280;

/// The preview's height, so the dialog is about 540 pixels tall.
const PREVIEW_HEIGHT: i32 = 360;

/// The CSS classes of a preview name: unchanged, changed and conflicting.
const UNCHANGED_CLASS: &str = "bulk-unchanged";
const CHANGED_CLASS: &str = "bulk-changed";
const CONFLICT_CLASS: &str = "bulk-conflict";

/// The dialog's controls, which make up the plan.
#[derive(Clone)]
pub(in crate::window) struct BulkRenameControls {
    pub(in crate::window) template: gtk::Entry,
    pub(in crate::window) start: gtk::SpinButton,
    pub(in crate::window) step: gtk::SpinButton,
    pub(in crate::window) find: gtk::Entry,
    pub(in crate::window) replace: gtk::Entry,
    pub(in crate::window) use_regex: gtk::CheckButton,
    pub(in crate::window) match_case: gtk::CheckButton,
    pub(in crate::window) part: gtk::DropDown,
    pub(in crate::window) case: gtk::DropDown,
    pub(in crate::window) prefix: gtk::Entry,
    pub(in crate::window) suffix: gtk::Entry,
}

impl BulkRenameControls {
    /// The plan the controls describe.
    fn plan(&self) -> BulkRenamePlan {
        let selected = |dropdown: &gtk::DropDown| usize::try_from(dropdown.selected()).unwrap_or(0);
        BulkRenamePlan {
            template: self.template.text().to_string(),
            start: u32::try_from(self.start.value_as_int()).unwrap_or(0),
            step: u32::try_from(self.step.value_as_int()).unwrap_or(1),
            find: self.find.text().to_string(),
            replace: self.replace.text().to_string(),
            use_regex: self.use_regex.is_active(),
            match_case: self.match_case.is_active(),
            part: PARTS
                .get(selected(&self.part))
                .map_or(NamePart::Name, |(part, _)| *part),
            case: CASES
                .get(selected(&self.case))
                .map_or(CaseChange::Unchanged, |(case, _)| *case),
            prefix: self.prefix.text().to_string(),
            suffix: self.suffix.text().to_string(),
        }
    }
}

/// What the open dialog shows and reads, for tests.
#[cfg_attr(not(test), expect(dead_code, reason = "the tests read the open dialog"))]
pub(in crate::window) struct BulkRenameDialog {
    /// Its controls.
    pub(in crate::window) controls: BulkRenameControls,
    /// Rename.
    pub(in crate::window) rename: gtk::Button,
    /// "N conflicts", or how many items get a new name.
    pub(in crate::window) summary: gtk::Label,
    /// The preview shown, its rows by index.
    pub(in crate::window) preview: Rc<RefCell<BulkPreview>>,
}

/// The items, the names in their folders and the preview, shared by the
/// dialog's handlers.
struct Previewer {
    items: Vec<BulkItem>,
    existing: RefCell<FolderNames>,
    /// Whether `existing` has been listed: until then Rename waits, so no
    /// name the listing would refuse is given.
    listed: std::cell::Cell<bool>,
    windows_names: bool,
    preview: Rc<RefCell<BulkPreview>>,
    rows: gtk::StringList,
    controls: BulkRenameControls,
    rename: gtk::Button,
    summary: gtk::Label,
    frame: DialogFrame,
}

impl Previewer {
    /// Builds the preview of the controls' plan and shows it.
    fn refresh(&self) {
        let plan = self.controls.plan();
        let built = plan.preview(&self.items, &self.existing.borrow(), self.windows_names);
        let count = self.rows.n_items();
        match built {
            Ok(preview) => {
                self.frame.show_error("");
                let conflicts = preview.conflicts;
                let changed = preview.changed();
                self.summary.set_text(&summary_text(conflicts, changed));
                self.summary.set_css_classes(if conflicts > 0 {
                    &["bulk-summary", CONFLICT_CLASS]
                } else {
                    &["bulk-summary"]
                });
                self.rename
                    .set_sensitive(self.listed.get() && conflicts == 0 && changed > 0);
                self.preview.replace(preview);
            }
            Err(refusal) => {
                // The names stay as they were last shown; Rename waits.
                self.frame.show_error(&refusal.to_string());
                self.summary.set_text("");
                self.rename.set_sensitive(false);
            }
        }
        // New row objects, so the view binds every row again: told that
        // the same objects changed, it keeps the rows it shows.
        let numbers: Vec<String> = (0..count).map(|index| index.to_string()).collect();
        let numbers: Vec<&str> = numbers.iter().map(String::as_str).collect();
        self.rows.splice(0, count, &numbers);
    }
}

/// "3 conflicts", or "5 items will be renamed".
fn summary_text(conflicts: usize, changed: usize) -> String {
    // Literal messages in each branch, so tools/i18n.py extracts both pairs.
    let (text, count) = if conflicts > 0 {
        let count = u64::try_from(conflicts).unwrap_or(u64::MAX);
        (
            ox_core::i18n::ngettext("{count} conflict", "{count} conflicts", count),
            count,
        )
    } else {
        let count = u64::try_from(changed).unwrap_or(u64::MAX);
        let text = ox_core::i18n::ngettext(
            "{count} item will be renamed",
            "{count} items will be renamed",
            count,
        );
        (text, count)
    };
    text.replace("{count}", &count.to_string())
}

impl BrowserWindow {
    /// Whether Settings offers Bulk rename for several selected items
    /// (`advancedBulkRename`, OPS-053), read each time it is asked.
    pub(crate) fn offers_bulk_rename(&self) -> bool {
        self.context().settings_data().preferences.advanced_bulk_rename
    }

    /// Bulk rename… and Ctrl+Shift+F2: opens the "Bulk rename" dialog for
    /// the several selected items; nothing with one item or none
    /// selected, or while Settings does not offer it.
    pub(crate) fn bulk_rename_selection(&self) {
        if !self.offers_bulk_rename() || !self.allows(FileCommand::Rename) || self.refuses_writes() {
            return;
        }
        let selected = self.folder_pane().model().selected_items();
        if selected.len() < 2 {
            return;
        }
        let entries: Vec<Entry> = selected.iter().map(|item| item.entry().clone()).collect();
        self.open_bulk_rename(&entries);
    }

    /// Shows the "Bulk rename" dialog for `entries`, in the order shown.
    pub(in crate::window) fn open_bulk_rename(&self, entries: &[Entry]) -> BulkRenameDialog {
        let items: Vec<BulkItem> = entries
            .iter()
            .map(|entry| BulkItem {
                uri: entry.uri.clone(),
                name: entry.name.clone(),
                // A shortcut's name, like a folder's, has no extension.
                is_dir: has_no_extension(entry),
                modified: entry.modified,
            })
            .collect();
        let frame = DialogFrame::new(ox_core::i18n::gettext_static(TITLE), DialogWidth::BulkRename);
        frame.add_css_class("bulk-rename");
        let message = ox_core::i18n::format_message(
            "Rename the {len} selected items:",
            &[("len", &items.len().to_string())],
        );
        frame.set_message(&message);
        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        let (controls_box, controls) = controls_column();
        columns.append(&controls_box);
        let preview = Rc::new(RefCell::new(BulkPreview::default()));
        let rows = gtk::StringList::new(&[]);
        let numbers: Vec<String> = (0..items.len()).map(|index| index.to_string()).collect();
        rows.splice(0, 0, &numbers.iter().map(String::as_str).collect::<Vec<_>>());
        let (preview_box, summary) = preview_column(&rows, &preview);
        columns.append(&preview_box);
        frame.body().append(&columns);
        let rename = frame.add_button(&ox_core::i18n::gettext("Rename"), ButtonStyle::Accent);
        rename.set_sensitive(false);
        let cancel_listing = Cancellation::new();
        frame.add_closing_button(&ox_core::i18n::gettext("Cancel"), ButtonStyle::Bordered, || {});
        frame.connect_closed(glib::clone!(
            #[strong]
            cancel_listing,
            move |_| cancel_listing.cancel()
        ));
        let previewer = Rc::new(Previewer {
            items,
            existing: RefCell::default(),
            listed: std::cell::Cell::new(false),
            windows_names: !self
                .context()
                .settings_data()
                .preferences
                .allow_linux_name_characters,
            preview: preview.clone(),
            rows,
            controls: controls.clone(),
            rename: rename.clone(),
            summary: summary.clone(),
            frame: frame.clone(),
        });
        // The handlers hold the previewer weakly; the open dialog keeps it
        // until it closes.
        let kept = RefCell::new(Some(previewer.clone()));
        frame.connect_closed(move |_| {
            kept.take();
        });
        follow_controls(&controls, &previewer);
        previewer.refresh();
        // The names in the items' folders, for the check against items
        // outside the batch, listed off the main thread.
        let mut folders: Vec<String> = previewer.items.iter().map(|item| folder_of(&item.uri)).collect();
        folders.sort();
        folders.dedup();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            previewer,
            async move {
                let names = folder_names(folders, cancel_listing).await;
                previewer.existing.replace(names);
                previewer.listed.set(true);
                previewer.refresh();
            }
        ));
        rename.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            previewer,
            move |_| {
                let Some(renames) = previewer.preview.borrow().renames() else {
                    return;
                };
                if renames.is_empty() {
                    return;
                }
                previewer.frame.close();
                glib::spawn_future_local(async move { window.run_bulk_rename(renames).await });
            }
        ));
        self.present_window_dialog(&frame);
        controls.template.grab_focus();
        BulkRenameDialog {
            controls,
            rename,
            summary,
            preview,
        }
    }

    /// Renames as `renames` say, as the window's one operation, and
    /// reports it.
    async fn run_bulk_rename(&self, renames: Vec<BulkRename>) {
        let Some(context) = self.begin_operation(ox_core::i18n::gettext_static(RENAMING)) else {
            return;
        };
        // Their players stop before the files are renamed.
        let uris: Vec<String> = renames.iter().map(|rename| rename.uri.clone()).collect();
        let _players = crate::media_player::hold_players_within(&uris).await;
        let mark = mark_folders_of(&uris);
        let outcome = rename_bulk(&renames, &context).await;
        drop(mark);
        self.end_operation();
        let finished = outcome.map(|outcome| FinishedOperation {
            undo: outcome.undo,
            select_after: outcome.created,
        });
        self.conclude_operation(finished).await;
    }
}

/// Refreshes the preview whenever a control changes.
fn follow_controls(controls: &BulkRenameControls, previewer: &Rc<Previewer>) {
    let weak = Rc::downgrade(previewer);
    let refresh = move || {
        if let Some(previewer) = weak.upgrade() {
            previewer.refresh();
        }
    };
    for entry in [
        &controls.template,
        &controls.find,
        &controls.replace,
        &controls.prefix,
        &controls.suffix,
    ] {
        let refresh = refresh.clone();
        entry.connect_changed(move |_| refresh());
    }
    for spin in [&controls.start, &controls.step] {
        let refresh = refresh.clone();
        spin.connect_value_changed(move |_| refresh());
    }
    for check in [&controls.use_regex, &controls.match_case] {
        let refresh = refresh.clone();
        check.connect_toggled(move |_| refresh());
    }
    for dropdown in [&controls.part, &controls.case] {
        let refresh = refresh.clone();
        dropdown.connect_selected_notify(move |_| refresh());
    }
}

/// A caption over `control` that names it for screen readers too.
fn caption(text: &str, control: &impl IsA<gtk::Widget>) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["field-label"])
        .use_underline(true)
        .mnemonic_widget(control)
        .build();
    control
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
    label
}

/// A labelled text field, appended to `column`.
fn text_field(column: &gtk::Box, label: &str, text: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().text(text).hexpand(true).build();
    column.append(&caption(label, &entry));
    column.append(&entry);
    entry
}

/// A labelled drop-down of `labels`, appended to `column`.
fn choice(column: &gtk::Box, label: &str, labels: &[&'static str]) -> gtk::DropDown {
    let translated: Vec<&str> = labels
        .iter()
        .map(|text| ox_core::i18n::gettext_static(text))
        .collect();
    let dropdown = gtk::DropDown::from_strings(&translated);
    dropdown.set_hexpand(true);
    column.append(&caption(label, &dropdown));
    column.append(&dropdown);
    dropdown
}

/// A labelled number field from 0, appended to `row`.
fn number_field(row: &gtk::Box, label: &str, value: f64) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(0.0, MAX_NUMBER, 1.0);
    spin.set_value(value);
    spin.set_hexpand(true);
    let field = gtk::Box::new(gtk::Orientation::Vertical, 4);
    field.set_hexpand(true);
    field.append(&caption(label, &spin));
    field.append(&spin);
    row.append(&field);
    spin
}

/// The chips that insert a token into `template` at its cursor.
fn token_chips(template: &gtk::Entry) -> gtk::Box {
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chips.add_css_class("bulk-tokens");
    for token in TOKENS {
        let chip = gtk::Button::with_label(token);
        chip.add_css_class("bulk-token");
        chip.set_tooltip_text(Some(&ox_core::i18n::format_message(
            "Insert {token} into the template",
            &[("token", token)],
        )));
        chip.connect_clicked(glib::clone!(
            #[weak]
            template,
            move |_| {
                let mut position = template.position();
                template.insert_text(token, &mut position);
                template.grab_focus_without_selecting();
                template.set_position(position);
            }
        ));
        chips.append(&chip);
    }
    chips
}

/// The left column: the template and its chips, the numbers, find and
/// replace with its toggles, the part, the case, the prefix and suffix.
fn controls_column() -> (gtk::Box, BulkRenameControls) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.set_size_request(CONTROLS_WIDTH, -1);
    // Its fields would widen it; the preview takes the rest.
    column.set_hexpand(false);
    column.add_css_class("bulk-controls");
    let template = text_field(
        &column,
        &ox_core::i18n::gettext("_Template"),
        DEFAULT_BULK_TEMPLATE,
    );
    column.append(&token_chips(&template));
    let numbers = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let start = number_field(&numbers, &ox_core::i18n::gettext("_Start at"), 1.0);
    let step = number_field(&numbers, &ox_core::i18n::gettext("Ste_p"), 1.0);
    column.append(&numbers);
    let find = text_field(&column, &ox_core::i18n::gettext("_Find"), "");
    let replace = text_field(&column, &ox_core::i18n::gettext("Replace _with"), "");
    let toggles = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let use_regex = check_row(&ox_core::i18n::gettext("Regular expression"), false);
    let match_case = check_row(&ox_core::i18n::gettext("Match case"), false);
    toggles.append(&use_regex);
    toggles.append(&match_case);
    column.append(&toggles);
    let part_labels: Vec<&'static str> = PARTS.iter().map(|(_, label)| *label).collect();
    let part = choice(&column, &ox_core::i18n::gettext("_Apply to"), &part_labels);
    let case_labels: Vec<&'static str> = CASES.iter().map(|(_, label)| *label).collect();
    let case = choice(&column, &ox_core::i18n::gettext("_Case"), &case_labels);
    let framing = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    framing.set_homogeneous(true);
    let prefix_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let prefix = text_field(&prefix_box, &ox_core::i18n::gettext("P_refix"), "");
    let suffix_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let suffix = text_field(&suffix_box, &ox_core::i18n::gettext("S_uffix"), "");
    framing.append(&prefix_box);
    framing.append(&suffix_box);
    column.append(&framing);
    let controls = BulkRenameControls {
        template,
        start,
        step,
        find,
        replace,
        use_regex,
        match_case,
        part,
        case,
        prefix,
        suffix,
    };
    (column, controls)
}

/// The right column: the summary over the preview of every item's name
/// and new name.
fn preview_column(rows: &gtk::StringList, preview: &Rc<RefCell<BulkPreview>>) -> (gtk::Box, gtk::Label) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.set_hexpand(true);
    let summary = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["bulk-summary"])
        .build();
    // A screen reader hears the summary as it changes.
    summary.set_accessible_role(gtk::AccessibleRole::Status);
    column.append(&summary);
    let view = gtk::ColumnView::new(Some(gtk::NoSelection::new(Some(rows.clone()))));
    view.add_css_class("bulk-preview");
    view.set_reorderable(false);
    view.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Preview of the new names",
    ))]);
    let original = gtk::ColumnViewColumn::new(
        Some(&ox_core::i18n::gettext("Original name")),
        Some(name_factory(preview, false)),
    );
    original.set_expand(true);
    let renamed = gtk::ColumnViewColumn::new(
        Some(&ox_core::i18n::gettext("New name")),
        Some(name_factory(preview, true)),
    );
    renamed.set_expand(true);
    view.append_column(&original);
    view.append_column(&renamed);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(PREVIEW_HEIGHT)
        .max_content_height(PREVIEW_HEIGHT)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .css_classes(["bulk-preview-scroller"])
        .build();
    column.append(&scroller);
    (column, summary)
}

/// The cells of one preview column: each item's name, or with `new` its
/// new name, coloured by what happens to it.
fn name_factory(preview: &Rc<RefCell<BulkPreview>>, new: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&label));
        }
    });
    let preview = Rc::downgrade(preview);
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(label), Some(preview)) = (item.child().and_downcast::<gtk::Label>(), preview.upgrade())
        else {
            return;
        };
        let index = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .and_then(|number| number.string().parse::<usize>().ok());
        let preview = preview.borrow();
        let Some(row) = index.and_then(|index| preview.rows.get(index)) else {
            label.set_text("");
            return;
        };
        if !new {
            label.set_text(&row.item.name);
            label.set_tooltip_text(Some(&row.item.name));
            return;
        }
        label.set_text(&row.new_name);
        let (class, tooltip) = match &row.conflict {
            Some(conflict) => (
                CONFLICT_CLASS,
                format!("{}\n{}", row.new_name, conflict.message()),
            ),
            None if row.is_unchanged() => (UNCHANGED_CLASS, row.new_name.clone()),
            None => (CHANGED_CLASS, row.new_name.clone()),
        };
        label.set_css_classes(&[class]);
        label.set_tooltip_text(Some(&tooltip));
        if let Some(conflict) = &row.conflict {
            label.update_property(&[gtk::accessible::Property::Description(&conflict.message())]);
        } else {
            label.reset_property(gtk::AccessibleProperty::Description);
        }
    });
    factory
}
