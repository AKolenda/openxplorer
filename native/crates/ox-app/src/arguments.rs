// SPDX-License-Identifier: AGPL-3.0-only
//! Preliminary command-line handling before `GApplication` parses the arguments.

use std::ffi::OsString;
use std::fmt::Write;
use std::os::unix::ffi::OsStrExt;

use gtk::prelude::*;
use gtk::{gio, glib};

/// The command line this process was started with, as text.
pub(crate) fn of_this_process() -> Vec<String> {
    as_text(std::env::args_os())
}

/// `arguments`, the program first, as text. Linux allows any byte in a
/// name, and `std::env::args` ends the process at one that is not UTF-8.
/// Such a location becomes its URI, which spells every byte out, also when
/// the command line goes on to a running instance; a relative one is
/// resolved against this process's working directory, as there. What is no
/// location, the program's own name or a mistyped option, only loses the
/// bytes that cannot be read.
fn as_text(arguments: impl IntoIterator<Item = OsString>) -> Vec<String> {
    let mut positional = false;
    let to_text = |(index, argument): (usize, OsString)| match argument.into_string() {
        Ok(text) => {
            positional |= index > 0 && text == "--";
            text
        }
        Err(raw) if index == 0 || (!positional && raw.as_bytes().starts_with(b"-")) => {
            raw.to_string_lossy().into_owned()
        }
        Err(raw) => location_uri(&raw),
    };
    arguments.into_iter().enumerate().map(to_text).collect()
}

/// The URI of the location `raw`, a path or a URI that is not UTF-8.
fn location_uri(raw: &OsString) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for &byte in raw.as_bytes() {
        if byte.is_ascii() {
            escaped.push(char::from(byte));
        } else {
            // Writing to a string never fails.
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    if glib::Uri::peek_scheme(&escaped).is_some() {
        return escaped;
    }
    gio::File::for_commandline_arg(raw).uri().into()
}

/// Options and locations, respecting the standard `--` option terminator.
pub(crate) struct Arguments<'a> {
    options: Vec<&'a String>,
    pub(crate) locations: Vec<&'a String>,
}

impl<'a> Arguments<'a> {
    /// Splits the whole command line, excluding the program and first `--`.
    pub(crate) fn parse(arguments: &'a [String]) -> Self {
        let mut parsed = Self {
            options: Vec::new(),
            locations: Vec::new(),
        };
        let mut positional = false;
        for argument in arguments.iter().skip(1) {
            if !positional && argument == "--" {
                positional = true;
            } else if !positional && argument.starts_with("--") {
                parsed.options.push(argument);
            } else {
                parsed.locations.push(argument);
            }
        }
        parsed
    }

    /// Whether an option appears before the terminator.
    pub(crate) fn has(&self, option: &str) -> bool {
        self.options.iter().any(|argument| argument.as_str() == option)
    }
}

/// Removes a launcher option while preserving positional arguments verbatim.
pub(crate) fn without_option(arguments: Vec<String>, option: &str) -> Vec<String> {
    let end = arguments
        .iter()
        .skip(1)
        .position(|argument| argument == "--")
        .map(|index| index + 1);
    arguments
        .into_iter()
        .enumerate()
        .filter_map(|(index, argument)| {
            let is_option = index > 0 && end.is_none_or(|end| index < end);
            (!is_option || argument != option).then_some(argument)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    #[test]
    fn option_like_filenames_and_a_second_separator_remain_positional() {
        let arguments = [
            "openxplorer",
            "--select",
            "--",
            "--quit",
            "--restart",
            "--version",
            "--",
        ]
        .map(str::to_owned);
        let parsed = Arguments::parse(&arguments);

        assert!(parsed.has("--select"));
        for name in ["--quit", "--restart", "--version", "--"] {
            assert!(!parsed.has(name));
        }
        assert_eq!(parsed.locations, arguments[3..].iter().collect::<Vec<_>>());
    }

    /// A location that is not UTF-8 becomes its URI, absolute, with every
    /// byte kept; everything else stays as it was typed.
    ///
    /// parity: INT-004
    #[test]
    fn a_location_that_is_not_utf8_becomes_its_uri() {
        let raw = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
        let folder = std::env::current_dir().expect("a working directory");
        let here = gio::File::for_path(folder).uri();
        let arguments = [
            raw(b"/opt/caf\xe9/openxplorer"),
            raw(b"--b\xe9d"),
            raw(b"--select"),
            raw(b"/srv/Fold\xe9r 1"),
            raw(b"l\xe9.txt"),
            raw(b"./x/../Fold\xe9r"),
            raw(b"file:///srv/Fold\xe9r"),
            raw("/srv/Größe".as_bytes()),
            raw(b"/srv/two\nlines"),
            raw(b"--"),
            raw(b"-\xe9"),
            raw(b"--quit"),
        ];

        assert_eq!(
            as_text(arguments),
            [
                "/opt/caf\u{fffd}/openxplorer",
                "--b\u{fffd}d",
                "--select",
                "file:///srv/Fold%E9r%201",
                &format!("{here}/l%E9.txt"),
                &format!("{here}/Fold%E9r"),
                "file:///srv/Fold%E9r",
                "/srv/Größe",
                "/srv/two\nlines",
                "--",
                &format!("{here}/-%E9"),
                "--quit",
            ]
        );
    }
}
