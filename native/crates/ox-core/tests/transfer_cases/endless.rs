// SPDX-License-Identifier: AGPL-3.0-only
//! Files on an SMB share that never end, such as `dev/zero` on a shared
//! system drive: the server says they hold 0 bytes.

use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{Cancellation, ConflictPolicy, FailureAnswer, Node, TransferError};

use crate::transfer_support::{
    local::{LocalNode, Provider},
    *,
};

/// What one read of a device brings.
const BLOCK: u64 = 1024 * 1024;

/// A shared system drive: `zero` never ends, and every other file is
/// copied as it is.
#[derive(Default)]
struct SystemDrive {
    sent: AtomicU64,
}

impl Provider for SystemDrive {
    fn is_on_share(&self) -> bool {
        true
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        node.local_copy_file(target, cancel, progress)?;
        let mut sent = 0;
        while node.uri().ends_with("/zero") {
            cancel.check()?;
            sent += BLOCK;
            self.sent.store(sent, Ordering::Relaxed);
            assert!(sent < 1024 * BLOCK, "the copy never ends");
            progress(sent, 0);
        }
        Ok(())
    }
}

/// The device is asked about by itself, one at a time and among many small
/// files copied at once, and the rest of its folder is copied.
///
/// parity: XFER-018, OPS-047
#[test]
fn a_file_that_never_ends_is_not_copied() {
    for workers in [1, 4] {
        let fixture = Fixture::new();
        let dev = fixture.source_folder.join("dev");
        fs::create_dir(&dev).unwrap();
        for index in 0..12 {
            write(&dev.join(format!("version{index}")), "Linux");
        }
        write(&dev.join("zero"), "");
        write(&dev.join("empty"), "");
        let drive = Arc::new(SystemDrive::default());
        let questions = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&questions);
        let mut engine = fixture
            .engine(drive.clone())
            .with_copy_workers(workers)
            .with_failure_question(move |item| {
                asked.lock().unwrap().push(item.error.clone());
                FailureAnswer::Skip
            });

        let result = fixture.run(&mut engine, &[&dev], Request::Copy(ConflictPolicy::Skip));

        assert_eq!(
            *questions.lock().unwrap(),
            ["“zero” has no end: the server keeps sending data. It was not copied."],
            "{workers} at once: {result:?}"
        );
        assert!(!result.cancelled, "{result:?}");
        assert_eq!(drive.sent.load(Ordering::Relaxed), 65 * BLOCK);
        let copied = list(&fixture.destination_folder.join("dev"));
        assert_eq!(copied.len(), 13, "{copied:?}");
        assert!(copied.contains(&"empty".to_owned()) && !copied.contains(&"zero".to_owned()));
    }
}

/// The user's Cancel still stops such a copy at once.
///
/// parity: OPS-022
#[test]
fn cancel_stops_a_file_of_no_size() {
    struct Cancelling(Cancellation);
    impl Provider for Cancelling {
        fn is_on_share(&self) -> bool {
            true
        }

        fn copy_file(
            &self,
            _node: &LocalNode,
            _target: &dyn Node,
            cancel: &Cancellation,
            _progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(), TransferError> {
            self.0.cancel();
            cancel.check()?;
            panic!("the user's cancellation does not reach the copy");
        }
    }
    let fixture = Fixture::new();
    let zero = fixture.source_folder.join("zero");
    write(&zero, "");
    let mut engine = fixture.engine(Arc::new(Cancelling(fixture.cancel.clone())));

    let result = fixture.run(&mut engine, &[&zero], Request::Copy(ConflictPolicy::Skip));

    assert!(result.cancelled, "{result:?}");
    assert!(list(&fixture.destination_folder).is_empty());
}
