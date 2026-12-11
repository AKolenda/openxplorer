// SPDX-License-Identifier: AGPL-3.0-only
//! Source code in the quick preview, coloured by `syntect` with its own
//! Sublime Text grammars and themes, which are pure Rust (`fancy-regex`,
//! no Oniguruma). The file is read and coloured off the main thread; the
//! main thread only puts the text and its colours in a read-only view.
//!
//! As the Preview pane reads text, at most [`CODE_LIMIT`] bytes and
//! [`LINE_LIMIT`] lines are shown, and a file with a NUL byte is no text.
//! Only the first [`COLOURED_LINES`] lines are coloured, so a long file
//! shows at once; the rest is plain.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use gtk::gio;
use gtk::prelude::*;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, FontStyle, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// The most bytes of a file read, as the Preview pane's text page reads.
pub(super) const CODE_LIMIT: usize = 1024 * 1024;

/// The most lines shown, as the Preview pane's text page shows.
pub(super) const LINE_LIMIT: usize = 20_000;

/// The most lines coloured; the rest of a long file is plain.
const COLOURED_LINES: usize = 5_000;

/// The theme of a light window: dark text on white, as Visual Studio's.
const LIGHT_THEME: &str = "InspiredGitHub";

/// The theme of a dark window.
const DARK_THEME: &str = "base16-ocean.dark";

/// One coloured run of the text, in characters, as a text buffer counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Run {
    /// The first character.
    pub start: i32,
    /// The character after the last.
    pub end: i32,
    /// Its colour.
    pub colour: (u8, u8, u8),
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
}

/// The text of a file and its colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Coloured {
    /// The text shown.
    pub text: String,
    /// The runs whose colour is not the theme's own text colour.
    pub runs: Vec<Run>,
    /// The name of the grammar, such as "Rust".
    pub syntax: String,
    /// The file went on past what is shown.
    pub truncated: bool,
}

/// `syntect`'s grammars, loaded once, off the main thread.
fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// `syntect`'s themes, loaded once.
fn themes() -> &'static ThemeSet {
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    THEMES.get_or_init(ThemeSet::load_defaults)
}

/// The grammar of a file found by `key`, its extension or its whole
/// name; plain text when none is known.
fn syntax_for(key: &str) -> &'static SyntaxReference {
    let syntaxes = syntaxes();
    syntaxes
        .find_syntax_by_extension(key)
        .or_else(|| syntaxes.find_syntax_by_extension(&key.to_ascii_lowercase()))
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text())
}

/// The file at `path`, read and coloured as `key`'s grammar, in the
/// colours of a `dark` window or a light one; `None` when it is no plain
/// file or no text, or the read was cancelled. Blocks.
pub(super) fn read_code(
    path: &Path,
    key: &str,
    dark: bool,
    cancellable: &gio::Cancellable,
) -> Option<Coloured> {
    let file = super::open_plain_file(path)?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(CODE_LIMIT).unwrap_or(u64::MAX) + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if cancellable.is_cancelled() {
        return None;
    }
    let (text, truncated) = decode(&bytes)?;
    Some(colour(&text, truncated, key, dark, || cancellable.is_cancelled()))
}

/// The text of `bytes`, the first bytes of a file, cut to whole lines
/// within [`CODE_LIMIT`] and [`LINE_LIMIT`], and whether the file goes
/// on; `None` for a binary file (a NUL byte). A UTF-8 byte-order mark is
/// dropped; a few invalid bytes show as replacement characters.
pub(super) fn decode(bytes: &[u8]) -> Option<(String, bool)> {
    let mut truncated = bytes.len() > CODE_LIMIT;
    let bytes = &bytes[..bytes.len().min(CODE_LIMIT)];
    if bytes.contains(&0) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if truncated {
        // The last line was cut by the limit.
        if let Some(end) = text.rfind('\n') {
            text.truncate(end + 1);
        }
    }
    if let Some((end, _)) = text.match_indices('\n').nth(LINE_LIMIT - 1) {
        truncated |= end + 1 < text.len();
        text.truncate(end + 1);
    }
    Some((text, truncated))
}

/// `text` coloured as `key`'s grammar, until `cancelled` says to stop.
pub(super) fn colour(
    text: &str,
    truncated: bool,
    key: &str,
    dark: bool,
    cancelled: impl Fn() -> bool,
) -> Coloured {
    let syntax = syntax_for(key);
    let themes = themes();
    let theme: &Theme = themes
        .themes
        .get(if dark { DARK_THEME } else { LIGHT_THEME })
        .or_else(|| themes.themes.values().next())
        .expect("syntect ships its default themes");
    let plain = theme.settings.foreground.unwrap_or(Color::BLACK);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut runs = Vec::new();
    let mut offset: i32 = 0;
    let mut stopped = false;
    for (number, line) in LinesWithEndings::from(text).enumerate() {
        let length = i32::try_from(line.chars().count()).unwrap_or(i32::MAX);
        stopped = stopped || (number % 64 == 0 && cancelled());
        let colours_line = number < COLOURED_LINES && !stopped;
        if colours_line {
            if let Ok(pieces) = highlighter.highlight_line(line, syntaxes()) {
                let mut start = offset;
                for (style, piece) in pieces {
                    let end = start.saturating_add(i32::try_from(piece.chars().count()).unwrap_or(i32::MAX));
                    let bold = style.font_style.contains(FontStyle::BOLD);
                    let italic = style.font_style.contains(FontStyle::ITALIC);
                    let colour = style.foreground;
                    let is_plain = colour.r == plain.r && colour.g == plain.g && colour.b == plain.b;
                    if (!is_plain || bold || italic) && !piece.trim().is_empty() {
                        runs.push(Run {
                            start,
                            end,
                            colour: (colour.r, colour.g, colour.b),
                            bold,
                            italic,
                        });
                    }
                    start = end;
                }
            }
        }
        offset = offset.saturating_add(length);
    }
    Coloured {
        text: text.to_owned(),
        runs,
        syntax: syntax.name.clone(),
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code is coloured by its grammar: a Rust keyword and a string get
    /// colours of their own, which differ in a dark window.
    #[test]
    fn code_is_coloured_by_its_grammar() {
        let text = "fn main() {\n    let greeting = \"hello\";\n}\n";
        let light = colour(text, false, "rs", false, || false);
        assert_eq!(light.syntax, "Rust");
        assert_eq!(light.text, text);
        let keyword = light
            .runs
            .iter()
            .find(|run| run.start == 0)
            .expect("`fn` is coloured");
        assert_eq!(keyword.end, 2);
        let string_start = i32::try_from(text[..text.find('"').unwrap()].chars().count()).unwrap();
        assert!(
            light
                .runs
                .iter()
                .any(|run| run.start <= string_start && run.end > string_start),
            "the string is coloured: {:?}",
            light.runs
        );
        let dark = colour(text, false, "rs", true, || false);
        assert_ne!(light.runs, dark.runs, "a dark window has its own colours");
        let plain = colour(text, false, "no-such-language", false, || false);
        assert_eq!(plain.syntax, "Plain Text");
    }

    /// A binary file is no code; a long one is cut to whole lines and
    /// says it goes on; a byte-order mark is dropped.
    #[test]
    fn code_is_read_within_limits() {
        assert_eq!(decode(b"\x7fELF\0\0"), None);
        assert_eq!(
            decode(b"\xEF\xBB\xBFx = 1\n"),
            Some(("x = 1\n".to_owned(), false))
        );
        let long = "line\n".repeat(LINE_LIMIT + 10);
        let (text, truncated) = decode(long.as_bytes()).unwrap();
        assert!(truncated);
        assert_eq!(text.lines().count(), LINE_LIMIT);
        let wide = "x".repeat(CODE_LIMIT - 3) + "\nmore than the limit";
        let (text, truncated) = decode(wide.as_bytes()).unwrap();
        assert!(truncated && text.ends_with('\n'));
    }
}
