// SPDX-License-Identifier: AGPL-3.0-only
//! The interface's translations (INT-031): gettext message catalogues in
//! the desktop's language.
//!
//! Every user-visible string goes through [`gettext`], [`ngettext`] or
//! [`pgettext`], with its English text as the message id, as GNOME and
//! KDE apps do. `native/tools/i18n.py` extracts those calls into the
//! template `native/po/openxplorer.pot`; a translator's `<lang>.po` is
//! compiled by the package build to
//! `<prefix>/share/locale/<lang>/LC_MESSAGES/<domain>.mo`, where the
//! domain is the package's own name ([`install`] takes it from the
//! caller, so the preview and the stable app never install a file both
//! packages own).
//!
//! At start-up [`install`] picks the catalogue of the first language the
//! desktop asks for that has one (`LANGUAGE`, then `LC_ALL`, `LC_MESSAGES`
//! and `LANG`, as `g_get_language_names` orders them), stopping at English,
//! the messages' own language, searching the
//! `locale` folder of every XDG data directory, so `/usr/share`,
//! `/usr/local/share` and a Flatpak's `/app/share` all work. Without one
//! the interface stays in English. The catalogue is read by this module
//! ([`mo`], [`plural`]) rather than by the C library, so no FFI is needed.

mod mo;

/// Reads `bytes` as a compiled catalog, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_mo(bytes: &[u8]) {
    let _ = mo::read(bytes);
}
mod plural;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use plural::Plural;

/// The stable app's gettext domain: the catalogues' file name without
/// `.mo`, and the template's name. The preview has its own
/// (`openxplorer-native`, ox-app's `I18N_DOMAIN`), because both packages
/// install into the same `share/locale` folder and no package format lets
/// two packages own one file (native/packaging/README.md).
pub const DOMAIN: &str = "openxplorer";

/// What separates a message's context from its id in a catalogue.
const CONTEXT_SEPARATOR: char = '\u{4}';

/// The catalogue the interface uses, once [`install`]ed.
static INSTALLED: OnceLock<Catalog> = OnceLock::new();

/// One language's translations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    /// Each message id, with its context in front, and its translations:
    /// one, or one per plural form.
    messages: HashMap<String, Vec<String>>,
    /// Which plural form a count takes.
    plural: Plural,
    /// The language folder the catalogue was found in, by [`Catalog::find`].
    language: Option<String>,
}

impl Catalog {
    /// Reads a compiled catalogue (`.mo`); `None` when `bytes` is not one.
    pub fn from_mo(bytes: &[u8]) -> Option<Self> {
        let messages = mo::read(bytes)?;
        let plural = messages
            .get("")
            .and_then(|header| header.first())
            .and_then(|header| Plural::from_header(header))
            .unwrap_or_default();
        Some(Self {
            messages,
            plural,
            language: None,
        })
    }

    /// The catalogue of `domain` for the first of `languages` that has one
    /// in a `<dir>/<language>/LC_MESSAGES` folder of `locale_dirs`.
    /// Languages are tried in order (`pt_BR` before `pt`); `C`, `POSIX`
    /// and plain `en` stand for untranslated English and end the search,
    /// so a desktop that asks for English first (`LANGUAGE=en_US:zh_CN`)
    /// stays in English while an `en_GB` catalogue is still found.
    pub fn find(domain: &str, locale_dirs: &[PathBuf], languages: &[String]) -> Option<Self> {
        let file = format!("{domain}.mo");
        let file = file.as_str();
        languages
            .iter()
            .take_while(|language| !matches!(language.as_str(), "C" | "POSIX" | "en"))
            .flat_map(|language| {
                locale_dirs
                    .iter()
                    .map(move |dir| (language, dir.join(language).join("LC_MESSAGES").join(file)))
            })
            .find_map(|(language, path)| {
                let mut catalog = read_catalog(&path)?;
                catalog.language = Some(language.clone());
                Some(catalog)
            })
    }

    /// The language whose folder the catalogue was found in (`zh_CN`),
    /// or `None` for one read otherwise.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// The translation of `msgid`, or `msgid` itself.
    pub fn gettext(&self, msgid: &str) -> String {
        self.lookup(msgid, 0).unwrap_or(msgid).to_owned()
    }

    /// Translates a message, then substitutes named `{placeholders}` once.
    /// Inserted values remain literal, including braces or other placeholders.
    pub fn format_message(&self, message: &str, values: &[(&str, &str)]) -> String {
        substitute(&self.gettext(message), values)
    }

    /// The translation of `msgid` in `context`, or `msgid` itself.
    pub fn pgettext(&self, context: &str, msgid: &str) -> String {
        let key = format!("{context}{CONTEXT_SEPARATOR}{msgid}");
        self.lookup(&key, 0).unwrap_or(msgid).to_owned()
    }

    /// The form of `msgid` (singular) or `plural` that `count` takes in
    /// the catalogue's language; English's when untranslated.
    pub fn ngettext(&self, msgid: &str, plural: &str, count: u64) -> String {
        let english = if count == 1 { msgid } else { plural };
        self.lookup(msgid, self.plural.form(count))
            .unwrap_or(english)
            .to_owned()
    }

    /// The translation `form` of `key`, if translated.
    fn lookup(&self, key: &str, form: usize) -> Option<&str> {
        let forms = self.messages.get(key)?;
        forms
            .get(form)
            .or_else(|| forms.first())
            .map(String::as_str)
            .filter(|text| !text.is_empty())
    }
}

/// The catalogue at `path`, if it exists and is one.
fn read_catalog(path: &Path) -> Option<Catalog> {
    let bytes = std::fs::read(path).ok()?;
    let catalog = Catalog::from_mo(&bytes);
    if catalog.is_none() {
        glib::g_warning!(crate::LOG_DOMAIN, "Not a message catalogue: {}", path.display());
    }
    catalog
}

/// The folders searched for catalogues: `locale` in the user's and every
/// system XDG data directory.
pub fn locale_dirs() -> Vec<PathBuf> {
    std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|dir| dir.join("locale"))
        .collect()
}

/// Uses the catalogue of the desktop's language for the rest of the run,
/// if one is installed; called once at start-up, before any text is
/// shown. `domain` is the running packaging channel's (ox-app passes its
/// `I18N_DOMAIN`). Returns whether a catalogue was found.
pub fn install(domain: &str) -> bool {
    let languages: Vec<String> = glib::language_names().iter().map(ToString::to_string).collect();
    let Some(catalog) = Catalog::find(domain, &locale_dirs(), &languages) else {
        return false;
    };
    INSTALLED.set(catalog).is_ok()
}

/// [`install`] for a program that runs with more rights than the user
/// whose environment chose `languages` (the administrator's deletion
/// helper): the catalogue is read only from the system's own
/// `/usr/share/locale`, never from a data folder the environment names,
/// and a language name that could step out of that folder is skipped.
/// Returns whether a catalogue was found.
pub fn install_system(domain: &str, languages: &[String]) -> bool {
    let languages: Vec<String> = languages
        .iter()
        .filter(|language| is_plain_name(language))
        .cloned()
        .collect();
    if !is_plain_name(domain) {
        return false;
    }
    let Some(catalog) = Catalog::find(domain, &[PathBuf::from(SYSTEM_LOCALE_DIR)], &languages) else {
        return false;
    };
    INSTALLED.set(catalog).is_ok()
}

/// The locale folder every package installs its catalogues in.
const SYSTEM_LOCALE_DIR: &str = "/usr/share/locale";

/// Whether `name` is a language or domain name that names one folder or
/// file and nothing else: letters, digits, `_`, `-`, `.` and `@`, not
/// starting with a dot.
pub(crate) fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'@'))
}

/// The translation of `msgid` in the interface's language.
pub fn gettext(msgid: &str) -> String {
    INSTALLED
        .get()
        .map_or_else(|| msgid.to_owned(), |catalog| catalog.gettext(msgid))
}

/// Marks a constant message for catalogue extraction without translating it
/// during constant evaluation. Translate it at the point where it is shown.
pub const fn message_id(message: &'static str) -> &'static str {
    message
}

/// Looks up a static message without allocating. Installed catalogues live
/// for the process lifetime, so labels can retain their static return types.
pub fn gettext_static(msgid: &'static str) -> &'static str {
    INSTALLED
        .get()
        .and_then(|catalog| catalog.lookup(msgid, 0))
        .unwrap_or(msgid)
}

/// The language of the catalogue the interface uses (`zh_CN`), or `None`
/// while it is in English.
pub fn interface_language() -> Option<&'static str> {
    INSTALLED.get().and_then(Catalog::language)
}

/// The translation of `msgid` in the interface's language; `None` while
/// the interface is in English or when its catalogue lacks the message.
pub fn translation(msgid: &'static str) -> Option<&'static str> {
    INSTALLED.get().and_then(|catalog| catalog.lookup(msgid, 0))
}

/// Whether the desktop's first language is English, or the C locale's
/// untranslated text; GIO's type descriptions are then English too.
pub fn desktop_language_is_english() -> bool {
    static IS_ENGLISH: OnceLock<bool> = OnceLock::new();
    *IS_ENGLISH.get_or_init(|| {
        glib::language_names()
            .first()
            .is_none_or(|name| is_english_name(name))
    })
}

/// Whether the language name `name` (`en_GB.UTF-8`, `C`) is English or the
/// C locale.
fn is_english_name(name: &str) -> bool {
    let language = name.split(['_', '.', '@']).next().unwrap_or_default();
    matches!(language, "en" | "C" | "POSIX")
}

/// Translates a message, then substitutes named `{placeholders}` once.
/// Names omitted from `values` remain visible; inserted filenames and other
/// values are never translated or interpreted as another placeholder.
pub fn format_message(message: &str, values: &[(&str, &str)]) -> String {
    substitute(&gettext(message), values)
}

fn substitute(message: &str, values: &[(&str, &str)]) -> String {
    let mut result = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else { break };
        let name = &rest[1..end];
        if let Some((_, value)) = values.iter().find(|(key, _)| *key == name) {
            result.push_str(value);
        } else {
            result.push_str(&rest[..=end]);
        }
        rest = &rest[end + 1..];
    }
    result.push_str(rest);
    result
}

/// The translation of `msgid` in `context`, for an id that needs telling
/// apart from the same English text elsewhere.
pub fn pgettext(context: &str, msgid: &str) -> String {
    INSTALLED
        .get()
        .map_or_else(|| msgid.to_owned(), |catalog| catalog.pgettext(context, msgid))
}

/// [`pgettext`] for a static message, without allocating the result, as
/// [`gettext_static`] does.
pub fn pgettext_static(context: &str, msgid: &'static str) -> &'static str {
    INSTALLED
        .get()
        .and_then(|catalog| catalog.lookup(&format!("{context}{CONTEXT_SEPARATOR}{msgid}"), 0))
        .unwrap_or(msgid)
}

/// The translation of `msgid` in `context`: `msgid` itself while the
/// interface is in English, and `None` when the interface's catalogue
/// has no translation for it, so the caller can fall back to the
/// system's own words rather than show English in a translated
/// interface.
pub fn pgettext_if_translated(context: &str, msgid: &str) -> Option<String> {
    match INSTALLED.get() {
        None => Some(msgid.to_owned()),
        Some(catalog) => catalog
            .lookup(&format!("{context}{CONTEXT_SEPARATOR}{msgid}"), 0)
            .map(str::to_owned),
    }
}

/// The singular `msgid` or the `plural` form for `count`, in the
/// interface's language. The text may hold `{count}`, which the caller
/// replaces.
pub fn ngettext(msgid: &str, plural: &str, count: u64) -> String {
    match INSTALLED.get() {
        Some(catalog) => catalog.ngettext(msgid, plural, count),
        None if count == 1 => msgid.to_owned(),
        None => plural.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A compiled catalogue of `messages` (id, translations) and a
    /// `Plural-Forms` header, as msgfmt writes it.
    fn mo_file(plural_forms: &str, messages: &[(&str, &[&str])]) -> Vec<u8> {
        let header = format!("Content-Type: text/plain; charset=UTF-8\nPlural-Forms: {plural_forms}\n");
        let mut entries: Vec<(String, String)> = vec![(String::new(), header)];
        entries.extend(
            messages
                .iter()
                .map(|(id, forms)| ((*id).to_owned(), forms.join("\0"))),
        );
        entries.sort();
        mo::write(&entries)
    }

    #[test]
    fn translated_messages_reorder_values_without_interpreting_their_contents() {
        let bytes = mo_file(
            "nplurals=2; plural=(n != 1);",
            &[("Copy {name} to {folder}", &["Do {folder}: {name}"])],
        );
        let catalog = Catalog::from_mo(&bytes).unwrap();
        let values = [("name", "{folder}.txt"), ("folder", "Example files")];
        assert_eq!(gettext_static("No catalogue label"), "No catalogue label");
        assert_eq!(
            catalog.format_message("Copy {name} to {folder}", &values),
            "Do Example files: {folder}.txt"
        );
        assert_eq!(
            format_message("Copy {name} to {folder}", &values),
            "Copy {folder}.txt to Example files"
        );
        assert_eq!(
            format_message("{missing} {name} {name} {unfinished", &values),
            "{missing} {folder}.txt {folder}.txt {unfinished"
        );
    }

    /// parity: INT-031
    #[test]
    fn the_catalogue_of_the_desktop_language_is_picked_up_with_its_plurals() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let messages = dir.path().join("pl").join("LC_MESSAGES");
        std::fs::create_dir_all(&messages).expect("catalogue folder");
        let catalog = mo_file(
            "nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);",
            &[
                ("Folder tree", &["Drzewo folderów"]),
                (
                    "{count} item",
                    &["{count} element", "{count} elementy", "{count} elementów"],
                ),
                ("menu\u{4}Open", &["Otwórz"]),
            ],
        );
        std::fs::write(messages.join("openxplorer.mo"), catalog).expect("catalogue");
        let languages = ["pl_PL.UTF-8", "pl_PL", "pl", "C"].map(String::from);

        let catalog = Catalog::find(DOMAIN, &[dir.path().to_owned()], &languages).expect("found");

        assert_eq!(catalog.gettext("Folder tree"), "Drzewo folderów");
        assert_eq!(catalog.gettext("Not translated"), "Not translated");
        assert_eq!(catalog.pgettext("menu", "Open"), "Otwórz");
        let items = |count| catalog.ngettext("{count} item", "{count} items", count);
        assert_eq!(
            [items(1), items(3), items(5), items(22)],
            [
                "{count} element",
                "{count} elementy",
                "{count} elementów",
                "{count} elementy"
            ]
        );
        let english = ["C".to_owned(), "pl".to_owned()];
        assert_eq!(Catalog::find(DOMAIN, &[dir.path().to_owned()], &english), None);
        let english_first = ["en_US", "en", "pl_PL", "pl", "C"].map(String::from);
        assert_eq!(
            Catalog::find(DOMAIN, &[dir.path().to_owned()], &english_first),
            None
        );
    }

    /// The catalogue says which language it was found for: the first of
    /// the desktop's languages that has one, not the first one asked for,
    /// so a desktop asking for French, then Polish, with only Polish
    /// installed, is in Polish and says so.
    ///
    /// parity: INT-031
    #[test]
    fn a_catalogue_names_the_language_it_was_found_for() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let messages = dir.path().join("pl").join("LC_MESSAGES");
        std::fs::create_dir_all(&messages).expect("catalogue folder");
        let catalog = mo_file("nplurals=1; plural=0;", &[("Folder tree", &["Drzewo folderów"])]);
        std::fs::write(messages.join("openxplorer.mo"), catalog).expect("catalogue");
        let languages = ["fr_FR.UTF-8", "fr_FR", "fr", "pl_PL", "pl", "C"].map(String::from);

        let catalog = Catalog::find(DOMAIN, &[dir.path().to_owned()], &languages).expect("found");

        assert_eq!(catalog.language(), Some("pl"));
    }

    /// No message says a drive is read-only or guesses why: like Windows
    /// Explorer, the app tries and shows the system's error.
    ///
    /// parity: DEV-015
    #[test]
    fn no_message_explains_a_read_only_drive() {
        let template = include_str!("../../../po/openxplorer.pot");
        for text in [
            "hibernat",
            "Fast startup",
            "Read-only drive",
            "This drive is read-only.",
        ] {
            assert!(!template.contains(text), "{text}");
        }
    }
}
