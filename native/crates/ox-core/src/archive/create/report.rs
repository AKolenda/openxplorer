// SPDX-License-Identifier: AGPL-3.0-only
//! How far a compression is, file by file and block by block, as a copy
//! reports it (OPS-021).
//!
//! With one thread, a file's bytes are done once they are read. With
//! workers the reading runs ahead: the reports then follow the bytes the
//! workers have taken in, and name the file those belong to.

use std::collections::VecDeque;

use super::chunks::Packing;
use super::fraction;
use crate::archive::progress::JobProgress;
use crate::transfer::{Progress, ProgressScope};

/// A file not yet reported as done.
struct Mark {
    label: String,
    name: String,
    size: u64,
    /// The bytes last reported of it; `None` before its first report.
    reported: Option<u64>,
}

/// Reports one compression to the progress window.
pub(super) struct Reporter<'a> {
    emit: &'a mut (dyn FnMut(Progress) + Send),
    /// What the files reported as done add up to.
    job: JobProgress,
    /// The files started and not reported as done, in order.
    marks: VecDeque<Mark>,
    /// Counts what workers take in, when there are any.
    packing: Option<Packing>,
}

impl<'a> Reporter<'a> {
    /// Reports a job of `bytes` in `files` files to `emit`.
    pub(super) fn new(
        emit: &'a mut (dyn FnMut(Progress) + Send),
        (bytes, files): (u64, u64),
        packing: Option<Packing>,
    ) -> Self {
        Self {
            emit,
            job: JobProgress {
                bytes_total: bytes,
                files_total: files,
                ..JobProgress::default()
            },
            marks: VecDeque::new(),
            packing,
        }
    }

    /// A folder is added.
    pub(super) fn folder(&mut self, label: String) {
        (self.emit)(Progress {
            label,
            fraction: fraction(self.job.bytes_done, self.job.bytes_total),
            scope: ProgressScope::Batch,
            bytes: None,
            items: None,
            name: None,
        });
    }

    /// The file `name` of `size` bytes is the next to be read.
    pub(super) fn start_file(&mut self, label: String, name: &str, size: u64) {
        self.marks.push_back(Mark {
            label,
            name: name.to_owned(),
            size,
            reported: None,
        });
        self.read(0);
    }

    /// `read` bytes of the file last started are read; workers count for
    /// themselves.
    pub(super) fn read(&mut self, read: u64) {
        match &self.packing {
            Some(packing) => {
                let taken = packing.taken();
                self.advance(taken);
            }
            None => self.advance(self.job.bytes_done + read),
        }
    }

    /// The file last started is read to its end.
    pub(super) fn end_file(&mut self) {
        if self.packing.is_none() {
            self.finish();
        }
    }

    /// Every file is done.
    pub(super) fn finish(&mut self) {
        self.advance(u64::MAX);
    }

    /// Reports the files up to `done` bytes into the job.
    fn advance(&mut self, done: u64) {
        while let Some(mark) = self.marks.front_mut() {
            // A file that grew since it was measured counts as measured.
            let written = done.saturating_sub(self.job.bytes_done).min(mark.size);
            for step in [0, written] {
                if mark.reported.is_some_and(|reported| reported >= step) {
                    continue;
                }
                mark.reported = Some(step);
                let current = JobProgress {
                    bytes_done: self.job.bytes_done + step,
                    ..self.job
                };
                (self.emit)(current.file_report(mark.label.clone(), &mark.name, (step, mark.size)));
            }
            // A finished file is let go once something comes after it.
            if done <= self.job.bytes_done + mark.size {
                return;
            }
            self.job.bytes_done += mark.size;
            self.job.files_done += 1;
            self.marks.pop_front();
        }
    }
}
