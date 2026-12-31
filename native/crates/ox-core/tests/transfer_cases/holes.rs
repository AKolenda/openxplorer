// SPDX-License-Identifier: AGPL-3.0-only
//! Files with holes, over the production GIO adapter: whatever way the
//! engine copies one, the copy is the same file and keeps the holes. Where
//! the tests' folder is on a file system whose holes are not kept (ZFS, an
//! overlay), the copies are compared but not measured, and the log says so.

use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::time::{Duration, SystemTime};

use ox_core::transfer::{ConflictPolicy, CopyOptions, CopyVerify};

use crate::transfer_support::*;

const MIB: u64 = 1024 * 1024;

/// Makes `path` a file of `size` bytes that holds a mebibyte at each of
/// `at` (in mebibytes); `false` where its file system keeps no holes.
pub(super) fn make_image(path: &Path, size: u64, at: &[u64]) -> bool {
    let file = fs::File::create_new(path).expect("create the image");
    file.set_len(size).expect("its size");
    let data = random_bytes(usize::try_from(MIB).expect("a mebibyte"));
    for at in at {
        file.write_all_at(&data, at * MIB).expect("write the image");
    }
    file.sync_all().expect("write the image out");
    keeps_holes(path)
}

/// Whether `path` is on a file system whose holes a copy keeps.
fn keeps_holes(path: &Path) -> bool {
    let kind = rustix::fs::statfs(path).expect("its file system").f_type;
    let keeps = [0xEF53, 0x9123_683E, 0x5846_5342, 0x0102_1994].contains(&kind);
    eprintln!("holes on a file system of type {kind:x}: {keeps}");
    keeps
}

/// Whether the file system of `folder` clones a file at once, as Btrfs and
/// XFS do, which leaves a copy no point to stop at.
pub(super) fn clones(folder: &Path) -> bool {
    let (original, clone) = (folder.join("clone test"), folder.join("clone test copy"));
    fs::write(&original, vec![1; 64 * 1024]).expect("write a file");
    let source = fs::File::open(&original).expect("open it");
    let target = fs::File::create(&clone).expect("create a copy");
    let cloned = rustix::fs::ioctl_ficlone(&target, &source).is_ok();
    let _ = (fs::remove_file(&original), fs::remove_file(&clone));
    cloned
}

/// The room `path` takes.
fn room(path: &Path) -> u64 {
    fs::metadata(path).expect("the file").blocks() * 512
}

/// `copy` holds the same as `original`, and takes no more room than the blocks
/// of a streamed copy that hold its (at most three) parts.
pub(super) fn assert_same_with_holes(original: &Path, copy: &Path) {
    let same = fs::read(copy).expect("the copy") == fs::read(original).expect("the original");
    assert!(same, "{} is the same", copy.display());
    if keeps_holes(copy) {
        // XFS sets room aside behind what is written.
        let is_xfs = rustix::fs::statfs(copy).is_ok_and(|status| status.f_type == 0x5846_5342);
        let set_aside = if is_xfs { 3 * MIB } else { 0 };
        assert!(
            room(copy) <= room(original) + 3 * 256 * 1024 + set_aside,
            "{}: {} for {}",
            copy.display(),
            room(copy),
            room(original)
        );
    }
}

/// A folder of files with holes, small ones copied side by side and large
/// ones, copied plainly, checked, and held to a speed: each copy has the
/// original's bytes, holes, permissions and date.
///
/// parity: OPS-021
#[test]
fn every_kind_of_copy_keeps_the_holes() {
    let modified = SystemTime::UNIX_EPOCH + Duration::new(1_600_000_000, 123_456_000);
    let ways = [
        (CopyVerify::Off, 0),
        (CopyVerify::Quick, 0),
        (CopyVerify::Full, 0),
        (CopyVerify::Off, 500),
    ];
    for (verify, speed_limit_mib) in ways {
        let fixture = Fixture::new();
        let folder = fixture.source_folder.join("machines");
        fs::create_dir(&folder).expect("a folder");
        let mut images = vec![("large.img".to_owned(), 60), ("medium.img".to_owned(), 8)];
        images.extend((0..10).map(|index| (format!("small {index}.db"), 1)));
        for (name, size) in &images {
            let path = folder.join(name);
            if *size == 1 {
                let file = fs::File::create_new(&path).expect("create a file");
                file.set_len(MIB).expect("its size");
                file.write_all_at(b"the end", MIB - 7).expect("its last bytes");
            } else {
                make_image(&path, size * MIB, &[0, size / 2, size - 1]);
            }
            fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(modified))
                .expect("its date");
            set_mode(&path, 0o640);
        }
        let options = CopyOptions {
            verify,
            speed_limit_mib,
        };

        let result = fixture.run(
            &mut gio_engine().with_copy_options(options).with_copy_workers(4),
            &[&folder],
            Request::Copy(ConflictPolicy::Skip),
        );

        assert!(result.errors.is_empty(), "{result:?}");
        for (name, _) in &images {
            let copy = fixture.destination_folder.join("machines").join(name);
            assert_same_with_holes(&folder.join(name), &copy);
            assert_eq!(mode_of(&copy), 0o640);
            let copied = fs::metadata(&copy).and_then(|file| file.modified());
            assert_eq!(copied.expect("its date"), modified, "{name}, {options:?}");
        }
        fixture.assert_no_staging();
    }
}

/// A file that was set aside in full, though never written, stays so: its
/// owner reserved the room.
#[test]
fn a_file_set_aside_in_full_is_copied_in_full() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("download.part");
    let file = fs::File::create_new(&source).expect("create the file");
    let set_aside = rustix::fs::fallocate(&file, rustix::fs::FallocateFlags::empty(), 0, 32 * MIB);
    // A clone shares what was written, and nothing was.
    if set_aside.is_err() || !keeps_holes(&source) || clones(&fixture.source_folder) {
        return;
    }
    drop(file);

    let result = fixture.run(&mut gio_engine(), &[&source], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    let copy = fixture.destination_folder.join("download.part");
    assert_eq!(room(&copy), room(&source));
}
