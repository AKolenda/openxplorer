// SPDX-License-Identifier: AGPL-3.0-only
//! The shares and drives mounted in what is compressed, and those its links
//! lead to (ARC-023).
//!
//! The archive takes what is on them along, so the walk enters them. One
//! that does not answer would hold it for as long as it is silent, also
//! against Cancel, so each is asked first ([`SharesToRead`]). One that stays
//! silent or is gone is asked about as a copy asks: Try Again, Skip, which
//! leaves it out and compresses the rest, or Cancel. Each is asked about
//! once, however many links lead there.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::archive::ArchiveError;
use crate::mounted_shares::{not_answering, Answer, MountPoints, MountedPlace, SharesToRead};
use crate::transfer::{
    Cancellation, FailedItem, FailureAnswer, FailureCause, FailureQuestion, Progress, TransferError,
    TransferMode,
};

/// Asks each share or drive a compression comes to, and the user about one
/// that is not there.
pub(in crate::archive) struct MountedShares<'a> {
    mounts: MountPoints,
    /// Those mounted in the selection.
    places: Vec<MountedPlace>,
    shares: SharesToRead,
    question: Option<&'a mut FailureQuestion>,
    /// Told which share is waited for.
    emit: &'a mut dyn FnMut(Progress),
    /// The mounts that answered, which are not asked again.
    ready: HashSet<u64>,
    /// The mounts the user skipped.
    skipped: HashSet<u64>,
    /// The user skipped every later one too.
    skips_all: bool,
}

impl<'a> MountedShares<'a> {
    /// Asks `question` about those that are not there, without which they
    /// fail the work, and tells `emit` which one is waited for.
    pub(in crate::archive) fn new(
        question: Option<&'a mut FailureQuestion>,
        emit: &'a mut dyn FnMut(Progress),
    ) -> Self {
        Self {
            mounts: MountPoints::default(),
            places: Vec::new(),
            shares: SharesToRead::default(),
            question,
            emit,
            ready: HashSet::new(),
            skipped: HashSet::new(),
            skips_all: false,
        }
    }

    /// Asks what is mounted in the items at `uris`, all at once.
    pub(super) fn look_up(&mut self, uris: &[String], cancel: &Cancellation) -> Result<(), ArchiveError> {
        self.mounts = MountPoints::read();
        let paths = uris.iter().filter_map(|uri| local_path(&gio::File::for_uri(uri)));
        self.places = paths.flat_map(|path| self.mounts.within(&path)).collect();
        let places = self.places.clone();
        self.shares = SharesToRead::ask_all(places, cancel, &mut *self.emit)?;
        Ok(())
    }

    /// Whether `file`, called `name` in the archive, may be looked at: false
    /// when something is mounted there that the user left out.
    pub(super) fn may_enter(
        &mut self,
        file: &gio::File,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<bool, ArchiveError> {
        if self.places.is_empty() {
            return Ok(true);
        }
        let place = local_path(file).and_then(|path| self.places.iter().find(|place| place.path == path));
        match place.cloned() {
            Some(place) => self.is_there(&place, file, name, cancel),
            None => Ok(true),
        }
    }

    /// Whether the link at `link`, called `name` in the archive, may be
    /// followed: false when it leads to something the user left out.
    pub(super) fn may_follow(
        &mut self,
        link: &Path,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<bool, ArchiveError> {
        let mounts = std::mem::take(&mut self.mounts);
        let may_follow = mounts.may_follow(link, &mut |place| {
            self.is_there(place, &gio::File::for_path(link), name, cancel)
        });
        self.mounts = mounts;
        may_follow
    }

    /// Whether `place` answers, asking the user about `file`, called `name`
    /// in the archive, until it does or is left out.
    fn is_there(
        &mut self,
        place: &MountedPlace,
        file: &gio::File,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<bool, ArchiveError> {
        if self.ready.contains(&place.id()) {
            return Ok(true);
        }
        if self.skipped.contains(&place.id()) {
            return Ok(false);
        }
        loop {
            let error = match self.shares.ask(place, cancel, &mut *self.emit)? {
                Answer::Ready => {
                    self.ready.insert(place.id());
                    return Ok(true);
                }
                Answer::Gone(error) => TransferError::from(error),
                Answer::Silent => not_answering(),
            };
            let Some(question) = self.question.as_deref_mut().filter(|_| !self.skips_all) else {
                if self.skips_all {
                    return Ok(false);
                }
                return Err(error.into());
            };
            let item = FailedItem {
                cause: FailureCause::Compressing,
                administrator: false,
                ..FailedItem::new(TransferMode::Copy, name.to_owned(), &file.uri(), None, &error)
            };
            match question(&item) {
                FailureAnswer::Retry => {}
                FailureAnswer::Cancel => return Err(ArchiveError::Cancelled),
                answer => {
                    self.skips_all = answer == FailureAnswer::SkipAll;
                    self.skipped.insert(place.id());
                    return Ok(false);
                }
            }
        }
    }
}

/// The path of a `file:` item; the paths `GVfs` gives others do not count.
fn local_path(file: &gio::File) -> Option<PathBuf> {
    file.path().filter(|_| file.has_uri_scheme("file"))
}
