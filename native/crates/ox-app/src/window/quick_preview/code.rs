// SPDX-License-Identifier: AGPL-3.0-only
//! Source code in the quick preview, coloured by `syntect` with its own
//! Sublime Text grammars and themes, which are pure Rust (`fancy-regex`,
//! no Oniguruma). The file is read and coloured off the main thread; the
//! main thread only puts the text and its colours in a read-only view.
//!
//! As the Preview pane reads text, at most [`CODE_LIMIT`] bytes and
//! [`LINE_LIMIT`] lines are shown, and a file with a NUL byte is no text.
//! Only the first [`COLOURED_LINES`] lines are coloured, so a long file
//! shows at once; the rest is plain. A very long line (a minified script)
//! is shown in pieces of [`LONG_LINE`] characters, as the Preview pane
//! shows one, since a text view lays out and colours a line as a whole;
//! what is copied has none of the added breaks.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use gtk::gio;
#[cfg(test)]
use gtk::glib;
use gtk::prelude::*;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, FontStyle, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use crate::window::details_pane::break_long_lines;

/// The most bytes of a file read, as the Preview pane's text page reads.
pub(super) const CODE_LIMIT: usize = 1024 * 1024;

/// The most lines shown, as the Preview pane's text page shows.
pub(super) const LINE_LIMIT: usize = 20_000;

/// The most lines coloured; the rest of a long file is plain.
const COLOURED_LINES: usize = 5_000;

/// The longest line shown as one; a longer one is broken there. Shorter
/// than the Preview pane's own limit: the time to colour a line grows with
/// the square of its length, and here every token has a colour.
const LONG_LINE: usize = 512;

/// The most characters of one line coloured. Colouring ends inside a
/// longer line, since the grammar needs whole lines to go on after it.
const COLOURED_LINE: usize = 128 * 1024;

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

impl Run {
    /// Whether `other` is drawn as this run is.
    fn has_look_of(&self, other: &Self) -> bool {
        self.colour == other.colour && self.bold == other.bold && self.italic == other.italic
    }
}

/// The text of a file and its colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Coloured {
    /// The text shown, its long lines broken.
    pub text: String,
    /// Where the line breaks added to long lines stand, in characters.
    pub breaks: Vec<i32>,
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
    let mut runs: Vec<Run> = Vec::new();
    let mut offset: i32 = 0;
    let mut stopped = false;
    for (number, line) in LinesWithEndings::from(text).enumerate() {
        let length = i32::try_from(line.chars().count()).unwrap_or(i32::MAX);
        stopped = stopped || (number % 64 == 0 && cancelled());
        let colours_line = number < COLOURED_LINES && !stopped;
        if colours_line {
            let cut = line.char_indices().nth(COLOURED_LINE).map(|(end, _)| end);
            stopped = cut.is_some();
            let line = &line[..cut.unwrap_or(line.len())];
            if let Ok(pieces) = highlighter.highlight_line(line, syntaxes()) {
                let mut start = offset;
                for (style, piece) in pieces {
                    let end = start.saturating_add(i32::try_from(piece.chars().count()).unwrap_or(i32::MAX));
                    let bold = style.font_style.contains(FontStyle::BOLD);
                    let italic = style.font_style.contains(FontStyle::ITALIC);
                    let colour = style.foreground;
                    let is_plain = colour.r == plain.r && colour.g == plain.g && colour.b == plain.b;
                    if (!is_plain || bold || italic) && !piece.trim().is_empty() {
                        let run = Run {
                            start,
                            end,
                            colour: (colour.r, colour.g, colour.b),
                            bold,
                            italic,
                        };
                        // A string and its quotes are pieces of one look.
                        match runs.last_mut() {
                            Some(last) if last.end == start && last.has_look_of(&run) => last.end = end,
                            _ => runs.push(run),
                        }
                    }
                    start = end;
                }
            }
        }
        offset = offset.saturating_add(length);
    }
    let (text, breaks) = break_long_lines(text, LONG_LINE);
    let breaks: Vec<i32> = breaks
        .into_iter()
        .map(|at| i32::try_from(at).unwrap_or(i32::MAX))
        .collect();
    move_past_breaks(&mut runs, &breaks);
    Coloured {
        text,
        breaks,
        runs,
        syntax: syntax.name.clone(),
        truncated,
    }
}

/// Puts the colours of code on its text, run by run.
#[derive(Debug)]
pub(super) struct Painter<'a> {
    buffer: gtk::TextBuffer,
    runs: &'a [Run],
    /// The tag of each look, with a run that has it.
    tags: Vec<(Run, gtk::TextTag)>,
    painted: usize,
}

impl<'a> Painter<'a> {
    /// The text of `code`, without colours yet.
    pub(super) fn new(code: &'a Coloured) -> Self {
        let buffer = gtk::TextBuffer::new(None);
        buffer.set_text(&code.text);
        if !code.breaks.is_empty() {
            // Text that is hidden is not copied. The line ends there all
            // the same.
            let added = gtk::TextTag::builder().invisible(true).build();
            buffer.tag_table().add(&added);
            for &at in &code.breaks {
                buffer.apply_tag(&added, &buffer.iter_at_offset(at), &buffer.iter_at_offset(at + 1));
            }
        }
        Self {
            buffer,
            runs: &code.runs,
            tags: Vec::new(),
            painted: 0,
        }
    }

    /// The text and the colours it has so far.
    pub(super) fn buffer(&self) -> &gtk::TextBuffer {
        &self.buffer
    }

    /// How many runs have their colour.
    pub(super) fn painted(&self) -> usize {
        self.painted
    }

    /// How many runs start in the first `lines` lines.
    pub(super) fn runs_in_lines(&self, lines: i32) -> usize {
        match self.buffer.iter_at_line(lines) {
            Some(end) => self.runs.partition_point(|run| run.start < end.offset()),
            None => self.runs.len(),
        }
    }

    /// Colours the next run.
    pub(super) fn paint_next(&mut self) {
        let Some(run) = self.runs.get(self.painted) else {
            return;
        };
        self.painted += 1;
        let tag = if let Some((_, tag)) = self.tags.iter().find(|(known, _)| known.has_look_of(run)) {
            tag.clone()
        } else {
            let (red, green, blue) = run.colour;
            let tag = gtk::TextTag::builder()
                .foreground(format!("#{red:02x}{green:02x}{blue:02x}"))
                .build();
            if run.bold {
                tag.set_weight(700);
            }
            if run.italic {
                tag.set_style(gtk::pango::Style::Italic);
            }
            self.buffer.tag_table().add(&tag);
            self.tags.push((*run, tag.clone()));
            tag
        };
        self.buffer.apply_tag(
            &tag,
            &self.buffer.iter_at_offset(run.start),
            &self.buffer.iter_at_offset(run.end),
        );
    }
}

/// Moves `runs`, in the characters of the file, to where they are in the
/// text shown, which has line breaks added at `breaks`.
fn move_past_breaks(runs: &mut [Run], breaks: &[i32]) {
    // The character of the file each added break stands before.
    let mut before = (0_i32..).zip(breaks).map(|(added, at)| at - added).peekable();
    let mut added = 0;
    for run in runs {
        while before.next_if(|&at| at <= run.start).is_some() {
            added += 1;
        }
        run.start += added;
        while before.next_if(|&at| at < run.end).is_some() {
            added += 1;
        }
        run.end += added;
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

    /// A colour, bold and italic; nothing for plain text.
    type Look = Option<((u8, u8, u8), bool, bool)>;

    /// What `runs` colour of `text`: each character with its look.
    fn looks(text: &str, runs: &[Run]) -> Vec<(char, Look)> {
        let mut looks: Vec<_> = text.chars().map(|c| (c, None)).collect();
        for run in runs {
            let range = usize::try_from(run.start).unwrap()..usize::try_from(run.end).unwrap();
            for look in &mut looks[range] {
                look.1 = Some((run.colour, run.bold, run.italic));
            }
        }
        looks
    }

    /// A line of many tokens, some of characters of several bytes.
    fn minified(characters: usize) -> String {
        "{\"id\":17,\"name\":\"Größe 大きさ\",\"on\":true},"
            .chars()
            .cycle()
            .take(characters)
            .collect()
    }

    /// A long line shows in pieces, so no line costs the text view more
    /// than [`LONG_LINE`] characters. Every character keeps the colour it
    /// has in the whole line, also in the lines after it.
    #[test]
    fn a_long_line_is_broken_and_keeps_its_colours() {
        for ending in ["\n", "\r\n"] {
            let long = minified(LONG_LINE * 3 + 7);
            let text = format!("[{ending}\t1,{ending}{long}{ending}\"last\"{ending}");
            let shown = colour(&text, false, "json", false, || false);
            assert!(shown.text.lines().all(|line| line.chars().count() <= LONG_LINE));
            assert_eq!(shown.breaks.len(), 3);
            assert!(
                shown
                    .runs
                    .windows(2)
                    .all(|pair| pair[0].end < pair[1].start || !pair[0].has_look_of(&pair[1])),
                "neighbours of one look are coloured in one go"
            );

            let mut plain = HighlightLines::new(syntax_for("json"), &themes().themes[LIGHT_THEME]);
            let foreground = themes().themes[LIGHT_THEME].settings.foreground.unwrap();
            let mut expected = Vec::new();
            for line in LinesWithEndings::from(&text) {
                for (style, piece) in plain.highlight_line(line, syntaxes()).unwrap() {
                    let colour = style.foreground;
                    let is_plain = colour == foreground && style.font_style.is_empty();
                    let look = (!is_plain && !piece.trim().is_empty()).then_some((
                        (colour.r, colour.g, colour.b),
                        style.font_style.contains(FontStyle::BOLD),
                        style.font_style.contains(FontStyle::ITALIC),
                    ));
                    expected.extend(piece.chars().map(|c| (c, look)));
                }
            }
            let added: Vec<usize> = shown
                .breaks
                .iter()
                .map(|&at| usize::try_from(at).unwrap())
                .collect();
            let kept: Vec<_> = looks(&shown.text, &shown.runs)
                .into_iter()
                .enumerate()
                .filter(|(at, _)| !added.contains(at))
                .map(|(_, look)| look)
                .collect();
            assert!(kept == expected, "the text and its colours are the file's");
        }
        let exact = format!("{}\r\nx\n", "a".repeat(LONG_LINE));
        let shown = colour(&exact, false, "json", false, || false);
        assert_eq!((shown.text, shown.breaks), (exact, Vec::new()));
    }

    /// Of an enormous line the start is coloured, and nothing after it.
    #[test]
    fn colouring_ends_inside_an_enormous_line() {
        let text = minified(COLOURED_LINE + 5000) + "\n\"last\"\n";
        let shown = colour(&text, false, "json", false, || false);
        let added = i32::try_from(COLOURED_LINE / LONG_LINE).unwrap();
        let end = i32::try_from(COLOURED_LINE).unwrap() + added;
        let last = shown.runs.last().expect("the start is coloured");
        assert!(last.end <= end && last.end > end - 100, "{last:?}");
    }

    /// Copying from a broken line gives the file's own text.
    #[gtk::test]
    fn copied_code_has_no_added_line_breaks() {
        let text = format!("[\n{}\n]\n", minified(LONG_LINE * 2 + 50));
        let shown = colour(&text, false, "json", false, || false);
        let mut painter = Painter::new(&shown);
        while painter.painted() < shown.runs.len() {
            painter.paint_next();
        }
        let buffer = painter.buffer();
        let (start, end) = buffer.bounds();
        assert_eq!(buffer.line_count(), 6);
        assert_eq!(buffer.text(&start, &end, true), shown.text);
        buffer.select_range(&start, &end);
        let clipboard = gtk::gdk::Display::default().expect("a display").clipboard();
        buffer.copy_clipboard(&clipboard);
        let copied = glib::MainContext::default().block_on(clipboard.read_text_future());
        assert_eq!(
            copied.expect("the text is copied").as_deref(),
            Some(text.as_str())
        );
    }
}
