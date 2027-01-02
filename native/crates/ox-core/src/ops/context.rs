// SPDX-License-Identifier: AGPL-3.0-only
//! What every file operation runs with, where its blocking work runs, and
//! how its yes-or-no questions to GIO honour the cancellation.
//!
//! The Python bridge gives each write a `GioCancellation` and the
//! `assert_writable` guard of `v2.0.0:desktop/previous_versions.py`, and runs it
//! on a worker thread (`start_worker` in `v2.0.0:desktop/winspace.py`). Here an
//! [`OperationContext`] carries the first two, and [`on_worker`] runs the
//! blocking part on GIO's pool of blocking-I/O threads, so the GTK main
//! loop keeps running while the caller awaits the result.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::error::OpsError;
use crate::transfer::{
    check_write_tree, check_write_tree_reading, refuse_linked_folders, Blocked, Cancellation, ChosenItems,
    CopyOptions, Emptied, FailedItem, FailureAnswer, FolderLinks, LinkConsent, MoveByCopyingItem, Node,
    NodeKind, ResumePoint, SourceChange, TransferEngine, TransferError, TransferJournal, UncertainLinks,
    Unreadable, UnstorableAnswer, UnstorableItem, WriteGuard,
};

/// Locations that must never change, such as previous versions
/// (snapshots). The app installs the check of its previous-versions
/// settings; every operation asks it before it changes anything.
#[derive(Clone, Default)]
pub struct WriteProtection {
    guard: Option<Arc<WriteGuard>>,
}

impl WriteProtection {
    /// No location is protected. Tests and locations without previous
    /// versions use this.
    pub fn unrestricted() -> Self {
        Self::default()
    }

    /// Protects every location `guard` refuses. The guard returns the
    /// refusal the user sees, like the previous-versions refusal of
    /// `PreviousVersions.assert_writable` in `v2.0.0:desktop/previous_versions.py`.
    pub fn new(guard: impl Fn(&str) -> Result<(), TransferError> + Send + Sync + 'static) -> Self {
        Self {
            guard: Some(Arc::new(guard)),
        }
    }

    /// Refuses a protected `uri`.
    ///
    /// # Errors
    ///
    /// The guard's refusal.
    pub(crate) fn check(&self, uri: &str) -> Result<(), OpsError> {
        self.check_item(uri).map_err(OpsError::from)
    }

    /// [`Self::check`] with the guard's own error, for a guard around this
    /// one.
    ///
    /// # Errors
    ///
    /// The guard's refusal.
    pub(super) fn check_item(&self, uri: &str) -> Result<(), TransferError> {
        self.guard.as_ref().map_or(Ok(()), |guard| guard(uri))
    }

    /// XFER-020: asks the protection about `destination` and every location
    /// below it, paired with `source`'s tree, before anything changes; about
    /// `source`'s tree too when `source_change` is [`SourceChange::Changed`].
    /// Nothing is followed through links. This is the transfer engine's own
    /// preflight, so the rule is enforced by one walk everywhere.
    ///
    /// # Errors
    ///
    /// The refusal for the first protected location, the nesting limit,
    /// cancellation, or a failure to inspect or list the tree.
    pub(crate) fn check_tree(
        &self,
        source: &dyn Node,
        destination: &dyn Node,
        cancel: &Cancellation,
        source_change: SourceChange,
    ) -> Result<(), OpsError> {
        check_write_tree(
            self.guard.as_deref(),
            source,
            None,
            Some(destination),
            cancel,
            source_change,
        )?;
        Ok(())
    }

    /// [`check_tree`](Self::check_tree) for a selected item of a paste,
    /// before any item runs. With [`Unreadable::NotWalked`], what cannot be
    /// read is left to the transfer engine, which asks about that item
    /// alone while the others go on (OPS-047), and checks it again before
    /// changing it. `source_kind` is what a listing just called `source`,
    /// or `None` to ask.
    ///
    /// # Errors
    ///
    /// The refusal for the first protected location, the nesting limit or
    /// cancellation; with [`Unreadable::Fails`], also a failure to read the
    /// tree.
    pub(crate) fn check_selected_tree(
        &self,
        source: &dyn Node,
        source_kind: Option<NodeKind>,
        destination: &dyn Node,
        cancel: &Cancellation,
        source_change: SourceChange,
        unreadable: Unreadable,
    ) -> Result<(), OpsError> {
        check_write_tree_reading(
            self.guard.as_deref(),
            source,
            source_kind,
            Some(destination),
            cancel,
            source_change,
            unreadable,
        )?;
        Ok(())
    }

    /// True when some location is protected.
    pub(crate) fn is_restricted(&self) -> bool {
        self.guard.is_some()
    }

    /// `engine` with this protection as its write guard, which it checks
    /// for every item of every tree before the item changes (XFER-020).
    pub(crate) fn install(&self, engine: TransferEngine) -> TransferEngine {
        match &self.guard {
            Some(guard) => {
                let guard = Arc::clone(guard);
                // An `admin://` item is the local item of the same path:
                // the guard knows protected locations by their `file:` URIs.
                engine.with_write_guard(move |uri: &str| guard(&crate::admin_copy::as_file_uri(uri)))
            }
            None => engine,
        }
    }
}

impl fmt::Debug for WriteProtection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WriteProtection")
            .field("is_restricted", &self.is_restricted())
            .finish()
    }
}

/// Asks the user, from the operation's worker thread, about an item the
/// destination cannot store (XFER-028), and waits for the answer.
#[derive(Clone)]
pub struct UnstorableAsker(Arc<dyn Fn(&UnstorableItem) -> UnstorableAnswer + Send + Sync>);

impl UnstorableAsker {
    /// An asker that answers with `ask`.
    pub fn new(ask: impl Fn(&UnstorableItem) -> UnstorableAnswer + Send + Sync + 'static) -> Self {
        Self(Arc::new(ask))
    }

    /// Asks about `item` and waits for the answer.
    pub fn ask(&self, item: &UnstorableItem) -> UnstorableAnswer {
        (self.0)(item)
    }
}

impl fmt::Debug for UnstorableAsker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("UnstorableAsker").finish_non_exhaustive()
    }
}

/// Asks the user, from the operation's worker thread, what to do about an
/// item that failed (OPS-047), and waits for the answer.
#[derive(Clone)]
pub struct FailureAsker(Arc<dyn Fn(&FailedItem) -> FailureAnswer + Send + Sync>);

impl FailureAsker {
    /// An asker that answers with `ask`.
    pub fn new(ask: impl Fn(&FailedItem) -> FailureAnswer + Send + Sync + 'static) -> Self {
        Self(Arc::new(ask))
    }

    /// Asks about `item` and waits for the answer.
    pub fn ask(&self, item: &FailedItem) -> FailureAnswer {
        (self.0)(item)
    }
}

impl fmt::Debug for FailureAsker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("FailureAsker").finish_non_exhaustive()
    }
}

/// Asks the user, from the operation's worker thread, whether moves the
/// backend cannot do natively are finished by copying and then removing the
/// originals (XFER-011, XFER-013), and waits for the answer.
#[derive(Clone)]
pub struct MoveByCopyingAsker(Arc<dyn Fn(&MoveByCopyingItem) -> bool + Send + Sync>);

impl MoveByCopyingAsker {
    /// An asker that answers with `ask`.
    pub fn new(ask: impl Fn(&MoveByCopyingItem) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(ask))
    }

    /// Asks about `item` and waits for the answer.
    pub fn ask(&self, item: &MoveByCopyingItem) -> bool {
        (self.0)(item)
    }
}

impl fmt::Debug for MoveByCopyingAsker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MoveByCopyingAsker")
            .finish_non_exhaustive()
    }
}

/// Asks the user, from the operation's worker thread, whether to empty a
/// folder on a share although nobody can tell whether it is or holds a link
/// (XFER-015), and waits for the answer. A Yes counts for the operation.
#[derive(Clone)]
pub struct UncertainLinksAsker {
    ask: Arc<dyn Fn(&UncertainLinks) -> bool + Send + Sync>,
    agreed: Arc<AtomicBool>,
}

impl UncertainLinksAsker {
    /// An asker that answers with `ask`.
    pub fn new(ask: impl Fn(&UncertainLinks) -> bool + Send + Sync + 'static) -> Self {
        Self {
            ask: Arc::new(ask),
            agreed: Arc::default(),
        }
    }

    /// Asks about `folder` and waits for the answer.
    pub fn ask(&self, folder: &UncertainLinks) -> bool {
        let agreed = self.agreed.load(Ordering::SeqCst) || (self.ask)(folder);
        self.agreed.store(agreed, Ordering::SeqCst);
        agreed
    }
}

impl fmt::Debug for UncertainLinksAsker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UncertainLinksAsker")
            .finish_non_exhaustive()
    }
}

/// What Replace does with the file it replaces.
///
/// The app's own choice is the default: the replaced file goes to the
/// Recycle Bin first, so Undo or a cancelled copy can bring it back.
/// Windows 11 overwrites it instead, and that is offered as a setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReplacedFiles {
    /// The replaced file goes to the Recycle Bin, where the desktop's
    /// Trash works (the default).
    #[default]
    RecycleBin,
    /// The incoming file overwrites the replaced one, which is gone, as in
    /// Windows 11. The incoming file is first written under a temporary
    /// name and swapped in at the end, so a cancelled or failed Replace
    /// keeps the old file.
    Overwrite,
}

/// The user's cancellation, the app's write protection and the questions
/// for one operation.
#[derive(Debug, Clone, Default)]
pub struct OperationContext {
    /// Stops the operation between steps and aborts in-flight GIO calls.
    /// Keep a clone to cancel from the interface.
    pub cancel: Cancellation,
    /// Locations the operation must not change.
    pub protection: WriteProtection,
    /// Asks about names and links the destination cannot store; without
    /// it they are attempted as they are.
    pub unstorable: Option<UnstorableAsker>,
    /// Asks whether moves the backend cannot do natively are finished by
    /// copying; without it they are refused and the source kept.
    pub move_by_copying: Option<MoveByCopyingAsker>,
    /// Asks what to do about an item that failed; without it the error is
    /// recorded and the next item runs.
    pub item_failure: Option<FailureAsker>,
    /// What Replace does with the file it replaces.
    pub replaced_files: ReplacedFiles,
    /// Whether copied files are checked before they are published, and
    /// the copy speed limit; the default copies as Windows does.
    pub copy_options: CopyOptions,
    /// Records what a copy or move does, so one the app never finished
    /// can be resumed; without it nothing is recorded.
    pub journal: Option<TransferJournal>,
    /// Tells links an SMB server follows from real folders, before a folder
    /// there is emptied; without it such a link is taken for a folder.
    pub folder_links: Option<Arc<dyn FolderLinks>>,
    /// Asks whether to empty a folder on a share where nobody can tell such
    /// links; without it the folder is left alone.
    pub uncertain_links: Option<UncertainLinksAsker>,
    /// The item an interrupted copy or move was copying, which this one
    /// resumes.
    pub resume: Option<ResumePoint>,
    /// What the user chose to delete ([`note_chosen_items`]); an item that is
    /// not noted is deleted by its address alone.
    ///
    /// [`note_chosen_items`]: super::note_chosen_items
    pub chosen: ChosenItems,
}

impl OperationContext {
    /// A context with a fresh cancellation and the given protection.
    pub fn new(protection: WriteProtection) -> Self {
        Self {
            cancel: Cancellation::new(),
            protection,
            unstorable: None,
            move_by_copying: None,
            item_failure: None,
            replaced_files: ReplacedFiles::default(),
            copy_options: CopyOptions::default(),
            journal: None,
            folder_links: None,
            uncertain_links: None,
            resume: None,
            chosen: ChosenItems::default(),
        }
    }

    /// `engine` with this context's write protection and questions
    /// installed.
    pub(crate) fn install(&self, engine: TransferEngine) -> TransferEngine {
        let mut engine = self
            .protection
            .install(engine)
            .with_copy_options(self.copy_options)
            .with_journal(self.journal.clone())
            .with_folder_links(self.folder_links.clone())
            .with_resume(self.resume.clone())
            .with_chosen_items(self.chosen.clone());
        if let Some(asker) = self.unstorable.clone() {
            engine = engine.with_unstorable_question(move |item: &UnstorableItem| asker.ask(item));
        }
        if let Some(asker) = self.move_by_copying.clone() {
            engine = engine.with_move_by_copying_question(move |item: &MoveByCopyingItem| asker.ask(item));
        }
        if let Some(asker) = self.uncertain_links.clone() {
            engine = engine.with_link_question(move |folder: &UncertainLinks| asker.ask(folder));
        }
        if let Some(asker) = self.item_failure.clone() {
            // Continue is only ever answered in that question (OPS-047).
            engine = engine
                .with_failure_question(move |item: &FailedItem| asker.ask(item))
                .with_elevation(crate::admin_copy::elevated_destination)
                .with_elevated_merge_check(crate::admin_copy::check_elevated_folder)
                .with_elevated_item(crate::admin_copy::elevated_item);
        }
        engine
    }

    /// XFER-015: refuses to empty the folder `folder` where it is, or holds,
    /// a link its server follows, as the engine does before it empties one.
    pub(crate) fn refuse_linked_folders(
        &self,
        folder: &dyn Node,
        blocked: Blocked,
        emptied: Emptied,
    ) -> Result<(), OpsError> {
        let mut consent = self
            .uncertain_links
            .clone()
            .map_or_else(LinkConsent::default, |asker| {
                LinkConsent::with_question(Box::new(move |folder: &UncertainLinks| asker.ask(folder)))
            });
        let kind = folder.info(Some(&self.cancel))?.kind;
        let links = self.folder_links.as_deref();
        refuse_linked_folders(
            links,
            &mut consent,
            folder,
            kind,
            (blocked, emptied),
            &self.cancel,
        )?;
        Ok(())
    }

    /// The GIO cancellable behind [`OperationContext::cancel`], for GIO
    /// calls.
    pub(crate) fn cancellable(&self) -> &gio::Cancellable {
        self.cancel.cancellable()
    }
}

/// Shown when blocking work ended without a result: a bug, never a user
/// error, reported instead of taking the window down.
const WORKER_STOPPED: &str =
    crate::i18n::message_id("The file operation stopped unexpectedly. Check the folder before trying again.");

/// Runs `work` on GIO's pool of blocking-I/O threads and waits for it
/// without blocking the caller's main loop.
///
/// # Errors
///
/// The error `work` returns, or a failure when `work` panicked.
pub(crate) async fn on_worker<T, F>(work: F) -> Result<T, OpsError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, OpsError> + Send + 'static,
{
    match gio::spawn_blocking(work).await {
        Ok(outcome) => outcome,
        Err(_panic) => Err(OpsError::failed(crate::i18n::gettext(WORKER_STOPPED))),
    }
}

/// The answer of `query`, a yes-or-no question to GIO, unless the user
/// cancelled while it ran.
///
/// Queries such as `Node::exists` and `Node::can_trash` answer "no" when
/// GIO fails, and GIO fails a query the user's cancellation abandoned. Read
/// as an answer, that "no" would make a taken name look free or a folder
/// look as if it had no Trash, and could start the very step the user just
/// stopped. So every such query is asked through this function, which
/// reports the cancellation instead.
///
/// # Errors
///
/// [`OpsError::Cancelled`] when `cancel` is cancelled once `query` has
/// returned, whatever it answered.
pub(crate) fn unless_cancelled<T>(cancel: &Cancellation, query: impl FnOnce() -> T) -> Result<T, OpsError> {
    let answer = query();
    cancel.check()?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ_ONLY: &str = "Previous-version locations are read-only in OpenXplorer.";

    /// A protection refusing everything below `/snapshots`.
    fn snapshot_protection() -> WriteProtection {
        WriteProtection::new(|uri: &str| {
            if uri.starts_with("file:///snapshots") {
                Err(TransferError::failed(READ_ONLY))
            } else {
                Ok(())
            }
        })
    }

    #[test]
    fn protection_refuses_only_what_its_guard_refuses() {
        let protection = snapshot_protection();

        let protected = protection.check("file:///snapshots/old");
        let writable = protection.check("file:///home/user");

        assert_eq!(protected, Err(OpsError::Failed(READ_ONLY.into())));
        assert_eq!(writable, Ok(()));
        assert!(protection.is_restricted());
        assert_eq!(WriteProtection::unrestricted().check("file:///snapshots"), Ok(()));
    }

    #[test]
    fn worker_results_and_panics_reach_the_caller() {
        let context = glib::MainContext::new();

        let value = context.block_on(on_worker(|| Ok(7)));
        let refused = context.block_on(on_worker::<(), _>(|| Err(OpsError::Cancelled)));
        let panicked = context.block_on(on_worker::<(), _>(|| {
            panic!("deliberate test panic: a worker bug must not take the window down")
        }));

        assert_eq!(value, Ok(7));
        assert_eq!(refused, Err(OpsError::Cancelled));
        assert_eq!(panicked, Err(OpsError::failed(WORKER_STOPPED)));
    }

    #[test]
    fn a_query_answered_after_a_cancellation_reports_the_cancellation() {
        let live = Cancellation::new();
        let cancelled = Cancellation::new();

        let answered = unless_cancelled(&live, || false);
        let abandoned = unless_cancelled(&cancelled, || {
            cancelled.cancel();
            false
        });

        assert_eq!(answered, Ok(false));
        assert_eq!(abandoned, Err(OpsError::Cancelled));
    }
}
