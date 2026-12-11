// SPDX-License-Identifier: AGPL-3.0-only
//! The command palette's fuzzy matcher: whether the typed letters appear
//! in a name in order, and how well.
//!
//! Every letter of the query (spaces left out, case ignored) must appear
//! in the name in order. Of all the ways they can, the best one counts:
//! a letter at the start of the name or of a word in it (after a space,
//! a separator such as `-`, `_`, `.` or `/`, or a capital after a small
//! letter) scores more, a letter right after the one before scores more,
//! and each letter skipped between two matched ones costs a little. So
//! "nt" finds New tab before Next tab, and "sh" finds Show hidden files
//! before Refresh. One pass of dynamic programming finds it, in time
//! proportional to the query's length times the name's.

/// The longest query matched, in letters; a longer one matches nothing.
const MAX_QUERY: usize = 64;
/// The most letters of a name looked at.
const MAX_TEXT: usize = 256;

/// Each matched letter.
const MATCH: i32 = 16;
/// A matched letter that starts the name.
const START: i32 = 32;
/// A matched letter that starts a word in the name.
const WORD_START: i32 = 24;
/// A matched capital after a small letter, as in `camelCase`.
const CAPITAL: i32 = 20;
/// A matched letter right after the one matched before it.
const CONSECUTIVE: i32 = 20;
/// The cost of each letter skipped before the first matched one, up to
/// [`MAX_LEADING`] letters.
const LEADING: i32 = 1;
/// The most letters before the first match that cost anything.
const MAX_LEADING: i32 = 12;
/// The cost of each letter skipped between two matched ones.
const GAP: i32 = 1;

/// A score that no match reaches.
const NONE: i32 = i32::MIN / 4;

/// How well a query matched a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct Match {
    /// The higher, the better.
    pub(in crate::window) score: i32,
    /// The positions, in characters, of the matched letters of the name.
    pub(in crate::window) positions: Vec<usize>,
}

/// Whether `character` separates words.
fn is_separator(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '-' | '_' | '.' | '/' | '\\' | ':' | ',' | '(' | ')' | '&' | '+'
        )
}

/// The bonus of a match at `index` of `text`, for where it is.
fn position_bonus(text: &[char], index: usize) -> i32 {
    let Some(before) = index.checked_sub(1).map(|at| text[at]) else {
        return START;
    };
    let character = text[index];
    if is_separator(before) && !is_separator(character) {
        WORD_START
    } else if before.is_lowercase() && character.is_uppercase() {
        CAPITAL
    } else {
        0
    }
}

/// The lower-case form of `character` the matcher compares.
fn folded(character: char) -> char {
    character.to_lowercase().next().unwrap_or(character)
}

/// How well `query` matches `text`, or `None` when some letter of the
/// query is not in `text` in order. An empty query matches every name,
/// with no letters marked.
pub(in crate::window) fn fuzzy_match(query: &str, text: &str) -> Option<Match> {
    let wanted: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(folded).collect();
    if wanted.is_empty() {
        return Some(Match {
            score: 0,
            positions: Vec::new(),
        });
    }
    let text: Vec<char> = text.chars().take(MAX_TEXT).collect();
    if wanted.len() > MAX_QUERY || wanted.len() > text.len() {
        return None;
    }
    let lowered: Vec<char> = text.iter().copied().map(folded).collect();
    let bonus: Vec<i32> = (0..text.len())
        .map(|index| position_bonus(&text, index))
        .collect();
    let columns = text.len();
    // best[i][j]: the best score of the query's first i + 1 letters with
    // the last of them at j; from[i][j]: where letter i - 1 was then.
    let mut best = vec![NONE; wanted.len() * columns];
    let mut from = vec![usize::MAX; wanted.len() * columns];
    for (j, &character) in lowered.iter().enumerate() {
        if character == wanted[0] {
            let leading = i32::try_from(j).unwrap_or(MAX_LEADING).min(MAX_LEADING);
            best[j] = MATCH + bonus[j] - LEADING * leading;
        }
    }
    for (i, &letter) in wanted.iter().enumerate().skip(1) {
        let (done, rest) = best.split_at_mut(i * columns);
        let previous = &done[(i - 1) * columns..];
        let current = &mut rest[..columns];
        // The best previous score, less the gap up to the column after
        // it, of every column at least two to the left.
        let mut run: Option<(i32, usize)> = None;
        for j in i..columns {
            if j >= 2 {
                let left = j - 2;
                if previous[left] > NONE {
                    let value = previous[left] + i32::try_from(left).unwrap_or(i32::MAX / 4);
                    if run.is_none_or(|(kept, _)| value > kept) {
                        run = Some((value, left));
                    }
                }
            }
            if lowered[j] != letter {
                continue;
            }
            let mut chosen: Option<(i32, usize)> = None;
            if previous[j - 1] > NONE {
                chosen = Some((previous[j - 1] + CONSECUTIVE, j - 1));
            }
            if let Some((value, left)) = run {
                let gapped = value - GAP * i32::try_from(j).unwrap_or(i32::MAX / 4) + GAP;
                if chosen.is_none_or(|(kept, _)| gapped > kept) {
                    chosen = Some((gapped, left));
                }
            }
            if let Some((score, left)) = chosen {
                current[j] = score + MATCH + bonus[j];
                from[i * columns + j] = left;
            }
        }
    }
    let last = wanted.len() - 1;
    let (end, score) = (0..columns)
        .map(|j| (j, best[last * columns + j]))
        .filter(|(_, score)| *score > NONE)
        .max_by_key(|(j, score)| (*score, std::cmp::Reverse(*j)))?;
    let mut positions = vec![end];
    let mut at = end;
    for i in (1..wanted.len()).rev() {
        at = from[i * columns + at];
        positions.push(at);
    }
    positions.reverse();
    Some(Match { score, positions })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of `names` that `query` matches, best first.
    fn ranked<'a>(query: &str, names: &[&'a str]) -> Vec<&'a str> {
        let mut found: Vec<(i32, usize, &str)> = names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| Some((fuzzy_match(query, name)?.score, index, *name)))
            .collect();
        found.sort_by_key(|(score, index, _)| (std::cmp::Reverse(*score), *index));
        found.into_iter().map(|(_, _, name)| name).collect()
    }

    #[test]
    fn every_letter_must_appear_in_order_ignoring_case_and_spaces() {
        assert!(fuzzy_match("nwtb", "New tab").is_some());
        assert!(fuzzy_match("NEW TAB", "new tab").is_some());
        assert!(fuzzy_match("new tab", "Newtab").is_some());
        assert!(fuzzy_match("bat", "New tab").is_none());
        assert!(fuzzy_match("tabs", "New tab").is_none());
        assert_eq!(
            fuzzy_match("", "Anything"),
            Some(Match {
                score: 0,
                positions: Vec::new()
            })
        );
    }

    #[test]
    fn the_matched_letters_are_marked_where_they_score_best() {
        // The word start "t" of "tab", not the "t" of "Next".
        assert_eq!(
            fuzzy_match("nt", "Next tab").map(|found| found.positions),
            Some(vec![0, 5])
        );
        // "doc" is the start of Documents, not letters scattered before.
        assert_eq!(
            fuzzy_match("doc", "Old Documents").map(|found| found.positions),
            Some(vec![4, 5, 6])
        );
        assert_eq!(
            fuzzy_match("éc", "Écran").map(|found| found.positions),
            Some(vec![0, 1])
        );
    }

    #[test]
    fn word_starts_and_runs_rank_before_scattered_letters() {
        assert_eq!(
            ranked("nt", &["Next tab", "New tab", "Paint"]),
            ["New tab", "Next tab", "Paint"]
        );
        assert_eq!(
            ranked("sh", &["Refresh", "Show hidden files"]),
            ["Show hidden files", "Refresh"]
        );
        assert_eq!(
            ranked("shf", &["Refresh folder", "Show hidden files"]),
            ["Show hidden files", "Refresh folder"]
        );
        assert_eq!(
            ranked("down", &["Move down a page", "Downloads"]),
            ["Downloads", "Move down a page"]
        );
        assert_eq!(
            ranked("cp", &["Copy as path", "Compact"]),
            ["Copy as path", "Compact"]
        );
        assert_eq!(ranked("pdf", &["myPdfFile", "updraft"]), ["myPdfFile", "updraft"]);
    }

    #[test]
    fn long_queries_and_names_stay_bounded() {
        let long_query = "a".repeat(MAX_QUERY + 1);
        assert!(fuzzy_match(&long_query, &"a".repeat(200)).is_none());
        let long_name = format!("{}z", "a".repeat(MAX_TEXT));
        // Only the first letters of a very long name are looked at.
        assert!(fuzzy_match("z", &long_name).is_none());
        assert!(fuzzy_match("aaa", &long_name).is_some());
    }
}
