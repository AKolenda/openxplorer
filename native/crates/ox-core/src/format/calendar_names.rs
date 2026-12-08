// SPDX-License-Identifier: AGPL-3.0-only
//! Month and weekday names in the interface's language.
//!
//! `GLib`'s `%B`, `%b`, `%A` and `%a` take their names from the C
//! library's `LC_TIME` locale, which is the desktop's region, not the
//! language of the app's interface: a German interface on an
//! English system would say "Dienstag, 20. October 2026". [`format_time`]
//! writes those names from the interface's catalogue instead, and leaves
//! every other conversion to `GLib`. A name a catalogue does not have yet
//! is left to `GLib` too, so a partly translated interface keeps the
//! system's names rather than showing English ones.
//!
//! The names have contexts, as translators need them: `%B` is a month in
//! a date ("8 grudnia 2026", the genitive in Slavic languages) and `%OB`
//! the month on its own, as in a heading ("grudzień 2026"), as `GLib` and
//! the C library use the two conversions. `%b` and `%Ob` are one
//! abbreviation, `%A` and `%a` the weekday and its abbreviation.

use glib::DateTime;

/// Which of a month's names a conversion asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MonthForm {
    /// `%B`: the full name as it is written inside a date.
    InDate,
    /// `%OB`: the full name on its own, as in "December 2026".
    Standalone,
    /// `%b`, `%h` or `%Ob`.
    Abbreviated,
}

/// `time` written with the strftime-style `pattern` as
/// [`DateTime::format`] writes it, except that month and weekday names are
/// the interface's, not the system locale's. `None` if `GLib` cannot
/// format it.
pub fn format_time(time: &DateTime, pattern: &str) -> Option<String> {
    let resolved = with_names(pattern, time.month(), time.day_of_week());
    time.format(&resolved).ok().map(String::from)
}

/// `pattern` with each name conversion replaced by the name itself for
/// `month` (1–12) and `weekday` (1 Monday to 7 Sunday), escaped for
/// `GLib`. Other conversions and their flags, and a name the catalogue
/// lacks, stay as they are.
fn with_names(pattern: &str, month: i32, weekday: i32) -> String {
    let mut resolved = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(start) = rest.find('%') {
        resolved.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        // GLib's flags, then an alternative-form modifier, then the
        // conversion itself.
        let flags_end = rest
            .find(|c: char| !matches!(c, '-' | '_' | '0' | '^' | '#'))
            .unwrap_or(rest.len());
        let (flags, after_flags) = rest.split_at(flags_end);
        let (alternative, after_modifier) = match after_flags.strip_prefix(['O', 'E']) {
            Some(after) => (after_flags.starts_with('O'), after),
            None => (false, after_flags),
        };
        let Some(conversion) = after_modifier.chars().next() else {
            resolved.push('%');
            resolved.push_str(rest);
            return resolved;
        };
        let name = match conversion {
            'B' if alternative => month_name(month, MonthForm::Standalone),
            'B' => month_name(month, MonthForm::InDate),
            'b' | 'h' => month_name(month, MonthForm::Abbreviated),
            'A' => weekday_name(weekday, false),
            'a' => weekday_name(weekday, true),
            _ => None,
        };
        let taken = rest.len() - after_modifier.len() + conversion.len_utf8();
        if let Some(name) = name {
            let name = if flags.contains('^') {
                name.to_uppercase()
            } else {
                name
            };
            resolved.push_str(&name.replace('%', "%%"));
        } else {
            resolved.push('%');
            resolved.push_str(&rest[..taken]);
        }
        rest = &rest[taken..];
    }
    resolved.push_str(rest);
    resolved
}

/// The name of `month` (1–12) in `form`, in the interface's language;
/// `None` when its catalogue lacks it.
fn month_name(month: i32, form: MonthForm) -> Option<String> {
    use crate::i18n::pgettext_if_translated as pgettext;
    match form {
        MonthForm::InDate => match month {
            1 => pgettext("month in a date", "January"),
            2 => pgettext("month in a date", "February"),
            3 => pgettext("month in a date", "March"),
            4 => pgettext("month in a date", "April"),
            5 => pgettext("month in a date", "May"),
            6 => pgettext("month in a date", "June"),
            7 => pgettext("month in a date", "July"),
            8 => pgettext("month in a date", "August"),
            9 => pgettext("month in a date", "September"),
            10 => pgettext("month in a date", "October"),
            11 => pgettext("month in a date", "November"),
            _ => pgettext("month in a date", "December"),
        },
        MonthForm::Standalone => match month {
            1 => pgettext("month", "January"),
            2 => pgettext("month", "February"),
            3 => pgettext("month", "March"),
            4 => pgettext("month", "April"),
            5 => pgettext("month", "May"),
            6 => pgettext("month", "June"),
            7 => pgettext("month", "July"),
            8 => pgettext("month", "August"),
            9 => pgettext("month", "September"),
            10 => pgettext("month", "October"),
            11 => pgettext("month", "November"),
            _ => pgettext("month", "December"),
        },
        MonthForm::Abbreviated => match month {
            1 => pgettext("abbreviated month", "Jan"),
            2 => pgettext("abbreviated month", "Feb"),
            3 => pgettext("abbreviated month", "Mar"),
            4 => pgettext("abbreviated month", "Apr"),
            5 => pgettext("abbreviated month", "May"),
            6 => pgettext("abbreviated month", "Jun"),
            7 => pgettext("abbreviated month", "Jul"),
            8 => pgettext("abbreviated month", "Aug"),
            9 => pgettext("abbreviated month", "Sep"),
            10 => pgettext("abbreviated month", "Oct"),
            11 => pgettext("abbreviated month", "Nov"),
            _ => pgettext("abbreviated month", "Dec"),
        },
    }
}

/// The name of `weekday` (1 Monday to 7 Sunday), or its abbreviation, in
/// the interface's language; `None` when its catalogue lacks it.
fn weekday_name(weekday: i32, abbreviated: bool) -> Option<String> {
    use crate::i18n::pgettext_if_translated as pgettext;
    if abbreviated {
        match weekday {
            1 => pgettext("abbreviated weekday", "Mon"),
            2 => pgettext("abbreviated weekday", "Tue"),
            3 => pgettext("abbreviated weekday", "Wed"),
            4 => pgettext("abbreviated weekday", "Thu"),
            5 => pgettext("abbreviated weekday", "Fri"),
            6 => pgettext("abbreviated weekday", "Sat"),
            _ => pgettext("abbreviated weekday", "Sun"),
        }
    } else {
        match weekday {
            1 => pgettext("weekday", "Monday"),
            2 => pgettext("weekday", "Tuesday"),
            3 => pgettext("weekday", "Wednesday"),
            4 => pgettext("weekday", "Thursday"),
            5 => pgettext("weekday", "Friday"),
            6 => pgettext("weekday", "Saturday"),
            _ => pgettext("weekday", "Sunday"),
        }
    }
}
