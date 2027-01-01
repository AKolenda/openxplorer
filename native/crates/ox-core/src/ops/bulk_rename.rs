// SPDX-License-Identifier: AGPL-3.0-only
//! Bulk rename: the "Bulk rename" dialog's pipeline for several items
//! (OPS-053), a power tool Windows 11 File Explorer lacks.
//!
//! Each item's new name is built in a fixed order:
//!
//! 1. The template: `{name}` (the name without its extension), `{ext}`
//!    (the extension with its dot), `{n}` or `{n:03}` (the item's number,
//!    from the first number by the step, padded with zeros to the width),
//!    `{date}` or `{date:YYYY-MM-DD}` (the date modified, with `YYYY`,
//!    `YY`, `MM`, `DD`, `hh`, `mm` and `ss`), and the first run of `#`, as
//!    the "Rename items" dialog numbers it (`###` gives `001`). A template
//!    without `{ext}` keeps each item's extension, so a typed name never
//!    drops one by accident; an empty template is `{name}{ext}`.
//! 2. Find and replace, as plain text or a regular expression whose
//!    replacement takes `$1`, `$2` and `${name}`, matching case or not, in
//!    the name, the extension or both. A regular expression is compiled
//!    with a 1 MiB size limit, so a pathological pattern is refused.
//! 3. The case: unchanged, lowercase, UPPERCASE, Title Case or Sentence
//!    case, in the same part of the name.
//! 4. The prefix before the name and the suffix before its extension.
//!
//! The preview ([`BulkRenamePlan::preview`]) marks a name that is not
//! valid, that two items would share, or that another item in the folder
//! already has; a name an item of the batch gives up is free for another
//! (a.txt and b.txt may swap names). Renaming ([`rename_bulk`]) runs
//! each item's rename with the rules of a single rename (OPS-008) in an
//! order that frees each name before it is taken, and moves one item of a
//! cycle to a private staging name first. Undo renames the whole batch
//! back as one step (OPS-029).

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fmt::Write as _;

use gio::prelude::*;
use regex::{NoExpand, Regex, RegexBuilder};

use super::batch_rename::extension_in;
use super::context::{on_worker, OperationContext};
use super::error::OpsError;
use super::rename::{rename_item_blocking, rename_item_of_batch, ListedNames};
use super::results::{AskedItem, ItemQuestions};
use super::run_transfer::TransferOutcome;
use super::undo::{RenamedPair, UndoRecord};
use crate::gio_node::GioNode;
use crate::location::{has_windows_forbidden_character, parent_location, validate_name};
use crate::transfer::{staging_name, Cancellation, Node, TransferMode, TransferResult};

/// The template that leaves every name as it is.
pub const DEFAULT_BULK_TEMPLATE: &str = "{name}{ext}";

/// The largest compiled regular expression, in bytes.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// The widest number padding a template may ask for.
const MAX_NUMBER_WIDTH: usize = 12;

/// The date format of `{date}`.
const DEFAULT_DATE_FORMAT: &str = "YYYY-MM-DD";

/// One item of a bulk rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkItem {
    /// Where it is.
    pub uri: String,
    /// Its name now.
    pub name: String,
    /// Whether its name has no extension: a folder, or a shortcut.
    pub is_dir: bool,
    /// When it was last modified, in Unix seconds, for `{date}`.
    pub modified: Option<i64>,
}

/// Which part of a name find and replace and the case change apply to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NamePart {
    /// The name without its extension.
    #[default]
    Name,
    /// The extension, without its dot.
    Extension,
    /// The whole name.
    Whole,
}

/// How the case of a name changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaseChange {
    /// As it is.
    #[default]
    Unchanged,
    /// all lowercase.
    Lower,
    /// ALL UPPERCASE.
    Upper,
    /// Every Word Starts With A Capital.
    Title,
    /// Only the first letter is a capital.
    Sentence,
}

/// What the "Bulk rename" dialog asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkRenamePlan {
    /// The template ([`DEFAULT_BULK_TEMPLATE`] when empty).
    pub template: String,
    /// The first item's number.
    pub start: u32,
    /// How much each next item's number grows.
    pub step: u32,
    /// The text or pattern to find; empty finds nothing.
    pub find: String,
    /// What replaces each match.
    pub replace: String,
    /// Whether `find` is a regular expression.
    pub use_regex: bool,
    /// Whether `find` matches only text of the same case.
    pub match_case: bool,
    /// The part of the name find and replace and the case change apply to.
    pub part: NamePart,
    /// The case change.
    pub case: CaseChange,
    /// Text put before the name.
    pub prefix: String,
    /// Text put after the name, before its extension.
    pub suffix: String,
}

impl Default for BulkRenamePlan {
    fn default() -> Self {
        Self {
            template: DEFAULT_BULK_TEMPLATE.to_owned(),
            start: 1,
            step: 1,
            find: String::new(),
            replace: String::new(),
            use_regex: false,
            match_case: false,
            part: NamePart::Name,
            case: CaseChange::Unchanged,
            prefix: String::new(),
            suffix: String::new(),
        }
    }
}

/// Why a new name cannot be given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BulkConflict {
    /// The name is not valid; the reason says why.
    Invalid(String),
    /// Another item of the batch would get the same name in the same
    /// folder.
    Duplicate,
    /// Another item in the folder, outside the batch, has the name.
    Exists,
}

impl BulkConflict {
    /// The reason, as the preview's tooltip says it.
    pub fn message(&self) -> String {
        match self {
            BulkConflict::Invalid(reason) => reason.clone(),
            BulkConflict::Duplicate => crate::i18n::gettext("Another item would get the same name."),
            BulkConflict::Exists => crate::i18n::gettext("An item with this name already exists."),
        }
    }
}

/// One row of the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPreviewRow {
    /// The item.
    pub item: BulkItem,
    /// Its new name.
    pub new_name: String,
    /// Why it cannot be renamed, if it cannot.
    pub conflict: Option<BulkConflict>,
}

impl BulkPreviewRow {
    /// Whether the name stays as it is.
    pub fn is_unchanged(&self) -> bool {
        self.item.name == self.new_name
    }
}

/// Every item's new name, and how many cannot be given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BulkPreview {
    /// One row per item, in order.
    pub rows: Vec<BulkPreviewRow>,
    /// How many rows have a conflict.
    pub conflicts: usize,
}

impl BulkPreview {
    /// How many items get a new name.
    pub fn changed(&self) -> usize {
        self.rows.iter().filter(|row| !row.is_unchanged()).count()
    }

    /// The renames to run: every changed row, while no row has a conflict.
    pub fn renames(&self) -> Option<Vec<BulkRename>> {
        (self.conflicts == 0).then(|| {
            self.rows
                .iter()
                .filter(|row| !row.is_unchanged())
                .map(|row| BulkRename {
                    uri: row.item.uri.clone(),
                    name: row.item.name.clone(),
                    new_name: row.new_name.clone(),
                })
                .collect()
        })
    }
}

/// One rename of a bulk rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkRename {
    /// Where the item is.
    pub uri: String,
    /// Its name now.
    pub name: String,
    /// The name it gets.
    pub new_name: String,
}

/// The names in a folder, by the folder's URI, for the preview's check
/// against items outside the batch.
pub type FolderNames = HashMap<String, HashSet<String>>;

/// The names in each of `folders` on a worker thread, for the preview;
/// a folder that cannot be listed is left out, so its names are not
/// checked before the renames, which never overwrite anyway.
pub async fn folder_names(folders: Vec<String>, cancel: Cancellation) -> FolderNames {
    on_worker(move || {
        let mut names = FolderNames::new();
        for folder in folders {
            if cancel.is_cancelled() {
                break;
            }
            let Ok(children) = GioNode::new(&folder).children(Some(&cancel)) else {
                continue;
            };
            let listed = children
                .iter()
                .map(|child| child.name().to_string_lossy().into_owned())
                .collect();
            names.insert(folder, listed);
        }
        Ok(names)
    })
    .await
    .unwrap_or_default()
}

/// The folder an item at `uri` is in, as the preview groups names.
pub fn folder_of(uri: &str) -> String {
    parent_location(uri).unwrap_or_default()
}

/// One piece of a parsed template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Name,
    Extension,
    Number { width: usize },
    Date { format: String },
}

/// A plan whose template is parsed and whose pattern is compiled.
#[derive(Debug, Clone)]
pub struct CompiledPlan {
    plan: BulkRenamePlan,
    pieces: Vec<Piece>,
    mentions_extension: bool,
    finder: Option<Regex>,
}

impl BulkRenamePlan {
    /// Parses the template and compiles the pattern.
    ///
    /// # Errors
    ///
    /// A template with an unknown `{…}` token, or a pattern that is not a
    /// valid regular expression or is too large.
    pub fn compile(&self) -> Result<CompiledPlan, OpsError> {
        let template = if self.template.trim().is_empty() {
            DEFAULT_BULK_TEMPLATE
        } else {
            self.template.as_str()
        };
        let pieces = parse_template(template)?;
        let mentions_extension = pieces.contains(&Piece::Extension);
        let finder = if self.find.is_empty() {
            None
        } else {
            let pattern = if self.use_regex {
                self.find.clone()
            } else {
                regex::escape(&self.find)
            };
            let compiled = RegexBuilder::new(&pattern)
                .case_insensitive(!self.match_case)
                .size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|error| regex_refusal(&error))?;
            Some(compiled)
        };
        Ok(CompiledPlan {
            plan: self.clone(),
            pieces,
            mentions_extension,
            finder,
        })
    }

    /// The preview of renaming `items` with this plan. `existing` holds
    /// the names in each item's folder that are known; a folder missing
    /// from it is not checked. With `windows_names`, a name with a
    /// character Windows refuses is not valid either.
    ///
    /// # Errors
    ///
    /// As [`Self::compile`].
    pub fn preview(
        &self,
        items: &[BulkItem],
        existing: &FolderNames,
        windows_names: bool,
    ) -> Result<BulkPreview, OpsError> {
        let compiled = self.compile()?;
        Ok(compiled.preview(items, existing, windows_names))
    }
}

impl CompiledPlan {
    /// The new name of `item`, the `index`th of the batch.
    pub fn new_name(&self, item: &BulkItem, index: usize) -> String {
        let index = u64::try_from(index).unwrap_or(u64::MAX);
        let number =
            u64::from(self.plan.start).saturating_add(u64::from(self.plan.step).saturating_mul(index));
        let extension = extension_in(&item.name, item.is_dir);
        let stem = &item.name[..item.name.len() - extension.len()];
        // 1. The template.
        let mut name = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => name.push_str(text),
                Piece::Name => name.push_str(stem),
                Piece::Extension => name.push_str(extension),
                Piece::Number { width } => {
                    let _ = write!(name, "{number:0width$}");
                }
                Piece::Date { format } => name.push_str(&formatted_date(item.modified, format)),
            }
        }
        if !self.mentions_extension {
            name.push_str(extension);
        }
        // 2. Find and replace, and 3. the case, in the chosen part.
        let name = self.in_part(&name, item.is_dir, |part| {
            let replaced = match &self.finder {
                Some(finder) if self.plan.use_regex => {
                    finder.replace_all(part, self.plan.replace.as_str()).into_owned()
                }
                Some(finder) => finder
                    .replace_all(part, NoExpand(self.plan.replace.as_str()))
                    .into_owned(),
                None => part.to_owned(),
            };
            changed_case(&replaced, self.plan.case)
        });
        // 4. The prefix and the suffix.
        let extension = extension_in(&name, item.is_dir);
        let stem = &name[..name.len() - extension.len()];
        format!("{}{stem}{}{extension}", self.plan.prefix, self.plan.suffix)
    }

    /// `name` with `change` applied to the plan's part of it.
    fn in_part(&self, name: &str, is_dir: bool, change: impl Fn(&str) -> String) -> String {
        let extension = extension_in(name, is_dir);
        let stem = &name[..name.len() - extension.len()];
        match self.plan.part {
            NamePart::Whole => change(name),
            NamePart::Name => format!("{}{extension}", change(stem)),
            NamePart::Extension => match extension.strip_prefix('.') {
                Some(bare) => format!("{stem}.{}", change(bare)),
                None => name.to_owned(),
            },
        }
    }

    /// The preview of renaming `items`, as [`BulkRenamePlan::preview`].
    pub fn preview(&self, items: &[BulkItem], existing: &FolderNames, windows_names: bool) -> BulkPreview {
        let mut rows: Vec<BulkPreviewRow> = items
            .iter()
            .enumerate()
            .map(|(index, item)| BulkPreviewRow {
                new_name: self.new_name(item, index),
                item: item.clone(),
                conflict: None,
            })
            .collect();
        mark_conflicts(&mut rows, existing, windows_names);
        let conflicts = rows.iter().filter(|row| row.conflict.is_some()).count();
        BulkPreview { rows, conflicts }
    }
}

/// Marks each row whose new name is not valid, is shared within its
/// folder, or is taken by an item outside the batch.
fn mark_conflicts(rows: &mut [BulkPreviewRow], existing: &FolderNames, windows_names: bool) {
    let mut wanted: HashMap<(String, String), usize> = HashMap::new();
    let mut leaving: HashSet<(String, String)> = HashSet::new();
    for row in rows.iter() {
        let folder = folder_of(&row.item.uri);
        *wanted.entry((folder.clone(), row.new_name.clone())).or_default() += 1;
        leaving.insert((folder, row.item.name.clone()));
    }
    for row in rows.iter_mut() {
        if row.is_unchanged() {
            // Kept as it is; another item that wants the name is marked.
            let key = (folder_of(&row.item.uri), row.new_name.clone());
            if wanted.get(&key).copied().unwrap_or(0) > 1 {
                row.conflict = Some(BulkConflict::Duplicate);
            }
            continue;
        }
        if let Err(error) = validate_name(&row.new_name) {
            row.conflict = Some(BulkConflict::Invalid(error.to_string()));
            continue;
        }
        if has_unreadable_letters(row) {
            row.conflict = Some(BulkConflict::Invalid(crate::i18n::gettext(
                "This name has letters that can't be read and would be lost. Rename this item by itself.",
            )));
            continue;
        }
        if windows_names && has_windows_forbidden_character(&row.new_name) {
            row.conflict = Some(BulkConflict::Invalid(crate::i18n::gettext(
                "A file name can't contain any of the following characters: \\ / : * ? \" < > |",
            )));
            continue;
        }
        let folder = folder_of(&row.item.uri);
        let key = (folder.clone(), row.new_name.clone());
        if wanted.get(&key).copied().unwrap_or(0) > 1 {
            row.conflict = Some(BulkConflict::Duplicate);
            continue;
        }
        let taken = existing
            .get(&folder)
            .is_some_and(|names| names.contains(&row.new_name));
        if taken && !leaving.contains(&key) {
            row.conflict = Some(BulkConflict::Exists);
        }
    }
}

/// Whether the new name of `row` has the sign shown for a letter of its old
/// one that is no text: the file would get that sign for good.
fn has_unreadable_letters(row: &BulkPreviewRow) -> bool {
    let is_text = |uri: &str| {
        let name = gio::File::for_uri(uri).basename();
        name.is_none_or(|name| name.to_str().is_some())
    };
    row.new_name.contains(char::REPLACEMENT_CHARACTER) && !is_text(&row.item.uri)
}

/// The message for a pattern the regular expression engine refused.
fn regex_refusal(error: &regex::Error) -> OpsError {
    match error {
        regex::Error::CompiledTooBig(_) => {
            OpsError::failed(crate::i18n::gettext("This regular expression is too large."))
        }
        other => {
            // The engine's message ends with its one-line reason.
            let reason = other.to_string();
            let reason = reason
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .trim()
                .trim_start_matches("error: ")
                .to_owned();
            OpsError::failed(crate::i18n::format_message(
                "This regular expression is not valid: {reason}",
                &[("reason", &reason)],
            ))
        }
    }
}

/// The pieces of `template`.
fn parse_template(template: &str) -> Result<Vec<Piece>, OpsError> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut numbered = false;
    let mut rest = template;
    while let Some(character) = rest.chars().next() {
        if character == '{' {
            if let Some(end) = rest.find('}') {
                let token = &rest[1..end];
                if let Some(piece) = token_piece(token)? {
                    if !text.is_empty() {
                        pieces.push(Piece::Text(std::mem::take(&mut text)));
                    }
                    pieces.push(piece);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
        }
        if character == super::batch_rename::NUMBER_PLACEHOLDER && !numbered {
            // The first run of `#`, as the "Rename items" dialog numbers it.
            let run = rest
                .chars()
                .take_while(|next| *next == super::batch_rename::NUMBER_PLACEHOLDER)
                .count();
            if !text.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut text)));
            }
            pieces.push(Piece::Number {
                width: run.min(MAX_NUMBER_WIDTH),
            });
            numbered = true;
            rest = &rest[run..];
            continue;
        }
        text.push(character);
        rest = &rest[character.len_utf8()..];
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(pieces)
}

/// The piece `{token}` stands for, `None` for text that only looks like
/// a token (`{}` or `{ }`), or an error for an unknown token.
fn token_piece(token: &str) -> Result<Option<Piece>, OpsError> {
    let (key, argument) = match token.split_once(':') {
        Some((key, argument)) => (key, Some(argument)),
        None => (token, None),
    };
    if key.trim().is_empty() || key.contains(char::is_whitespace) {
        return Ok(None);
    }
    let unknown = || {
        OpsError::failed(crate::i18n::format_message(
            "The template has an unknown token: {token}",
            &[("token", &format!("{{{token}}}"))],
        ))
    };
    let piece = match (key, argument) {
        ("name", None) => Piece::Name,
        ("ext", None) => Piece::Extension,
        ("n", None) => Piece::Number { width: 0 },
        ("n", Some(width)) if !width.is_empty() && width.chars().all(|digit| digit.is_ascii_digit()) => {
            Piece::Number {
                width: width.parse::<usize>().unwrap_or(0).min(MAX_NUMBER_WIDTH),
            }
        }
        ("date", None) => Piece::Date {
            format: DEFAULT_DATE_FORMAT.to_owned(),
        },
        ("date", Some(format)) if !format.is_empty() => Piece::Date {
            format: format.to_owned(),
        },
        _ => return Err(unknown()),
    };
    Ok(Some(piece))
}

/// `modified`, a Unix time, in local time as `format` says: `YYYY`, `YY`,
/// `MM`, `DD`, `hh`, `mm` and `ss`, other text as it is. Empty without a
/// date.
fn formatted_date(modified: Option<i64>, format: &str) -> String {
    let Some(date) = modified.and_then(|seconds| glib::DateTime::from_unix_local(seconds).ok()) else {
        return String::new();
    };
    let fields = [
        ("YYYY", format!("{:04}", date.year())),
        ("YY", format!("{:02}", date.year().rem_euclid(100))),
        ("MM", format!("{:02}", date.month())),
        ("DD", format!("{:02}", date.day_of_month())),
        ("hh", format!("{:02}", date.hour())),
        ("mm", format!("{:02}", date.minute())),
        ("ss", format!("{:02}", date.second())),
    ];
    let mut formatted = String::new();
    let mut rest = format;
    'outer: while let Some(character) = rest.chars().next() {
        for (field, value) in &fields {
            if let Some(after) = rest.strip_prefix(field) {
                formatted.push_str(value);
                rest = after;
                continue 'outer;
            }
        }
        formatted.push(character);
        rest = &rest[character.len_utf8()..];
    }
    formatted
}

/// `text` in `case`.
fn changed_case(text: &str, case: CaseChange) -> String {
    match case {
        CaseChange::Unchanged => text.to_owned(),
        CaseChange::Lower => text.to_lowercase(),
        CaseChange::Upper => text.to_uppercase(),
        CaseChange::Title => {
            let mut changed = String::with_capacity(text.len());
            let mut starts_word = true;
            for character in text.chars() {
                if character.is_alphanumeric() || character == '\'' {
                    if starts_word {
                        changed.extend(character.to_uppercase());
                    } else {
                        changed.extend(character.to_lowercase());
                    }
                    starts_word = false;
                } else {
                    changed.push(character);
                    starts_word = true;
                }
            }
            changed
        }
        CaseChange::Sentence => {
            let mut changed = String::with_capacity(text.len());
            let mut started = false;
            for character in text.chars() {
                if !started && character.is_alphabetic() {
                    changed.extend(character.to_uppercase());
                    started = true;
                } else {
                    changed.extend(character.to_lowercase());
                }
            }
            changed
        }
    }
}

/// Renames every item of `renames` on a worker thread. The outcome lists
/// the renamed items where they are now, to select them, and how Undo
/// renames them back as one step.
///
/// # Errors
///
/// Two renames that give the same name in one folder, or a name that is
/// not valid, before anything is renamed. Items that cannot be renamed,
/// and the user's cancellation, are reported in [`TransferOutcome::result`].
pub async fn rename_bulk(
    renames: &[BulkRename],
    context: &OperationContext,
) -> Result<TransferOutcome, OpsError> {
    let renames = renames.to_vec();
    let context = context.clone();
    on_worker(move || rename_bulk_blocking(&renames, &context)).await
}

/// An item of a running bulk rename.
struct Pending {
    /// Its place in the batch, for the progress window's question.
    index: usize,
    /// Its folder.
    folder: String,
    /// Where it was before the batch.
    original_uri: String,
    /// Its name before the batch.
    original_name: String,
    /// Where it is now.
    uri: String,
    /// Its name now: its original name or a staging name.
    name: String,
    /// The name it gets.
    target: String,
}

/// Whose turn it is in a running bulk rename. The items are gone through
/// in their order, round after round, and one is renamed once no item
/// still to rename holds its new name. Each item that waits is found by
/// the name it waits for, so a long chain (1 to 2, 2 to 3, ...) costs one
/// look per item instead of a round over all of them.
struct Turns {
    /// The items whose turn has come, by round, then by position.
    ready: BinaryHeap<Reverse<(usize, usize)>>,
    /// The position of each item that waits, by the folder and the name.
    waiting: HashMap<(String, String), usize>,
    /// The round and position gone through last.
    reached: (usize, usize),
}

impl Turns {
    /// The turns of `pending`, none of which was renamed yet.
    fn of(pending: &[Option<Pending>]) -> Self {
        let items = || pending.iter().flatten().enumerate();
        let held: HashSet<(&str, &str)> = items()
            .map(|(_, item)| (item.folder.as_str(), item.name.as_str()))
            .collect();
        let mut ready = BinaryHeap::new();
        let mut waiting = HashMap::new();
        for (position, item) in items() {
            if held.contains(&(item.folder.as_str(), item.target.as_str())) {
                waiting.insert((item.folder.clone(), item.target.clone()), position);
            } else {
                ready.push(Reverse((0, position)));
            }
        }
        Self {
            ready,
            waiting,
            reached: (0, 0),
        }
    }

    /// Takes the item to rename now out of `pending`; `None` when each one
    /// left waits for another, in a cycle.
    fn next(&mut self, pending: &mut [Option<Pending>]) -> Option<Pending> {
        while let Some(Reverse(turn)) = self.ready.pop() {
            // One that could not be staged is no longer there.
            if let Some(item) = pending[turn.1].take() {
                self.reached = turn;
                return Some(item);
            }
        }
        None
    }

    /// `item` gives up the name it holds: the one item that may wait for
    /// it gets its turn, in this round when it comes later in it.
    fn give_up(&mut self, item: &Pending) {
        let name = (item.folder.clone(), item.name.clone());
        if let Some(position) = self.waiting.remove(&name) {
            let (round, reached) = self.reached;
            let round = if position > reached { round } else { round + 1 };
            self.ready.push(Reverse((round, position)));
        }
    }
}

/// Refuses `renames` when a new name is not valid or two give one folder
/// the same name, before anything is renamed.
fn check_new_names(renames: &[BulkRename]) -> Result<(), OpsError> {
    let mut targets = HashSet::new();
    for rename in renames {
        validate_name(&rename.new_name)?;
        if !targets.insert((folder_of(&rename.uri), rename.new_name.clone())) {
            return Err(OpsError::failed(crate::i18n::gettext(
                "Two items would get the same name.",
            )));
        }
    }
    Ok(())
}

/// [`rename_bulk`] on the calling thread.
fn rename_bulk_blocking(
    renames: &[BulkRename],
    context: &OperationContext,
) -> Result<TransferOutcome, OpsError> {
    check_new_names(renames)?;
    let mut pending: Vec<Option<Pending>> = renames
        .iter()
        .enumerate()
        .filter(|(_, rename)| rename.name != rename.new_name)
        .map(|(index, rename)| {
            Some(Pending {
                index,
                folder: folder_of(&rename.uri),
                original_uri: rename.uri.clone(),
                original_name: rename.name.clone(),
                uri: rename.uri.clone(),
                name: rename.name.clone(),
                target: rename.new_name.clone(),
            })
        })
        .collect();
    let count = pending.len();
    let mut outcome = TransferOutcome::default();
    let mut listed = ListedNames::default();
    let mut steps: Vec<RenamedPair> = Vec::new();
    let mut questions = ItemQuestions::new(context, TransferMode::Move);
    let mut turns = Turns::of(&pending);
    // The first item still to rename.
    let mut first = 0;
    loop {
        while pending.get(first).is_some_and(Option::is_none) {
            first += 1;
        }
        if first == pending.len() {
            break;
        }
        if context.cancel.is_cancelled() {
            outcome.result.cancelled = true;
            break;
        }
        if let Some(item) = turns.next(&mut pending) {
            turns.give_up(&item);
            let asked = asked_item(&item, count);
            let attempt = || rename_item_of_batch(&item.uri, &item.target, context, &mut listed);
            if let Some(done) = questions.run(&mut outcome.result, asked, attempt) {
                outcome.result.done.push(item.original_uri.clone());
                outcome.created.push(done.uri.clone());
                steps.push(RenamedPair {
                    original_uri: done.original_uri,
                    renamed_uri: done.uri,
                });
            } else {
                give_back_name(&item, &mut steps, context, &mut questions, &mut outcome.result);
                if outcome.result.cancelled {
                    break;
                }
            }
            continue;
        }
        // A cycle: its first item moves to a staging name, which frees
        // the name the next item wants.
        let staging = staging_name().map_err(OpsError::from)?;
        let Some(mut item) = pending[first].take() else {
            continue;
        };
        turns.give_up(&item);
        let asked = asked_item(&item, count);
        let attempt = || rename_item_blocking(&item.uri, &staging, context);
        if let Some(done) = questions.run(&mut outcome.result, asked, attempt) {
            steps.push(RenamedPair {
                original_uri: done.original_uri,
                renamed_uri: done.uri.clone(),
            });
            item.uri = done.uri;
            item.name = staging;
            pending[first] = Some(item);
        } else if outcome.result.cancelled {
            break;
        }
        // Else the cycle cannot be broken here: this item stays, and the
        // item that wanted its name is refused in turn.
    }
    // Cancelled: an item still under a staging name gets its own back.
    for item in pending.iter().flatten() {
        give_back_name(item, &mut steps, context, &mut questions, &mut outcome.result);
    }
    if !steps.is_empty() {
        outcome.undo = Some(UndoRecord::BatchRename { items: steps });
    }
    Ok(outcome)
}

/// The progress window's question about `item`, one of `count`.
fn asked_item(item: &Pending, count: usize) -> AskedItem<'_> {
    AskedItem {
        name: &item.original_name,
        uri: &item.original_uri,
        more_items: item.index + 1 < count,
    }
}

/// Gives `item`, left under a staging name, its original name back, also
/// after Cancel, and drops the step that took it away. A staging name it
/// keeps, because its name was taken meanwhile, stays in the Undo step,
/// is never deleted (OPS-038), and is told in the progress window and
/// recorded in `result` as needing recovery by hand.
fn give_back_name(
    item: &Pending,
    steps: &mut Vec<RenamedPair>,
    context: &OperationContext,
    questions: &mut ItemQuestions,
    result: &mut TransferResult,
) {
    if item.name == item.original_name {
        return;
    }
    // Cancel stops the batch, not the step that undoes its staging name.
    let uncancelled = OperationContext {
        cancel: Cancellation::new(),
        ..context.clone()
    };
    match rename_item_blocking(&item.uri, &item.original_name, &uncancelled) {
        Ok(_) => steps.retain(|step| step.renamed_uri != item.uri),
        Err(error) => {
            let kept = gio::File::for_uri(&item.uri).parse_name().to_string();
            let message = crate::i18n::format_message(
                "It was left as {kept}, as its name was taken: {reason} Undo or rename it by hand.",
                &[("kept", &kept), ("reason", &error.to_string())],
            );
            // The question describes the staged item that is left, not the
            // item that has taken its name.
            let asked = AskedItem {
                name: &item.original_name,
                uri: &item.uri,
                more_items: false,
            };
            questions.tell(result, asked, &OpsError::failed(message));
            if let Some(told) = result.errors.last().cloned() {
                result.recovery.push(told);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::file_uri;
    use crate::ops::WriteProtection;
    use crate::test_support::temporary_folder;

    fn item(name: &str, is_dir: bool) -> BulkItem {
        BulkItem {
            uri: format!("file:///tmp/fixture/{name}"),
            name: name.to_owned(),
            is_dir,
            modified: None,
        }
    }

    fn names(plan: &BulkRenamePlan, items: &[BulkItem]) -> Vec<String> {
        plan.preview(items, &FolderNames::new(), true)
            .expect("a valid plan")
            .rows
            .into_iter()
            .map(|row| row.new_name)
            .collect()
    }

    /// parity: OPS-053
    #[test]
    fn the_template_fills_in_names_numbers_and_dates() {
        let mut dated = item("IMG_2031.JPG", false);
        let seconds = glib::DateTime::from_local(2025, 7, 4, 9, 30, 0.0)
            .expect("a valid date")
            .to_unix();
        dated.modified = Some(seconds);
        let items = vec![dated, item("backup.tar.gz", false), item("Trip", true)];
        let plan = |template: &str| BulkRenamePlan {
            template: template.to_owned(),
            start: 7,
            step: 3,
            ..BulkRenamePlan::default()
        };

        assert_eq!(
            names(&plan("{n:03} {name}{ext}"), &items),
            ["007 IMG_2031.JPG", "010 backup.tar.gz", "013 Trip"]
        );
        assert_eq!(
            names(&plan("Holiday ###"), &items),
            ["Holiday 007.JPG", "Holiday 010.tar.gz", "Holiday 013"]
        );
        assert_eq!(names(&plan("{n}-{name}"), &items[1..2]), ["7-backup.tar.gz"]);
        assert_eq!(
            names(&plan("{date} {name}"), &items[..1]),
            ["2025-07-04 IMG_2031.JPG"]
        );
        assert_eq!(
            names(&plan("{date:YYMMDD_hhmm}"), &items[..1]),
            ["250704_0930.JPG"]
        );
        assert_eq!(names(&plan("{name}_{ext}"), &items[..1]), ["IMG_2031_.JPG"]);
        assert_eq!(
            names(&plan(""), &items),
            ["IMG_2031.JPG", "backup.tar.gz", "Trip"]
        );
        assert!(plan("{size}").compile().is_err());
        assert_eq!(names(&plan("{} {name}"), &items[2..]), ["{} Trip"]);
    }

    /// parity: OPS-053
    #[test]
    fn find_and_replace_takes_capture_groups_and_refuses_a_bad_pattern() {
        let items = vec![item("IMG_2031.JPG", false), item("img_2032.jpg", false)];
        let regex = BulkRenamePlan {
            find: r"img_(\d+)".to_owned(),
            replace: "Photo $1".to_owned(),
            use_regex: true,
            ..BulkRenamePlan::default()
        };
        let matching_case = BulkRenamePlan {
            match_case: true,
            ..regex.clone()
        };
        let literal = BulkRenamePlan {
            find: "jpg".to_owned(),
            replace: "$1png".to_owned(),
            part: NamePart::Extension,
            ..BulkRenamePlan::default()
        };
        let bad = BulkRenamePlan {
            find: "(unclosed".to_owned(),
            use_regex: true,
            ..BulkRenamePlan::default()
        };
        let huge = BulkRenamePlan {
            find: r"\w{1000}\w{1000}\w{1000}".to_owned(),
            use_regex: true,
            ..BulkRenamePlan::default()
        };

        assert_eq!(names(&regex, &items), ["Photo 2031.JPG", "Photo 2032.jpg"]);
        assert_eq!(names(&matching_case, &items), ["IMG_2031.JPG", "Photo 2032.jpg"]);
        assert_eq!(names(&literal, &items), ["IMG_2031.$1png", "img_2032.$1png"]);
        let refusal = bad.compile().expect_err("an unclosed group");
        assert!(
            refusal
                .to_string()
                .starts_with("This regular expression is not valid: "),
            "{refusal}"
        );
        assert!(huge.compile().is_err());
    }

    /// parity: OPS-053
    #[test]
    fn the_case_changes_in_the_chosen_part_and_prefix_and_suffix_frame_the_name() {
        let items = vec![item("my HOLIDAY photo.JPG", false), item("Old-notes.TXT", false)];
        let case = |case: CaseChange, part: NamePart| BulkRenamePlan {
            part,
            case,
            ..BulkRenamePlan::default()
        };

        assert_eq!(
            names(&case(CaseChange::Lower, NamePart::Whole), &items),
            ["my holiday photo.jpg", "old-notes.txt"]
        );
        assert_eq!(
            names(&case(CaseChange::Upper, NamePart::Name), &items),
            ["MY HOLIDAY PHOTO.JPG", "OLD-NOTES.TXT"]
        );
        assert_eq!(
            names(&case(CaseChange::Title, NamePart::Name), &items),
            ["My Holiday Photo.JPG", "Old-Notes.TXT"]
        );
        assert_eq!(
            names(&case(CaseChange::Sentence, NamePart::Name), &items),
            ["My holiday photo.JPG", "Old-notes.TXT"]
        );
        assert_eq!(
            names(&case(CaseChange::Lower, NamePart::Extension), &items),
            ["my HOLIDAY photo.jpg", "Old-notes.txt"]
        );
        let framed = BulkRenamePlan {
            prefix: "2025 ".to_owned(),
            suffix: " (edited)".to_owned(),
            ..BulkRenamePlan::default()
        };
        assert_eq!(
            names(&framed, &items[..1]),
            ["2025 my HOLIDAY photo (edited).JPG"]
        );
    }

    /// parity: OPS-053
    #[test]
    fn the_preview_marks_taken_shared_and_invalid_names_but_not_swaps() {
        let items = vec![item("a.txt", false), item("b.txt", false), item("c.txt", false)];
        let folder = folder_of(&items[0].uri);
        let existing: FolderNames = HashMap::from([(
            folder,
            ["a.txt", "b.txt", "c.txt", "taken.txt"]
                .map(str::to_owned)
                .into_iter()
                .collect(),
        )]);
        // a → b and b → a, a swap within the batch, while c stays.
        let mut swap: Vec<BulkPreviewRow> = items
            .iter()
            .zip(["b.txt", "a.txt", "c.txt"])
            .map(|(item, new_name)| BulkPreviewRow {
                item: item.clone(),
                new_name: new_name.to_owned(),
                conflict: None,
            })
            .collect();
        mark_conflicts(&mut swap, &existing, true);
        let taken = BulkRenamePlan {
            template: "taken".to_owned(),
            ..BulkRenamePlan::default()
        };
        let onto_unchanged = BulkRenamePlan {
            find: "a".to_owned(),
            replace: "c".to_owned(),
            ..BulkRenamePlan::default()
        };
        let invalid = BulkRenamePlan {
            template: "what?".to_owned(),
            ..BulkRenamePlan::default()
        };

        assert!(swap.iter().all(|row| row.conflict.is_none()), "{swap:?}");
        let taken = taken.preview(&items[..1], &existing, true).expect("valid");
        assert_eq!(taken.rows[0].conflict, Some(BulkConflict::Exists));
        assert_eq!(taken.conflicts, 1);
        let onto_unchanged = onto_unchanged.preview(&items, &existing, true).expect("valid");
        assert_eq!(onto_unchanged.rows[0].conflict, Some(BulkConflict::Duplicate));
        assert_eq!(onto_unchanged.rows[2].conflict, Some(BulkConflict::Duplicate));
        assert!(onto_unchanged.renames().is_none());
        let windows = invalid.preview(&items[..1], &existing, true).expect("valid");
        let linux = invalid.preview(&items[..1], &existing, false).expect("valid");
        assert!(matches!(windows.rows[0].conflict, Some(BulkConflict::Invalid(_))));
        assert_eq!(linux.rows[0].conflict, None);
    }

    /// parity: OPS-053, OPS-029
    #[test]
    fn a_swap_and_a_chain_are_renamed_and_undone_in_one_step() {
        let folder = temporary_folder();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(folder.path().join(name), name).expect("fixture file");
        }
        let uri = |name: &str| file_uri(&folder.path().join(name));
        let rename = |name: &str, new_name: &str| BulkRename {
            uri: uri(name),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
        };
        // a ↔ b, and c → d while d → e.
        let renames = vec![
            rename("a.txt", "b.txt"),
            rename("b.txt", "a.txt"),
            rename("c.txt", "d.txt"),
            rename("d.txt", "e.txt"),
        ];
        let context = OperationContext::new(WriteProtection::unrestricted());

        let outcome = rename_bulk_blocking(&renames, &context).expect("valid renames");

        let read = |name: &str| std::fs::read_to_string(folder.path().join(name)).expect("renamed");
        assert_eq!(read("a.txt"), "b.txt");
        assert_eq!(read("b.txt"), "a.txt");
        assert_eq!(read("d.txt"), "c.txt");
        assert_eq!(read("e.txt"), "d.txt");
        assert!(!folder.path().join("c.txt").exists());
        assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
        assert_eq!(outcome.result.done.len(), 4);
        let left: Vec<_> = std::fs::read_dir(folder.path()).expect("listed").collect();
        assert_eq!(left.len(), 4, "no staging name is left");
        let Some(UndoRecord::BatchRename { items }) = outcome.undo else {
            panic!("one Undo step");
        };

        let undone = super::super::undo_apply::undo_batch_rename(&items, &context);

        assert!(undone.errors.is_empty(), "{:?}", undone.errors);
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            assert_eq!(read(name), name);
        }
        assert!(!folder.path().join("e.txt").exists());
    }

    /// Numbers shifted up by one free the names from the last item to the
    /// first, and a middle item that cannot be renamed keeps its name: the
    /// ones before it are refused in turn, never put over it.
    ///
    /// parity: OPS-053
    #[test]
    fn a_renumbering_goes_from_its_free_end_and_stops_at_an_item_that_stays() {
        let folder = temporary_folder();
        let uri = |number: usize| file_uri(&folder.path().join(format!("Photo {number}.txt")));
        for number in 1..=6 {
            let path = folder.path().join(format!("Photo {number}.txt"));
            std::fs::write(path, number.to_string()).expect("fixture file");
        }
        let renames: Vec<BulkRename> = (1..=6)
            .map(|number| BulkRename {
                uri: uri(number),
                name: format!("Photo {number}.txt"),
                new_name: format!("Photo {}.txt", number + 1),
            })
            .collect();
        let kept = uri(3);
        let context = OperationContext::new(WriteProtection::new(move |asked| {
            if asked == kept {
                return Err(crate::transfer::TransferError::failed("Kept."));
            }
            Ok(())
        }));

        let outcome = rename_bulk_blocking(&renames, &context).expect("valid renames");

        let texts: Vec<Option<String>> = (1..=7)
            .map(|number| std::fs::read_to_string(folder.path().join(format!("Photo {number}.txt"))).ok())
            .collect();
        assert_eq!(
            texts,
            ["1", "2", "3", "", "4", "5", "6"].map(|text| (!text.is_empty()).then(|| text.to_owned()))
        );
        assert_eq!(outcome.result.done, [uri(6), uri(5), uri(4)]);
        assert_eq!(outcome.result.errors.len(), 3, "{:?}", outcome.result.errors);
        assert!(outcome.result.errors[0].starts_with("Photo 3.txt: "));
        let Some(UndoRecord::BatchRename { items }) = outcome.undo else {
            panic!("one Undo step");
        };
        let order: Vec<&String> = items.iter().map(|pair| &pair.original_uri).collect();
        assert_eq!(order, [&uri(6), &uri(5), &uri(4)]);
    }

    /// The items of a batch are taken in the order rounds over all of them
    /// would take, at one look each.
    ///
    /// parity: OPS-053
    #[test]
    fn whose_turn_it_is_follows_the_chains_in_the_order_of_rounds() {
        let order = |renames: &[(&str, &str)]| {
            let mut pending: Vec<Option<Pending>> = renames
                .iter()
                .enumerate()
                .map(|(index, (name, target))| {
                    Some(Pending {
                        index,
                        folder: "file:///work".to_owned(),
                        original_uri: format!("file:///work/{name}"),
                        original_name: (*name).to_owned(),
                        uri: format!("file:///work/{name}"),
                        name: (*name).to_owned(),
                        target: (*target).to_owned(),
                    })
                })
                .collect();
            let mut turns = Turns::of(&pending);
            let mut order = Vec::new();
            while let Some(item) = turns.next(&mut pending) {
                turns.give_up(&item);
                order.push(item.original_name);
            }
            order.join(" ")
        };

        assert_eq!(order(&[("1", "2"), ("2", "3"), ("3", "4")]), "3 2 1");
        assert_eq!(order(&[("3", "2"), ("2", "1"), ("1", "0")]), "1 2 3");
        assert_eq!(
            order(&[("2", "1"), ("1", "0"), ("4", "3"), ("3", "x")]),
            "1 3 2 4"
        );
        assert_eq!(
            order(&[("1", "2"), ("a", "b"), ("2", "3"), ("b", "c")]),
            "2 b 1 a"
        );
        assert_eq!(order(&[("a", "b"), ("b", "a"), ("c", "d")]), "c", "a and b wait");
    }

    /// parity: OPS-053
    #[test]
    fn a_staged_item_that_cannot_get_its_name_back_after_cancel_is_reported() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let folder = temporary_folder();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(folder.path().join(name), name).expect("fixture file");
        }
        let rename = |name: &str, new_name: &str| BulkRename {
            uri: file_uri(&folder.path().join(name)),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
        };
        // a.txt moves to a staging name, b.txt takes a.txt, and Cancel
        // comes before the staged item takes b.txt: a.txt is no longer free.
        let cancel = Cancellation::new();
        let fired = Arc::new(AtomicBool::new(false));
        let protection = {
            let (cancel, fired) = (cancel.clone(), fired.clone());
            WriteProtection::new(move |uri| {
                // Once the staged item exists: its own rename, not the one
                // that makes it.
                let staged = gio::File::for_uri(uri).path().is_some_and(|path| path.exists());
                if uri.contains(".winspace-transfer-") && staged && !fired.swap(true, Ordering::SeqCst) {
                    cancel.cancel();
                }
                Ok(())
            })
        };
        let context = OperationContext {
            cancel,
            ..OperationContext::new(protection)
        };

        let outcome = rename_bulk_blocking(&[rename("a.txt", "b.txt"), rename("b.txt", "a.txt")], &context)
            .expect("valid renames");

        assert!(outcome.result.cancelled);
        assert_eq!(
            std::fs::read_to_string(folder.path().join("a.txt")).expect("b.txt"),
            "b.txt"
        );
        let kept: Vec<String> = std::fs::read_dir(folder.path())
            .expect("listed")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".winspace-transfer-"))
            .collect();
        assert_eq!(kept.len(), 1, "the staged item is kept, never deleted");
        assert_eq!(outcome.result.recovery.len(), 1, "{:?}", outcome.result);
        assert!(
            outcome.result.recovery[0].contains(&kept[0]),
            "{:?}",
            outcome.result.recovery
        );
        assert_eq!(
            outcome.result.errors, outcome.result.recovery,
            "told once, as needing recovery"
        );
        assert!(
            outcome.result.recovery[0].starts_with("a.txt: It was left as "),
            "{:?}",
            outcome.result.recovery
        );
        let Some(UndoRecord::BatchRename { items }) = outcome.undo else {
            panic!("Undo can still put both back");
        };
        assert_eq!(items.len(), 2, "the staging step and b.txt → a.txt");
    }

    /// parity: OPS-053
    #[test]
    fn a_name_taken_on_disk_is_reported_and_the_rest_are_renamed() {
        let folder = temporary_folder();
        for name in ["one.txt", "two.txt", "Photo 2.txt"] {
            std::fs::write(folder.path().join(name), name).expect("fixture file");
        }
        let rename = |name: &str, new_name: &str| BulkRename {
            uri: file_uri(&folder.path().join(name)),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
        };
        let renames = vec![rename("one.txt", "Photo 1.txt"), rename("two.txt", "Photo 2.txt")];
        let context = OperationContext::new(WriteProtection::unrestricted());

        let outcome = rename_bulk_blocking(&renames, &context).expect("valid renames");

        assert!(folder.path().join("Photo 1.txt").is_file());
        assert_eq!(
            std::fs::read(folder.path().join("Photo 2.txt")).expect("kept"),
            b"Photo 2.txt"
        );
        assert!(folder.path().join("two.txt").is_file());
        assert_eq!(outcome.result.errors.len(), 1, "{:?}", outcome.result.errors);
        assert!(matches!(outcome.undo, Some(UndoRecord::BatchRename { items }) if items.len() == 1));
        let shared = vec![rename("one.txt", "x.txt"), rename("two.txt", "x.txt")];
        assert!(rename_bulk_blocking(&shared, &context).is_err());
    }

    /// A name that is not text does not get the sign shown in its place.
    ///
    /// parity: OPS-053
    #[test]
    fn a_name_that_is_not_text_is_not_written_back_in_other_letters() {
        let item = BulkItem {
            uri: "file:///srv/fixture/caf%E9.txt".to_owned(),
            name: "caf\u{fffd}.txt".to_owned(),
            is_dir: false,
            modified: None,
        };
        let preview = |plan: &BulkRenamePlan| {
            plan.preview(std::slice::from_ref(&item), &FolderNames::new(), false)
                .expect("a preview")
        };
        let dated = BulkRenamePlan {
            prefix: "2024 ".to_owned(),
            ..BulkRenamePlan::default()
        };
        assert_eq!(preview(&dated).conflicts, 1);
        let anew = BulkRenamePlan {
            template: "Trip {n}".to_owned(),
            ..BulkRenamePlan::default()
        };
        assert_eq!(preview(&anew).conflicts, 0, "a name without the letter");
    }
}
