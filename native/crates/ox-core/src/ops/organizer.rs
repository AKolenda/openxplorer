// SPDX-License-Identifier: AGPL-3.0-only
//! The file organizer: rules that move or copy the files of a folder by
//! their name, size, age or kind, run only when the user asks.
//!
//! Windows 11 File Explorer has no organizer, so this is a power-user
//! feature: Settings > Files & folders' "File organizer rules"
//! (`fileOrganizer`) offers it, and Pure Windows mode turns it off. The
//! organizer never moves anything by itself: "Organize folder…" shows a
//! preview of every planned move and copy, and only Run organizer carries
//! it out, as one operation one Undo reverses. A rule may ask to be
//! suggested when its folder opens (off by default); the window then says
//! how many files match, and still runs nothing until asked.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `rules` | What a rule matches and where it puts files, and the checks every rule passes |
//! | `store` | `organizer-rules.json`: at most 100 rules, saved privately and atomically |
//! | `plan` | The preview: which files match and where they would go |
//! | `run` | Carrying out a preview through the transfer engine, with one Undo |

mod plan;
mod rules;
mod run;
mod store;

pub use plan::{
    count_suggested, display_folder, is_unfinished, preview_folder, rules_for_folder, suggests_in,
    OrganizePreview, PlannedAction, MAX_SCANNED, SETTLE_SECONDS,
};
pub use rules::{
    CompiledRule, ConflictChoice, FileFacts, FileKind, OrganizerRule, RuleAction, RuleCondition, RuleError,
    MAX_CONDITIONS, MAX_RULES,
};
pub use run::run_organizer;
pub use store::{new_rule_id, OrganizerRules, SaveError, ORGANIZER_RULES_FILE};
