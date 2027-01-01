// SPDX-License-Identifier: AGPL-3.0-only
//! Writing the planned members into the staging folder and publishing it.
//! Ports the loop of `ZipExtractor.extract` in
//! `v2.0.0:desktop/zip_extraction.py`.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::sync::Arc;

use super::limits::WrittenBytes;
use super::output::ExtractionOutput;
use super::plan::{ExtractionPlan, ExtractionSummary, PathKind, PlannedMember};
use super::staging::ExtractionStaging;
use super::ZipExtractor;
use crate::archive::pool::OrderedPool;
use crate::archive::progress::JobProgress;
use crate::archive::source::OpenedArchive;
use crate::archive::ArchiveError;
use crate::transfer::{Cancellation, Node};

/// The size of the blocks data is copied in (64 KiB).
const BLOCK_BYTES: usize = 64 * 1024;

/// An archive being read for extraction.
pub(super) type SourceArchive = OpenedArchive;

/// The most memory a file taken out of its archive for another thread
/// takes, and all of them together.
const TAKEN_BYTES: u64 = 16 * 1024 * 1024;
const TAKEN_TOTAL: u64 = 64 * 1024 * 1024;
/// The largest file unpacked beside others; a larger one is unpacked by
/// itself, reported block by block.
const BESIDE_BYTES: u64 = 32 * 1024 * 1024;
/// The fewest files worth starting threads for.
const MIN_FILES: usize = 8;

/// A file handed to another thread.
struct Handed {
    name: String,
    size: u64,
    /// The memory its data takes.
    taken: u64,
}

/// The files other threads unpack and write, in archive order.
struct Beside {
    pool: OrderedPool<Result<u64, ArchiveError>>,
    files: VecDeque<Handed>,
    taken: u64,
}

/// One extraction writing into its staging folder.
pub(super) struct Unpacking<'a> {
    extractor: &'a mut ZipExtractor,
    summary: ExtractionSummary,
    cancel: &'a Cancellation,
    written: WrittenBytes,
    files_done: usize,
}

impl<'a> Unpacking<'a> {
    /// An extraction of an archive `summary` describes, by `extractor`.
    pub(super) fn new(
        extractor: &'a mut ZipExtractor,
        summary: ExtractionSummary,
        cancel: &'a Cancellation,
    ) -> Self {
        Self {
            extractor,
            summary,
            cancel,
            written: WrittenBytes::default(),
            files_done: 0,
        }
    }

    /// Makes `staging` private, writes every planned member into it and
    /// publishes it as `target`.
    ///
    /// # Errors
    ///
    /// The first failure; the caller then removes `staging`.
    pub(super) fn run(
        &mut self,
        archive: &mut SourceArchive,
        plan: &ExtractionPlan,
        staging: &mut ExtractionStaging,
        target: &dyn Node,
    ) -> Result<(), ArchiveError> {
        staging.make_private()?;
        // A share is served one request at a time, so only a local folder
        // is written from several threads.
        let is_local = staging.folder().uri().starts_with("file:");
        let files = plan.members.iter().filter(|member| member.kind == PathKind::File);
        let mut beside = (is_local && files.count() >= MIN_FILES).then(|| Beside {
            pool: OrderedPool::new(usize::MAX),
            files: VecDeque::new(),
            taken: 0,
        });
        let written = self.write_members(archive, plan, staging, beside.as_mut());
        if let Some(beside) = &mut beside {
            // An earlier file's failure is the extraction's; and nothing
            // writes into the staging folder once this returns.
            self.finish_beside(beside, 0)?;
        }
        written?;
        self.cancel.check()?;
        staging.publish(target, self.cancel)
    }

    /// Writes every planned member into `staging`, small files through
    /// `beside`.
    fn write_members(
        &mut self,
        archive: &mut SourceArchive,
        plan: &ExtractionPlan,
        staging: &ExtractionStaging,
        mut beside: Option<&mut Beside>,
    ) -> Result<(), ArchiveError> {
        let mut folders = StagedFolders::new(staging.folder());
        for member in &plan.members {
            self.cancel.check()?;
            folders.create_folders(member, self.cancel)?;
            match (member.kind, &member.link_target) {
                (PathKind::File, _) => {
                    let file = folders.file(&member.segments);
                    if let Some(beside) = beside.as_deref_mut() {
                        if self.hand_out(beside, archive, member.index, file.as_ref())? {
                            continue;
                        }
                        self.finish_beside(beside, 0)?;
                    }
                    self.write_file(archive, member.index, file.as_ref())?;
                }
                // ARC-016: a checked relative link, created new; nothing is
                // ever written through it.
                (PathKind::Link, Some(target)) => {
                    let link = folders.file(&member.segments);
                    self.extractor
                        .output
                        .create_link(link.as_ref(), target, self.cancel)?;
                    self.files_done += 1;
                }
                // ARC-018: before anything of it is published; the user can
                // still write into it.
                (PathKind::Folder, _) => {
                    if let Some(recorded) = archive.recorded_permissions(member.index) {
                        let folder = folders.file(&member.segments);
                        self.extractor.output.restrict_folder(folder.as_ref(), recorded)?;
                    }
                }
                (PathKind::Link, None) => {}
            }
        }
        Ok(())
    }

    /// Hands the member at `index`, to be written into the new file
    /// `file`, to another thread when it is small, once there is room;
    /// `false` when it is not.
    fn hand_out(
        &mut self,
        beside: &mut Beside,
        archive: &mut SourceArchive,
        index: usize,
        file: &dyn Node,
    ) -> Result<bool, ArchiveError> {
        let member = &archive.members()[index];
        let (name, size) = (member.name.clone(), member.size);
        let modified = member.modified.to_unix_seconds();
        let recorded = archive.recorded_permissions(index);
        if size > BESIDE_BYTES {
            return Ok(false);
        }
        let Some(taken) = archive.take_member(index, TAKEN_BYTES)? else {
            return Ok(false);
        };
        let memory = taken.memory();
        while beside.pool.is_full() || (beside.taken + memory > TAKEN_TOTAL && beside.pool.len() > 0) {
            self.finish_beside(beside, beside.pool.len() - 1)?;
        }
        // The same item, for another thread.
        let folder = file.parent().ok_or(ArchiveError::IncompleteWrite)?;
        let file = folder.child(&file.name());
        let output = Arc::clone(&self.extractor.output);
        let (limits, cancel) = (self.extractor.limits, self.cancel.clone());
        beside.taken += memory;
        beside.files.push_back(Handed {
            name,
            size,
            taken: memory,
        });
        beside.pool.submit(move || {
            let mut written = WrittenBytes::default();
            taken.read_with(&cancel, |read| {
                write_blocks(
                    read,
                    (output.as_ref(), file.as_ref()),
                    (size, modified, recorded),
                    &cancel,
                    &mut |count| {
                        written.add(count);
                        limits.check_written(written, size)
                    },
                )
            })?;
            Ok(written.member)
        });
        Ok(true)
    }

    /// Takes in the files other threads wrote, in archive order, until at
    /// most `left` are still to come.
    ///
    /// # Errors
    ///
    /// The first one's failure.
    fn finish_beside(&mut self, beside: &mut Beside, left: usize) -> Result<(), ArchiveError> {
        while beside.pool.len() > left {
            let (Some(result), Some(file)) = (beside.pool.next(), beside.files.pop_front()) else {
                break;
            };
            beside.taken -= file.taken;
            let written = result??;
            self.written.start_member();
            self.report_file(&file.name, (0, file.size));
            self.written.add(usize::try_from(written).unwrap_or(usize::MAX));
            self.extractor.limits.check_written(self.written, file.size)?;
            if written > 0 {
                self.report_file(&file.name, (written, file.size));
            }
            self.files_done += 1;
        }
        Ok(())
    }

    /// Writes the member at `index` into the new file `file`.
    ///
    /// # Errors
    ///
    /// Damaged data, a write the destination did not fully accept, a
    /// member that yields more or fewer bytes than it declares, or the
    /// backend's error.
    fn write_file(
        &mut self,
        archive: &mut SourceArchive,
        index: usize,
        file: &dyn Node,
    ) -> Result<(), ArchiveError> {
        let member = &archive.members()[index];
        let (name, declared_size) = (member.name.clone(), member.size);
        let modified = member.modified.to_unix_seconds();
        let recorded = archive.recorded_permissions(index);
        let mut source = archive.open_member(index, self.extractor.password.as_ref())?;
        let output = Arc::clone(&self.extractor.output);
        let cancel = self.cancel;
        self.written.start_member();
        // OPS-021: every file, even an empty one, is reported as it starts,
        // as compression and copies report it.
        self.report_file(&name, (0, declared_size));
        write_blocks(
            &mut |block| source.read_chunk(block),
            (output.as_ref(), file),
            (declared_size, modified, recorded),
            cancel,
            &mut |count| {
                self.written.add(count);
                self.extractor.limits.check_written(self.written, declared_size)?;
                self.report_file(&name, (self.written.member, declared_size));
                Ok(())
            },
        )?;
        self.files_done += 1;
        Ok(())
    }

    /// Reports the file being extracted, `written` bytes into its
    /// `size`, with the bytes and files of the whole extraction (OPS-021),
    /// as a copy reports them.
    fn report_file(&mut self, name: &str, (written, size): (u64, u64)) {
        let file_number = self.files_done + 1;
        let file_count = self.summary.file_count;
        let label = crate::i18n::ngettext(
            "Extracting {name} · {number}/{count} file",
            "Extracting {name} · {number}/{count} files",
            count(file_count),
        );
        let label = crate::i18n::format_message(
            &label,
            &[
                ("name", name),
                ("number", &file_number.to_string()),
                ("count", &file_count.to_string()),
            ],
        );
        let job = JobProgress {
            bytes_done: self.written.total,
            bytes_total: self.summary.unpacked_bytes,
            files_done: count(self.files_done),
            files_total: count(file_count),
        };
        self.extractor.emit(job.file_report(label, name, (written, size)));
    }
}

/// Writes what `read` yields into the new file `file`, created through
/// `output`, and closes it with the time `modified` and without the rights
/// the permissions `recorded` lack; `check` is told the
/// size of each block before it is written, and may refuse it.
///
/// # Errors
///
/// Damaged data, a refusal of `check`, a write the destination did not
/// fully accept, a member that yields fewer bytes than its
/// `declared_size`, or the backend's error.
fn write_blocks(
    read: &mut dyn FnMut(&mut [u8]) -> Result<usize, ArchiveError>,
    (output, file): (&dyn ExtractionOutput, &dyn Node),
    (declared_size, modified, recorded): (u64, Option<u64>, Option<u32>),
    cancel: &Cancellation,
    check: &mut dyn FnMut(usize) -> Result<(), ArchiveError>,
) -> Result<(), ArchiveError> {
    let mut output = output.create(file, cancel)?;
    if let Some(recorded) = recorded {
        output.restrict(recorded);
    }
    // Room for one byte more than a small file holds, so it takes one
    // block; what is over is refused by `check`.
    let size = usize::try_from(declared_size.saturating_add(1)).unwrap_or(BLOCK_BYTES);
    let mut block = vec![0u8; size.min(BLOCK_BYTES)];
    let mut written = 0_u64;
    loop {
        cancel.check()?;
        let count = read(&mut block)?;
        if count == 0 {
            break;
        }
        check(count)?;
        let accepted = output.write_block(&block[..count], cancel)?;
        // ARC-013: a short write would leave a silently truncated file.
        if accepted != count {
            return Err(ArchiveError::IncompleteWrite);
        }
        written += count as u64;
    }
    output.close(modified)?;
    // ARC-017: a member that ends early is damaged or forged.
    if written != declared_size {
        return Err(ArchiveError::TruncatedMember);
    }
    Ok(())
}

/// `files` as a progress count.
pub(super) fn count(files: usize) -> u64 {
    u64::try_from(files).unwrap_or(u64::MAX)
}

/// The folders created in the staging folder so far, by path.
struct StagedFolders<'a> {
    root: &'a dyn Node,
    /// Created folders, keyed by their segments joined with `/`.
    created: HashMap<String, Box<dyn Node>>,
}

impl<'a> StagedFolders<'a> {
    fn new(root: &'a dyn Node) -> Self {
        Self {
            root,
            created: HashMap::new(),
        }
    }

    /// ARC-019: creates the folders `member`'s path implies, and the member
    /// itself for a folder entry, unless an earlier member created them.
    ///
    /// # Errors
    ///
    /// The backend's error when a folder cannot be created.
    fn create_folders(&mut self, member: &PlannedMember, cancel: &Cancellation) -> Result<(), ArchiveError> {
        let segments = &member.segments;
        let folder_depth = match member.kind {
            PathKind::Folder => segments.len(),
            PathKind::File | PathKind::Link => segments.len() - 1,
        };
        for depth in 1..=folder_depth {
            let key = segments[..depth].join("/");
            if self.created.contains_key(&key) {
                continue;
            }
            let folder = self.child(&segments[..depth - 1], &segments[depth - 1]);
            folder.create_directory(Some(cancel))?;
            self.created.insert(key, folder);
        }
        Ok(())
    }

    /// The node of the file with path `segments`, whose folders exist.
    fn file(&self, segments: &[String]) -> Box<dyn Node> {
        let (name, folder) = segments
            .split_last()
            .expect("a planned member path has at least one segment");
        self.child(folder, name)
    }

    /// The item `name` in the created folder `folder_segments`, or in the
    /// staging folder itself when that is empty.
    fn child(&self, folder_segments: &[String], name: &str) -> Box<dyn Node> {
        let parent = if folder_segments.is_empty() {
            self.root
        } else {
            self.created
                .get(&folder_segments.join("/"))
                .expect("folders are created parents first")
                .as_ref()
        };
        // ARC-014: `name` is a checked, single path component.
        parent.child(OsStr::new(name))
    }
}
