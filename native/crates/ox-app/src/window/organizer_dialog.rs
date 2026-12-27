// SPDX-License-Identifier: AGPL-3.0-only
//! The file organizer's dialog: "…" > Organize folder… or the suggestion
//! bar's Review & Run… (`ox_core::ops::organizer`).
//!
//! A 740 by 520 dialog window with two tabs. Preview & Run lists every
//! file the folder's rules would move or copy, `name → destination`, with
//! its rule and what happens if its name is taken there; Run organizer
//! carries out the preview as the window's one file operation, which one
//! Undo reverses, and stays disabled while nothing would run. Rules lists
//! the rules that organize this folder, in the order they are tried: each
//! can be turned off, edited, moved up or down, deleted or made to suggest
//! a run when the folder opens (off by default), and Add rule… adds one.
//! Every change is saved at once and the preview is made again.
//!
//! Windows 11 has no organizer; Settings' "File organizer rules" offers it,
//! and Pure Windows mode turns it off. Nothing moves without Run organizer.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::i18n::{format_message, gettext};
use ox_core::location::{normalise, normalise_shown};
use ox_core::ops::organizer::{
    new_rule_id, preview_folder, ConflictChoice, FileKind, OrganizePreview, OrganizerRule, PlannedAction,
    RuleAction, RuleCondition, MAX_CONDITIONS, MAX_RULES,
};
use ox_core::transfer::Cancellation;

use super::BrowserWindow;
use crate::dialog::Dialog;
use crate::icons::Icon;
use crate::window::ButtonStyle;

/// The dialog's size, as the plan gives it.
const DIALOG_WIDTH: i32 = 740;
const DIALOG_HEIGHT: i32 = 520;

/// The height of each tab's scrolled list.
const LIST_HEIGHT: i32 = 300;

/// The most planned files the preview lists; the run still takes all.
const MAX_LISTED: usize = 500;

/// The size units a size condition is typed in, and their bytes.
const SIZE_UNITS: [(&str, u64); 3] = [("KB", 1 << 10), ("MB", 1 << 20), ("GB", 1 << 30)];

/// The kinds of condition, in the editor's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConditionType {
    Extension,
    NameContains,
    NameRegex,
    SizeOver,
    SizeUnder,
    OlderThanDays,
    Kind,
}

impl ConditionType {
    const ALL: [ConditionType; 7] = [
        ConditionType::Extension,
        ConditionType::NameContains,
        ConditionType::NameRegex,
        ConditionType::SizeOver,
        ConditionType::SizeUnder,
        ConditionType::OlderThanDays,
        ConditionType::Kind,
    ];

    fn label(self) -> String {
        match self {
            ConditionType::Extension => gettext("Extension is"),
            ConditionType::NameContains => gettext("Name contains"),
            ConditionType::NameRegex => gettext("Name matches the pattern"),
            ConditionType::SizeOver => gettext("Size is larger than"),
            ConditionType::SizeUnder => gettext("Size is smaller than"),
            ConditionType::OlderThanDays => gettext("Modified more than this many days ago"),
            ConditionType::Kind => gettext("Kind is"),
        }
    }

    fn of(condition: &RuleCondition) -> Self {
        match condition {
            RuleCondition::Extension { .. } => ConditionType::Extension,
            RuleCondition::NameContains { .. } => ConditionType::NameContains,
            RuleCondition::NameRegex { .. } => ConditionType::NameRegex,
            RuleCondition::SizeOver { .. } => ConditionType::SizeOver,
            RuleCondition::SizeUnder { .. } => ConditionType::SizeUnder,
            RuleCondition::OlderThanDays { .. } => ConditionType::OlderThanDays,
            RuleCondition::Kind { .. } => ConditionType::Kind,
        }
    }

    fn index(self) -> u32 {
        let position = Self::ALL.iter().position(|kind| *kind == self).unwrap_or(0);
        u32::try_from(position).unwrap_or(0)
    }

    fn at(index: u32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .unwrap_or(ConditionType::Extension)
    }
}

/// The state of one open organizer dialog.
struct Organizer {
    window: glib::WeakRef<BrowserWindow>,
    dialog: Dialog,
    /// The folder organized.
    folder: String,
    /// Every rule, this folder's and the others', in their order.
    rules: RefCell<Vec<OrganizerRule>>,
    /// The last preview, once it arrived.
    preview: RefCell<Option<OrganizePreview>>,
    /// The preview being made, which a newer one cancels.
    previewing: RefCell<Option<Cancellation>>,
    summary: gtk::Label,
    actions: gtk::ListBox,
    notes: gtk::Label,
    rule_list: gtk::ListBox,
    no_rules: gtk::Label,
    add_rule: gtk::Button,
    run: gtk::Button,
}

impl BrowserWindow {
    /// Opens the organizer's dialog for the folder shown ("…" > Organize
    /// folder… or the suggestion bar's Review & Run…). Does nothing where
    /// the organizer does not work.
    pub(super) fn organize_folder(&self) {
        if !self.organizes_shown_folder() || self.refuses_writes() {
            return;
        }
        let Some(folder) = self.current_uri() else {
            return;
        };
        let window = self.clone();
        glib::spawn_future_local(async move { window.run_organizer_dialog(folder).await });
    }

    /// Shows the dialog for `folder` until it is closed or Run organizer
    /// is pressed, then runs the preview.
    async fn run_organizer_dialog(&self, folder: String) {
        let dialog = Dialog::with_title_bar(self, &gettext("Organize folder"), "");
        dialog.set_default_size(DIALOG_WIDTH, DIALOG_HEIGHT);
        dialog.add_hint(&ox_core::ops::organizer::display_folder(&folder));
        dialog.add_cancel_button();
        let run = dialog.add_button(&gettext("Run organizer"), ButtonStyle::Accent);
        let Some(run_button) = dialog.button(run) else {
            return;
        };
        run_button.set_sensitive(false);
        let organizer = Rc::new(build(self, &dialog, folder, run_button));
        connect(&organizer);
        render_rules(&organizer);
        refresh_preview(&organizer);
        dialog.open_focusing(&organizer.summary);
        while let Some(answer) = dialog.next_response().await {
            if answer != run {
                continue;
            }
            let preview = organizer.preview.borrow().clone();
            let Some(preview) = preview.filter(|preview| preview.runnable() > 0) else {
                continue;
            };
            // The run needs the window's one file operation: while another
            // runs, the dialog stays open and says so, rather than closing
            // on a run that would not start.
            if self.is_writing_files() {
                dialog.show_error(&gettext(
                    "Another file operation is running. Run the organizer once it ends.",
                ));
                continue;
            }
            if let Some(refusal) = self.write_refusal() {
                dialog.show_error(&refusal);
                continue;
            }
            dialog.finish();
            self.run_organizer_preview(&preview).await;
            return;
        }
        if let Some(previewing) = organizer.previewing.take() {
            previewing.cancel();
        }
    }
}

/// The dialog's two tabs, under its hint.
fn build(window: &BrowserWindow, dialog: &Dialog, folder: String, run: gtk::Button) -> Organizer {
    let summary = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .focusable(true)
        .css_classes(["organizer-summary"])
        .build();
    let actions = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["organizer-list"])
        .build();
    actions.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Planned moves and copies",
    ))]);
    let notes = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .css_classes(["dialog-hint"])
        .build();
    let preview_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    preview_page.set_margin_top(10);
    preview_page.append(&summary);
    preview_page.append(&scrolled(&actions));
    preview_page.append(&notes);

    let rule_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["organizer-list"])
        .build();
    rule_list.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Rules for this folder",
    ))]);
    let no_rules = gtk::Label::builder()
        .label(gettext(
            "No rules organize this folder yet. Add one to say which files go where.",
        ))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dialog-hint"])
        .build();
    let add_rule = gtk::Button::builder()
        .label(gettext("Add rule…"))
        .halign(gtk::Align::Start)
        .build();
    let rules_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    rules_page.set_margin_top(10);
    rules_page.append(&no_rules);
    rules_page.append(&scrolled(&rule_list));
    rules_page.append(&add_rule);

    let notebook = gtk::Notebook::builder().css_classes(["organizer-tabs"]).build();
    notebook.append_page(
        &preview_page,
        Some(&gtk::Label::new(Some(&gettext("Preview & Run")))),
    );
    notebook.append_page(&rules_page, Some(&gtk::Label::new(Some(&gettext("Rules")))));
    dialog.add_field(&notebook);

    Organizer {
        window: window.downgrade(),
        dialog: dialog.clone(),
        rules: RefCell::new(window.context().organizer_rules()),
        folder,
        preview: RefCell::default(),
        previewing: RefCell::default(),
        summary,
        actions,
        notes,
        rule_list,
        no_rules,
        add_rule,
        run,
    }
}

/// `list` in a scrolled box [`LIST_HEIGHT`] tall.
fn scrolled(list: &gtk::ListBox) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(LIST_HEIGHT)
        .vexpand(true)
        .css_classes(["organizer-scroller"])
        .build()
}

/// Add rule… opens the rule editor for a new rule.
fn connect(organizer: &Rc<Organizer>) {
    let weak = Rc::downgrade(organizer);
    organizer.add_rule.connect_clicked(move |_| {
        if let Some(organizer) = weak.upgrade() {
            if organizer.rules.borrow().len() >= MAX_RULES {
                organizer
                    .dialog
                    .show_error(&gettext("The organizer keeps at most 100 rules."));
                return;
            }
            glib::spawn_future_local(edit_rule(organizer, None));
        }
    });
}

/// Makes the preview again, for the folder's rules as they are now.
fn refresh_preview(organizer: &Rc<Organizer>) {
    if let Some(earlier) = organizer.previewing.take() {
        earlier.cancel();
    }
    organizer.preview.replace(None);
    organizer.run.set_sensitive(false);
    organizer.actions.remove_all();
    organizer.notes.set_visible(false);
    if !has_rules(organizer) {
        organizer.summary.set_text(&gettext(
            "No rules organize this folder yet. Add one on the Rules tab.",
        ));
        return;
    }
    organizer.summary.set_text(&gettext("Looking at the files…"));
    let cancel = Cancellation::new();
    organizer.previewing.replace(Some(cancel.clone()));
    let rules = organizer.rules.borrow().clone();
    let weak = Rc::downgrade(organizer);
    let folder = organizer.folder.clone();
    glib::spawn_future_local(async move {
        let preview = preview_folder(&folder, rules, &cancel).await;
        let Some(organizer) = weak.upgrade() else {
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        organizer.previewing.take();
        match preview {
            Ok(preview) => show_preview(&organizer, preview),
            Err(error) => organizer.summary.set_text(&error.to_string()),
        }
    });
}

/// Whether any enabled rule organizes the folder.
fn has_rules(organizer: &Organizer) -> bool {
    !ox_core::ops::organizer::rules_for_folder(&organizer.rules.borrow(), &organizer.folder).is_empty()
}

/// Lists `preview` and enables Run organizer when it would do anything.
fn show_preview(organizer: &Organizer, preview: OrganizePreview) {
    let runnable = preview.runnable();
    let summary = if preview.actions.is_empty() {
        gettext("No files in this folder match its rules now.")
    } else {
        ox_core::i18n::ngettext(
            "{count} file will be moved or copied.",
            "{count} files will be moved or copied.",
            u64::try_from(runnable).unwrap_or(u64::MAX),
        )
        .replace("{count}", &runnable.to_string())
    };
    organizer.summary.set_text(&summary);
    for action in preview.actions.iter().take(MAX_LISTED) {
        organizer.actions.append(&action_row(action));
    }
    let mut notes: Vec<String> = preview.problems.clone();
    if preview.actions.len() > MAX_LISTED {
        let more = (preview.actions.len() - MAX_LISTED).to_string();
        notes.push(format_message("…and {count} more.", &[("count", &more)]));
    }
    if preview.unsettled > 0 {
        notes.push(
            ox_core::i18n::ngettext(
                "{count} file still being downloaded or changed was left out.",
                "{count} files still being downloaded or changed were left out.",
                u64::try_from(preview.unsettled).unwrap_or(u64::MAX),
            )
            .replace("{count}", &preview.unsettled.to_string()),
        );
    }
    if preview.truncated {
        notes.push(gettext(
            "The folder has more files than one run organizes; run the organizer again for the rest.",
        ));
    }
    organizer.notes.set_text(&notes.join("\n"));
    organizer.notes.set_visible(!notes.is_empty());
    organizer.run.set_sensitive(runnable > 0);
    organizer.preview.replace(Some(preview));
}

/// One planned file: `name → destination`, then its rule and what
/// happens when its name is taken.
fn action_row(action: &PlannedAction) -> gtk::Box {
    let destination = ox_core::ops::organizer::display_folder(&action.destination_folder);
    let title = gtk::Label::builder()
        .label(format!("{} → {destination}", action.name))
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["organizer-row-title"])
        .build();
    let verb = if action.moves {
        gettext("Move")
    } else {
        gettext("Copy")
    };
    let mut details = format!("{verb} · {}", action.rule_name);
    if action.conflict {
        let notice = match action.conflict_choice {
            ConflictChoice::Skip => gettext("A file of this name is there already, so it is skipped."),
            ConflictChoice::KeepBoth => gettext("A file of this name is there already; both are kept."),
        };
        details = format!("{details} · {notice}");
    }
    let subtitle = gtk::Label::builder()
        .label(details)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dialog-hint"])
        .build();
    let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    row.append(&title);
    row.append(&subtitle);
    if !action.runs() {
        row.add_css_class("organizer-skipped");
    }
    row
}

/// Lists the folder's rules on the Rules tab.
fn render_rules(organizer: &Rc<Organizer>) {
    organizer.rule_list.remove_all();
    let rules = organizer.rules.borrow().clone();
    let shown: Vec<usize> = folder_rule_indices(organizer, &rules);
    organizer.no_rules.set_visible(shown.is_empty());
    for (position, index) in shown.iter().enumerate() {
        let row = rule_row(organizer, &rules[*index], position, shown.len());
        organizer.rule_list.append(&row);
    }
}

/// The indices in `rules` of the rules that organize the folder.
fn folder_rule_indices(organizer: &Organizer, rules: &[OrganizerRule]) -> Vec<usize> {
    let folder = gio::File::for_uri(&organizer.folder);
    rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| gio::File::for_uri(&rule.source_folder).equal(&folder))
        .map(|(index, _)| index)
        .collect()
}

/// One rule: its switch, name and summary, Suggest when opening folder,
/// then Move up, Move down, Edit… and Delete.
fn rule_row(organizer: &Rc<Organizer>, rule: &OrganizerRule, position: usize, count: usize) -> gtk::Box {
    let enabled = gtk::Switch::builder()
        .active(rule.enabled)
        .valign(gtk::Align::Center)
        .build();
    enabled.update_property(&[gtk::accessible::Property::Label(&format_message(
        "Use the rule “{rule}”",
        &[("rule", &rule.name)],
    ))]);
    let name = gtk::Label::builder()
        .label(&rule.name)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["organizer-row-title"])
        .build();
    let summary = gtk::Label::builder()
        .label(rule_summary(rule))
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["dialog-hint"])
        .build();
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.append(&name);
    text.append(&summary);
    let suggest = gtk::CheckButton::builder()
        .label(gettext("Suggest when opening folder"))
        .active(rule.suggest_on_open)
        .valign(gtk::Align::Center)
        .build();
    let up = icon_button(Icon::ArrowUp, &gettext("Move up"));
    up.set_sensitive(position > 0);
    let down = icon_button(Icon::ArrowDown, &gettext("Move down"));
    down.set_sensitive(position + 1 < count);
    let edit = gtk::Button::builder()
        .label(gettext("Edit…"))
        .valign(gtk::Align::Center)
        .build();
    let delete = icon_button(Icon::Delete, &gettext("Delete"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    for widget in [
        enabled.upcast_ref::<gtk::Widget>(),
        text.upcast_ref(),
        suggest.upcast_ref(),
        up.upcast_ref(),
        down.upcast_ref(),
        edit.upcast_ref(),
        delete.upcast_ref(),
    ] {
        row.append(widget);
    }
    let controls = RuleControls {
        enabled,
        suggest,
        up,
        down,
        edit,
        delete,
    };
    controls.connect(organizer, &rule.id);
    row
}

/// The controls of a rule's row that change it.
struct RuleControls {
    enabled: gtk::Switch,
    suggest: gtk::CheckButton,
    up: gtk::Button,
    down: gtk::Button,
    edit: gtk::Button,
    delete: gtk::Button,
}

impl RuleControls {
    /// Makes each control change the rule `id` and save.
    fn connect(self, organizer: &Rc<Organizer>, id: &str) {
        let RuleControls {
            enabled,
            suggest,
            up,
            down,
            edit,
            delete,
        } = self;
        let id = id.to_owned();
        let weak = Rc::downgrade(organizer);
        enabled.connect_active_notify(glib::clone!(
            #[strong]
            id,
            #[strong]
            weak,
            move |switch| {
                let on = switch.is_active();
                change_rule(&weak, &id, |rule| rule.enabled = on);
            }
        ));
        suggest.connect_toggled(glib::clone!(
            #[strong]
            id,
            #[strong]
            weak,
            move |check| {
                let on = check.is_active();
                change_rule(&weak, &id, |rule| rule.suggest_on_open = on);
            }
        ));
        up.connect_clicked(glib::clone!(
            #[strong]
            id,
            #[strong]
            weak,
            move |_| move_rule(&weak, &id, false)
        ));
        down.connect_clicked(glib::clone!(
            #[strong]
            id,
            #[strong]
            weak,
            move |_| move_rule(&weak, &id, true)
        ));
        edit.connect_clicked(glib::clone!(
            #[strong]
            id,
            #[strong]
            weak,
            move |_| {
                if let Some(organizer) = weak.upgrade() {
                    glib::spawn_future_local(edit_rule(organizer, Some(id.clone())));
                }
            }
        ));
        delete.connect_clicked(move |_| {
            if let Some(organizer) = weak.upgrade() {
                let mut rules = saved_rules(&organizer);
                rules.retain(|rule| rule.id != id);
                save_rules(&organizer, rules);
            }
        });
    }
}

/// A flat button showing `icon`, named `label` for its tooltip and for
/// screen readers.
fn icon_button(icon: Icon, label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&crate::icons::image(icon, 16))
        .tooltip_text(label)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// What a rule does, in one line: `Extension is jpg, png → Move to
/// /home/demo/Pictures`.
fn rule_summary(rule: &OrganizerRule) -> String {
    let joiner = if rule.match_all {
        gettext(" and ")
    } else {
        gettext(" or ")
    };
    let conditions: Vec<String> = rule.conditions.iter().map(condition_summary).collect();
    let destination = ox_core::ops::organizer::display_folder(rule.action.folder());
    let action = match rule.action {
        RuleAction::MoveTo { .. } => format_message("Move to {folder}", &[("folder", &destination)]),
        RuleAction::CopyTo { .. } => format_message("Copy to {folder}", &[("folder", &destination)]),
        RuleAction::MoveToDateSubfolder { .. } => {
            format_message("Move to {folder} by year and month", &[("folder", &destination)])
        }
    };
    format!("{} → {action}", conditions.join(&joiner))
}

/// One condition, in words.
fn condition_summary(condition: &RuleCondition) -> String {
    let label = ConditionType::of(condition).label();
    let value = match condition {
        RuleCondition::Extension { extensions } => extensions.clone(),
        RuleCondition::NameContains { text } => text.clone(),
        RuleCondition::NameRegex { pattern } => pattern.clone(),
        RuleCondition::SizeOver { bytes } | RuleCondition::SizeUnder { bytes } => {
            glib::format_size(*bytes).to_string()
        }
        RuleCondition::OlderThanDays { days } => days.to_string(),
        RuleCondition::Kind { kind } => kind.label().to_owned(),
    };
    format!("{label} {value}")
}

/// Changes the rule `id` with `change` and saves.
fn change_rule(organizer: &std::rc::Weak<Organizer>, id: &str, change: impl FnOnce(&mut OrganizerRule)) {
    let Some(organizer) = organizer.upgrade() else {
        return;
    };
    let mut rules = saved_rules(&organizer);
    if let Some(rule) = rules.iter_mut().find(|rule| rule.id == id) {
        change(rule);
    }
    save_rules(&organizer, rules);
}

/// Swaps the rule `id` with the folder's next rule (`later`) or previous
/// one, so it is tried after or before it, and saves.
fn move_rule(organizer: &std::rc::Weak<Organizer>, id: &str, later: bool) {
    let Some(organizer) = organizer.upgrade() else {
        return;
    };
    let mut rules = saved_rules(&organizer);
    let shown = folder_rule_indices(&organizer, &rules);
    let Some(position) = shown.iter().position(|index| rules[*index].id == id) else {
        return;
    };
    let other = if later {
        shown.get(position + 1)
    } else {
        position.checked_sub(1).and_then(|before| shown.get(before))
    };
    if let Some(other) = other {
        rules.swap(shown[position], *other);
        save_rules(&organizer, rules);
    }
}

/// The rules as saved now, read again, so a change made here keeps what
/// another window saved since this dialog opened; the dialog's own copy
/// when no window is left.
fn saved_rules(organizer: &Organizer) -> Vec<OrganizerRule> {
    organizer.window.upgrade().map_or_else(
        || organizer.rules.borrow().clone(),
        |window| window.context().organizer_rules(),
    )
}

/// Saves `rules`, then lists them and makes the preview again; says why
/// when they cannot be saved.
fn save_rules(organizer: &Rc<Organizer>, rules: Vec<OrganizerRule>) {
    let Some(window) = organizer.window.upgrade() else {
        return;
    };
    match window.context().save_organizer_rules(rules.clone()) {
        Ok(()) => {
            organizer.dialog.hide_error();
            organizer.rules.replace(rules);
        }
        Err(message) => organizer.dialog.show_error(&message),
    }
    // Rows the change came from are replaced after their handler.
    let organizer = organizer.clone();
    glib::idle_add_local_once(move || {
        render_rules(&organizer);
        refresh_preview(&organizer);
        if let Some(window) = organizer.window.upgrade() {
            window.show_organizer_suggestion();
        }
    });
}

/// The rule editor, for the rule `id` or a new one, over the organizer's
/// dialog; Save keeps the rule when it passes its checks.
async fn edit_rule(organizer: Rc<Organizer>, id: Option<String>) {
    let existing = id.and_then(|id| saved_rules(&organizer).into_iter().find(|rule| rule.id == id));
    let title = if existing.is_some() {
        gettext("Edit rule")
    } else {
        gettext("New rule")
    };
    let editor = Dialog::with_title_bar(&organizer.dialog, &title, "");
    editor.set_default_size(560, -1);
    let rule = existing.clone().unwrap_or_else(|| new_rule(&organizer.folder));
    let fields = RuleFields::build(&editor, &rule);
    editor.add_cancel_button();
    editor.add_button(&gettext("Save"), ButtonStyle::Accent);
    editor.open();
    loop {
        if editor.next_response().await.is_none() {
            return;
        }
        let edited = match fields.rule(&rule) {
            Ok(edited) => edited,
            Err(message) => {
                editor.show_error(&message);
                continue;
            }
        };
        if let Err(error) = edited.check() {
            editor.show_error(&error.to_string());
            continue;
        }
        let mut rules = saved_rules(&organizer);
        match rules.iter_mut().find(|kept| kept.id == edited.id) {
            // The editor has no switch for turning the rule on or off:
            // whatever another window set meanwhile stays.
            Some(kept) => {
                *kept = OrganizerRule {
                    enabled: kept.enabled,
                    ..edited
                }
            }
            None => rules.push(edited),
        }
        editor.finish();
        save_rules(&organizer, rules);
        return;
    }
}

/// A new rule for `folder`: Extension, moved, Skip, not suggested.
fn new_rule(folder: &str) -> OrganizerRule {
    OrganizerRule {
        id: new_rule_id().unwrap_or_else(|_| format!("{:x}", glib::monotonic_time())),
        name: String::new(),
        enabled: true,
        source_folder: folder.to_owned(),
        match_all: true,
        conditions: vec![RuleCondition::Extension {
            extensions: String::new(),
        }],
        action: RuleAction::MoveTo {
            folder: String::new(),
        },
        conflict: ConflictChoice::Skip,
        suggest_on_open: false,
    }
}

/// The rule editor's fields.
struct RuleFields {
    name: gtk::Entry,
    match_all: gtk::DropDown,
    rows: Rc<RefCell<Vec<ConditionRow>>>,
    action: gtk::DropDown,
    destination: gtk::Entry,
    conflict: gtk::DropDown,
    suggest: gtk::CheckButton,
}

/// One condition's controls.
#[derive(Clone)]
struct ConditionRow {
    row: gtk::Box,
    kind: gtk::DropDown,
    value: gtk::Entry,
    unit: gtk::DropDown,
    file_kind: gtk::DropDown,
}

impl RuleFields {
    /// Adds the fields of `rule` to `editor`.
    fn build(editor: &Dialog, rule: &OrganizerRule) -> Self {
        let name = editor.add_text_field(&gettext("Rule name"), &rule.name);
        let match_all = dropdown(&[
            &gettext("Files that match all of these conditions"),
            &gettext("Files that match any of these conditions"),
        ]);
        match_all.set_selected(u32::from(!rule.match_all));
        editor.add_labelled(&gettext("Which files"), &match_all);
        let conditions = gtk::Box::new(gtk::Orientation::Vertical, 6);
        editor.add_field(&conditions);
        let rows = Rc::new(RefCell::new(Vec::new()));
        for condition in &rule.conditions {
            add_condition_row(&conditions, &rows, Some(condition));
        }
        let add = gtk::Button::builder()
            .label(gettext("Add condition"))
            .halign(gtk::Align::Start)
            .build();
        add.connect_clicked(glib::clone!(
            #[weak]
            conditions,
            #[strong]
            rows,
            move |_| {
                if rows.borrow().len() < MAX_CONDITIONS {
                    add_condition_row(&conditions, &rows, None);
                }
            }
        ));
        editor.add_field(&add);
        let action = dropdown(&[
            &gettext("Move them to"),
            &gettext("Copy them to"),
            &gettext("Move them into year and month folders in"),
        ]);
        action.set_selected(match rule.action {
            RuleAction::MoveTo { .. } => 0,
            RuleAction::CopyTo { .. } => 1,
            RuleAction::MoveToDateSubfolder { .. } => 2,
        });
        editor.add_labelled(&gettext("What to do"), &action);
        let destination = gtk::Entry::builder()
            .text(destination_text(rule.action.folder()))
            .hexpand(true)
            .build();
        let browse = gtk::Button::with_label(&gettext("Browse…"));
        browse.connect_clicked(glib::clone!(
            #[weak]
            destination,
            move |button| pick_folder_into(button, &destination)
        ));
        let destination_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        destination_row.append(&destination);
        destination_row.append(&browse);
        editor.add_labelled(&gettext("Folder"), &destination_row);
        destination.update_property(&[gtk::accessible::Property::Label(&gettext("Folder"))]);
        let conflict = dropdown(&[
            &gettext("Skip the file (never replace)"),
            &gettext("Keep both files"),
        ]);
        conflict.set_selected(u32::from(rule.conflict == ConflictChoice::KeepBoth));
        editor.add_labelled(&gettext("If a file of that name is there"), &conflict);
        let suggest = editor.add_check_button(&gettext("Suggest when opening folder"), rule.suggest_on_open);
        Self {
            name,
            match_all,
            rows,
            action,
            destination,
            conflict,
            suggest,
        }
    }

    /// The rule the fields describe, keeping `rule`'s ID, folder and
    /// switch; or why they do not describe one.
    fn rule(&self, rule: &OrganizerRule) -> Result<OrganizerRule, String> {
        let conditions = self
            .rows
            .borrow()
            .iter()
            .map(ConditionRow::condition)
            .collect::<Result<Vec<_>, _>>()?;
        let folder = destination_uri(&self.destination.text())?;
        let action = match self.action.selected() {
            1 => RuleAction::CopyTo { folder },
            2 => RuleAction::MoveToDateSubfolder { folder },
            _ => RuleAction::MoveTo { folder },
        };
        Ok(OrganizerRule {
            name: self.name.text().trim().to_owned(),
            match_all: self.match_all.selected() == 0,
            conditions,
            action,
            conflict: if self.conflict.selected() == 1 {
                ConflictChoice::KeepBoth
            } else {
                ConflictChoice::Skip
            },
            suggest_on_open: self.suggest.is_active(),
            ..rule.clone()
        })
    }
}

/// Adds a condition's row to `conditions`, showing `condition` or an
/// empty Extension condition.
fn add_condition_row(
    conditions: &gtk::Box,
    rows: &Rc<RefCell<Vec<ConditionRow>>>,
    condition: Option<&RuleCondition>,
) {
    let labels: Vec<String> = ConditionType::ALL.iter().map(|kind| kind.label()).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let kind = dropdown(&label_refs);
    kind.update_property(&[gtk::accessible::Property::Label(&gettext("Condition"))]);
    let value = gtk::Entry::builder().hexpand(true).build();
    value.update_property(&[gtk::accessible::Property::Label(&gettext("Value"))]);
    let unit_labels: Vec<&str> = SIZE_UNITS.iter().map(|(unit, _)| *unit).collect();
    let unit = dropdown(&unit_labels);
    unit.update_property(&[gtk::accessible::Property::Label(&gettext("Unit"))]);
    let kind_labels: Vec<&str> = FileKind::ALL.iter().map(|kind| kind.label()).collect();
    let file_kind = dropdown(&kind_labels);
    file_kind.set_hexpand(true);
    file_kind.update_property(&[gtk::accessible::Property::Label(&gettext("Kind"))]);
    let remove = icon_button(Icon::Dismiss, &gettext("Remove condition"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for widget in [
        kind.upcast_ref::<gtk::Widget>(),
        value.upcast_ref(),
        unit.upcast_ref(),
        file_kind.upcast_ref(),
        remove.upcast_ref(),
    ] {
        row.append(widget);
    }
    let condition_row = ConditionRow {
        row: row.clone(),
        kind: kind.clone(),
        value,
        unit,
        file_kind,
    };
    if let Some(condition) = condition {
        condition_row.show(condition);
    }
    condition_row.follow_kind();
    kind.connect_selected_notify(glib::clone!(
        #[strong]
        condition_row,
        move |_| condition_row.follow_kind()
    ));
    remove.connect_clicked(glib::clone!(
        #[weak]
        conditions,
        #[weak]
        row,
        #[strong]
        rows,
        move |_| {
            rows.borrow_mut().retain(|kept| kept.row != row);
            conditions.remove(&row);
        }
    ));
    conditions.append(&row);
    rows.borrow_mut().push(condition_row);
}

impl ConditionRow {
    /// Shows `condition` in the controls.
    fn show(&self, condition: &RuleCondition) {
        self.kind.set_selected(ConditionType::of(condition).index());
        match condition {
            RuleCondition::Extension { extensions: text }
            | RuleCondition::NameContains { text }
            | RuleCondition::NameRegex { pattern: text } => self.value.set_text(text),
            RuleCondition::SizeOver { bytes } | RuleCondition::SizeUnder { bytes } => {
                let (index, (_, unit)) = SIZE_UNITS
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, (_, unit))| *bytes >= *unit && *bytes % *unit == 0)
                    .unwrap_or((0, &SIZE_UNITS[0]));
                self.value.set_text(&(*bytes / unit).to_string());
                self.unit.set_selected(u32::try_from(index).unwrap_or(0));
            }
            RuleCondition::OlderThanDays { days } => self.value.set_text(&days.to_string()),
            RuleCondition::Kind { kind } => {
                let index = FileKind::ALL.iter().position(|known| known == kind).unwrap_or(0);
                self.file_kind.set_selected(u32::try_from(index).unwrap_or(0));
            }
        }
    }

    /// Shows the controls the chosen kind of condition needs.
    fn follow_kind(&self) {
        let kind = ConditionType::at(self.kind.selected());
        let is_size = matches!(kind, ConditionType::SizeOver | ConditionType::SizeUnder);
        self.value.set_visible(kind != ConditionType::Kind);
        self.unit.set_visible(is_size);
        self.file_kind.set_visible(kind == ConditionType::Kind);
        let hint = match kind {
            ConditionType::Extension => gettext("jpg, png"),
            ConditionType::NameContains => gettext("invoice"),
            ConditionType::NameRegex => gettext("^IMG_\\d+"),
            ConditionType::SizeOver | ConditionType::SizeUnder => gettext("100"),
            ConditionType::OlderThanDays => gettext("30"),
            ConditionType::Kind => String::new(),
        };
        self.value.set_placeholder_text(Some(&hint));
    }

    /// The condition the controls describe, or why they do not.
    fn condition(&self) -> Result<RuleCondition, String> {
        let text = self.value.text().trim().to_owned();
        let condition = match ConditionType::at(self.kind.selected()) {
            ConditionType::Extension => RuleCondition::Extension { extensions: text },
            ConditionType::NameContains => RuleCondition::NameContains { text },
            ConditionType::NameRegex => RuleCondition::NameRegex { pattern: text },
            ConditionType::SizeOver => RuleCondition::SizeOver {
                bytes: self.size_bytes(&text)?,
            },
            ConditionType::SizeUnder => RuleCondition::SizeUnder {
                bytes: self.size_bytes(&text)?,
            },
            ConditionType::OlderThanDays => RuleCondition::OlderThanDays {
                days: text
                    .parse()
                    .map_err(|_| gettext("Type a number of days from 1 to 36500."))?,
            },
            ConditionType::Kind => RuleCondition::Kind {
                kind: usize::try_from(self.file_kind.selected())
                    .ok()
                    .and_then(|index| FileKind::ALL.get(index).copied())
                    .unwrap_or(FileKind::Document),
            },
        };
        Ok(condition)
    }

    /// `text`, a number of the chosen unit, in bytes.
    fn size_bytes(&self, text: &str) -> Result<u64, String> {
        let unit = usize::try_from(self.unit.selected())
            .ok()
            .and_then(|index| SIZE_UNITS.get(index))
            .map_or(1 << 10, |(_, bytes)| *bytes);
        let number: u64 = text
            .parse()
            .map_err(|_| gettext("Type the size as a whole number."))?;
        number
            .checked_mul(unit)
            .ok_or_else(|| gettext("Type a smaller size."))
    }
}

/// A drop-down list of `labels`.
fn dropdown(labels: &[&str]) -> gtk::DropDown {
    gtk::DropDown::from_strings(labels)
}

/// A destination folder's URI as the field shows it: its path.
fn destination_text(uri: &str) -> String {
    if uri.is_empty() {
        return String::new();
    }
    ox_core::ops::organizer::display_folder(uri)
}

/// The `file://` URI of the folder typed into the destination field.
fn destination_uri(text: &str) -> Result<String, String> {
    let typed = text.trim();
    if typed.is_empty() {
        return Err(gettext("Choose a folder on this computer to put the files in."));
    }
    let home = glib::home_dir();
    normalise_shown(typed, None, Path::new(&home))
        .ok()
        // The rule is kept in the settings, which hold readable names only.
        .filter(|uri| uri.starts_with("file:///") && normalise(uri).is_ok())
        .ok_or_else(|| gettext("Choose a folder on this computer to put the files in."))
}

/// Lets the user choose a folder, starting at the one the field names
/// when it exists, and writes its path into `entry`.
fn pick_folder_into(button: &gtk::Button, entry: &gtk::Entry) {
    let picker = gtk::FileDialog::builder()
        .title(gettext("Select a destination"))
        .modal(true)
        .build();
    let start = destination_uri(&entry.text())
        .ok()
        .map(|uri| gio::File::for_uri(&uri))
        .filter(|folder| {
            folder.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                == gio::FileType::Directory
        });
    if let Some(start) = start {
        picker.set_initial_folder(Some(&start));
    }
    let window = button.root().and_downcast::<gtk::Window>();
    picker.select_folder(
        window.as_ref(),
        gio::Cancellable::NONE,
        glib::clone!(
            #[weak]
            entry,
            move |chosen| {
                if let Ok(folder) = chosen {
                    let text = folder.path().map_or_else(
                        || folder.uri().to_string(),
                        |path| path.to_string_lossy().into_owned(),
                    );
                    entry.set_text(&text);
                }
            }
        ),
    );
}
