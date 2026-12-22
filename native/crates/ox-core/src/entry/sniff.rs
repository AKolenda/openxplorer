// SPDX-License-Identifier: AGPL-3.0-only
//! The content types of files whose name does not settle them.
//!
//! GIO compares such a file's first bytes with every rule of the shared
//! MIME database, about 60 microseconds a file, behind one lock for the
//! whole process: in a folder of screenshots, web pages or scripts that
//! took more time than everything else a listing does. [`Sniffer`] finds
//! the first rule that matches in the same compiled database
//! (`mime.cache`), without the lock.
//!
//! GIO still decides the type. What it decides depends on the name and on
//! what the bytes match ([`Finding`]), so it is asked once for each pair
//! and its answer is kept. When the database cannot be read here, or GIO
//! versions, which read a different number of bytes, could find different
//! rules, GIO is asked about the file itself.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// The bytes GIO reads of a file: 4 KiB in older versions, 16 KiB in newer,
/// or fewer when no rule reaches that far.
const SHORT_READ: usize = 4096;
const LONG_READ: usize = 16384;
/// The size of the header of a `mime.cache`.
const HEADER_LENGTH: usize = 40;
/// Where the header says where the list of rules is.
const RULES_OFFSET: usize = 24;
/// How deep rules nest before the database is taken for damaged.
const MOST_NESTED: usize = 16;
/// How many comparisons it may hold, some fifty times those of today's.
const MOST_COMPARISONS: usize = 100_000;
/// How much of a file without a rule decides whether it is text.
const TEXT_CHECKED: usize = 128;

/// What a file's first bytes say.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Finding {
    /// The type of the rule that matches, and its priority.
    rule: Option<(String, u32)>,
    /// The start has no control characters, as a text file has none.
    starts_as_text: bool,
    /// Nothing read has any.
    is_text: bool,
}

/// One comparison of a rule: any of `starts` positions from `start` on
/// holds `value`, under `mask`, and one of `children` matches too.
#[derive(Debug)]
struct Comparison {
    start: usize,
    starts: usize,
    value: Vec<u8>,
    mask: Option<Vec<u8>>,
    children: Vec<Comparison>,
}

/// One type's rule.
#[derive(Debug)]
struct Rule {
    content_type: String,
    priority: u32,
    any_of: Vec<Comparison>,
}

/// The rules of the databases GIO reads.
#[derive(Debug)]
pub(super) struct Sniffer {
    /// Each database's rules, in the order GIO tries them.
    databases: Vec<Vec<Rule>>,
    /// The bytes the rules reach.
    extent: usize,
    /// What the rules were read from.
    files: Vec<(PathBuf, SystemTime)>,
    /// What GIO decided, by the name's extension, the type the name alone
    /// suggests and what the bytes say.
    decided: Mutex<HashMap<(String, String, Finding), String>>,
}

impl Sniffer {
    /// The rules GIO uses now, read again only after they changed; `None`
    /// when GIO reads them from anything but compiled databases.
    pub(super) fn current() -> Option<Arc<Self>> {
        static CURRENT: Mutex<Option<Arc<Sniffer>>> = Mutex::new(None);

        let files = database_files()?;
        let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sniffer) = current.as_ref().filter(|sniffer| sniffer.files == files) {
            return Some(Arc::clone(sniffer));
        }
        let mut extent = 0;
        let mut databases = Vec::new();
        for (path, _) in &files {
            let database = std::fs::read(path).ok()?;
            let (rules, reach) = Database::new(&database).rules()?;
            extent = extent.max(reach);
            databases.push(rules);
        }
        let sniffer = Arc::new(Self {
            databases,
            extent,
            files,
            decided: Mutex::default(),
        });
        *current = Some(Arc::clone(&sniffer));
        Some(sniffer)
    }

    /// The most bytes of a file that [`Sniffer::find`] looks at.
    pub(super) fn length(&self) -> usize {
        if self.extent == 0 {
            LONG_READ
        } else {
            self.extent.min(LONG_READ)
        }
    }

    /// What `data`, a file's first [`Sniffer::length`] bytes, says; `None`
    /// when that depends on how much of it a GIO version reads.
    pub(super) fn find(&self, data: &[u8]) -> Option<Finding> {
        let finding = self.find_in(data);
        let same = data.len() <= SHORT_READ || self.find_in(&data[..SHORT_READ]) == finding;
        same.then_some(finding)
    }

    fn find_in(&self, data: &[u8]) -> Finding {
        let mut best: Option<&Rule> = None;
        for rules in &self.databases {
            let matching = rules.iter().find(|rule| any_matches(&rule.any_of, data));
            if let Some(rule) = matching {
                if rule.priority > best.map_or(0, |best| best.priority) {
                    best = Some(rule);
                }
            }
        }
        let is_control = |byte: u8| byte < 32 && !matches!(byte, b'\t' | b'\n' | b'\r');
        Finding {
            rule: best.map(|rule| (rule.content_type.clone(), rule.priority)),
            starts_as_text: !data.iter().take(TEXT_CHECKED).any(|byte| is_control(*byte)),
            // GLib's own idea of a control character.
            is_text: !data
                .iter()
                .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\t'..=b'\r' | 8)),
        }
    }

    /// GIO's type for the file called `name`, which its name alone does
    /// not settle but suggests is `suggested`, and whose bytes say
    /// `finding`; asked with `ask_gio` the first time.
    pub(super) fn decide(
        &self,
        name: &OsStr,
        suggested: String,
        finding: Finding,
        ask_gio: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let extension = std::path::Path::new(name)
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key = (extension, suggested, finding);
        let decided = || self.decided.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(content_type) = decided().get(&key) {
            return Some(content_type.clone());
        }
        let content_type = ask_gio()?;
        let mut decided = decided();
        if decided.len() >= MOST_DECIDED {
            decided.clear();
        }
        decided.insert(key, content_type.clone());
        Some(content_type)
    }
}

/// How many of GIO's decisions are kept.
const MOST_DECIDED: usize = 4096;

/// The compiled databases GIO reads, with the time each changed; `None`
/// when it reads one that is not compiled.
fn database_files() -> Option<Vec<(PathBuf, SystemTime)>> {
    let mut folders = vec![glib::user_data_dir()];
    folders.extend(glib::system_data_dirs());
    let mut files = Vec::new();
    for folder in folders.into_iter().map(|folder| folder.join("mime")) {
        let compiled = folder.join("mime.cache");
        if let Ok(changed) = std::fs::metadata(&compiled).and_then(|metadata| metadata.modified()) {
            files.push((compiled, changed));
        } else if ["globs2", "globs", "magic"]
            .iter()
            .any(|list| folder.join(list).exists())
        {
            return None;
        }
    }
    (!files.is_empty()).then_some(files)
}

/// The bytes of a `mime.cache`, read with every offset checked.
struct Database<'a> {
    bytes: &'a [u8],
    /// The comparisons read so far, those nested in others included.
    read: std::cell::Cell<usize>,
}

impl<'a> Database<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            read: std::cell::Cell::new(0),
        }
    }

    fn number(&self, offset: usize) -> Option<usize> {
        let bytes = self.bytes.get(offset..offset.checked_add(4)?)?;
        usize::try_from(u32::from_be_bytes(bytes.try_into().ok()?)).ok()
    }

    fn bytes(&self, offset: usize, length: usize) -> Option<Vec<u8>> {
        self.bytes
            .get(offset..offset.checked_add(length)?)
            .map(<[u8]>::to_vec)
    }

    /// Every rule in order, and how many bytes they reach; `None` for a
    /// file that is not a database of a version read here.
    fn rules(&self) -> Option<(Vec<Rule>, usize)> {
        let version = self.bytes.get(..4)?;
        if self.bytes.len() < HEADER_LENGTH || !matches!(version, [0, 1, 0, 1 | 2]) {
            return None;
        }
        let list = self.number(RULES_OFFSET)?;
        let (count, reach, first) = (self.number(list)?, self.number(list + 4)?, self.number(list + 8)?);
        let rules = (0..count)
            .map(|index| {
                let rule = first + 16 * index;
                let name = self.bytes.get(self.number(rule + 4)?..)?;
                let end = name.iter().position(|byte| *byte == 0)?;
                Some(Rule {
                    content_type: std::str::from_utf8(&name[..end]).ok()?.to_owned(),
                    priority: u32::try_from(self.number(rule)?).ok()?,
                    any_of: self.comparisons(self.number(rule + 12)?, self.number(rule + 8)?, 0)?,
                })
            })
            .collect::<Option<Vec<Rule>>>()?;
        Some((rules, reach))
    }

    fn comparisons(&self, first: usize, count: usize, depth: usize) -> Option<Vec<Comparison>> {
        if depth > MOST_NESTED {
            return None;
        }
        (0..count)
            .map(|index| {
                self.read.set(self.read.get() + 1);
                if self.read.get() > MOST_COMPARISONS {
                    return None;
                }
                let entry = first.checked_add(32 * index)?;
                let field = |number: usize| self.number(entry + 4 * number);
                let length = field(3)?;
                let mask = field(5)?;
                Some(Comparison {
                    start: field(0)?,
                    starts: field(1)?,
                    value: self.bytes(field(4)?, length)?,
                    mask: if mask == 0 {
                        None
                    } else {
                        Some(self.bytes(mask, length)?)
                    },
                    children: self.comparisons(field(7)?, field(6)?, depth + 1)?,
                })
            })
            .collect()
    }
}

/// Whether one of `comparisons` matches `data`.
fn any_matches(comparisons: &[Comparison], data: &[u8]) -> bool {
    comparisons.iter().any(|comparison| {
        comparison.is_in(data) && (comparison.children.is_empty() || any_matches(&comparison.children, data))
    })
}

impl Comparison {
    /// Whether `data` holds the value where it is looked for.
    fn is_in(&self, data: &[u8]) -> bool {
        let Some(data) = data.get(self.start..) else {
            return false;
        };
        let length = self.value.len();
        let end = data
            .len()
            .min(self.starts.saturating_add(length).saturating_sub(1));
        let data = &data[..end];
        if data.len() < length || self.starts == 0 {
            return false;
        }
        match (&self.mask, self.value.first()) {
            (Some(mask), _) => data.windows(length).any(|part| {
                let masked = part.iter().zip(mask).map(|(byte, mask)| byte & mask);
                masked.eq(self.value.iter().zip(mask).map(|(byte, mask)| byte & mask))
            }),
            (None, Some(first)) => {
                let places = &data[..=data.len() - length];
                places
                    .iter()
                    .enumerate()
                    .any(|(at, byte)| byte == first && data[at..at + length] == self.value[..])
            }
            (None, None) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contents of many types, and near misses of them.
    fn contents() -> Vec<Vec<u8>> {
        let mut contents: Vec<Vec<u8>> = [
            &b"plain words\n"[..],
            b"\0\x01\x02\xff",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            b"\x89PNG",
            b"<!DOCTYPE html>\n<html><body></body></html>",
            b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            b"#!/usr/bin/env python3\nprint(1)\n",
            b"#!/bin/sh\n",
            b"{\"a\": 1}",
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
            b"PK\x03\x04\x14\0\x06\0",
            b"\x1f\x8b\x08\0",
            b"%PDF-1.7\n",
            b"MZ\x90\0\x03",
            b"[Desktop Entry]\nType=Application\n",
            b"RIFF\x24\0\0\0WAVEfmt ",
            b"\xff\xd8\xff\xe0\0\x10JFIF\0",
            b"a line\x08\x0b\n",
            b"a line\x7f\n",
        ]
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect();
        let longer: Vec<Vec<u8>> = contents
            .iter()
            .flat_map(|start| {
                let words = b"some words over and over. ".iter().copied().cycle();
                let bytes = (0..=255_u8).cycle();
                [
                    start.iter().copied().chain(words).take(9000).collect(),
                    start.iter().copied().chain(bytes).take(20_000).collect(),
                    std::iter::repeat_n(b' ', 300)
                        .chain(start.iter().copied())
                        .collect::<Vec<u8>>(),
                ]
            })
            .collect();
        contents.extend(longer);
        contents
    }

    /// The rule found is the one GIO finds, and what GIO decided for a
    /// name and a finding is what it decides for every such file.
    ///
    /// parity: PERF-002
    #[test]
    fn the_types_are_those_gio_finds() {
        let Some(sniffer) = Sniffer::current() else {
            return;
        };
        for (number, data) in contents().iter().enumerate() {
            let data = &data[..data.len().min(sniffer.length())];
            let Some(finding) = sniffer.find(data) else {
                continue;
            };
            // Without a name the rule's type is GIO's answer.
            let (by_contents, _) = gio::content_type_guess(None::<&str>, Some(data));
            if let Some((content_type, _)) = &finding.rule {
                assert_eq!(*content_type, by_contents, "contents {number}");
            } else {
                assert!(
                    ["text/plain", "application/octet-stream"].contains(&by_contents.as_str()),
                    "contents {number} are {by_contents}"
                );
            }
            for extension in ["png", "html", "json", "md", "doc", "py", "ts", "exe", "ini", ""] {
                let name = format!("Sample {number}.{extension}");
                let name = name.trim_end_matches('.');
                let (suggested, uncertain) = gio::content_type_guess(Some(name), None::<&[u8]>);
                if !uncertain {
                    continue;
                }
                let asked = || Some(gio::content_type_guess(Some(name), Some(data)).0.into());
                let decided = sniffer.decide(name.as_ref(), suggested.into(), finding.clone(), asked);
                assert_eq!(decided, asked(), "{name}, contents {number}");
            }
        }
    }

    /// A damaged database is refused, never read out of bounds.
    #[test]
    fn a_damaged_database_is_refused() {
        assert!(Database::new(b"").rules().is_none());
        let mut database = vec![0; 64];
        database[..4].copy_from_slice(&[0, 1, 0, 2]);
        database[24..28].copy_from_slice(&40_u32.to_be_bytes());
        assert!(Database::new(&database)
            .rules()
            .is_some_and(|(rules, _)| rules.is_empty()));
        database[40..44].copy_from_slice(&9_u32.to_be_bytes());
        database[48..52].copy_from_slice(&60_u32.to_be_bytes());
        assert!(Database::new(&database).rules().is_none());
        database[24..28].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(Database::new(&database).rules().is_none());
    }
}
