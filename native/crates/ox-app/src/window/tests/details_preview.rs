// SPDX-License-Identifier: AGPL-3.0-only
//! The details pane's content preview beyond pictures: inline players
//! and the cached thumbnails of documents.

use std::fs;
use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gdk_pixbuf, gio, glib};

use crate::media_details::tests::{write_song, write_video};
use crate::test_support::harness::{descendants, wait_for_frames, wait_until, Fixture, TestWindow};

/// Opens a window on `fixture` with the details pane shown.
fn window_with_pane(fixture: &Fixture) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    if !test.window.details_pane().is_visible() {
        test.activate("details-pane", None);
    }
    test
}

/// Whether `stream` plays, or cannot, having no media backend here.
fn plays_or_cannot(stream: &gtk::MediaStream) -> bool {
    stream.is_playing() || stream.error().is_some()
}

/// Audio and video get an inline player that starts only when the user
/// turned auto-play on.
///
/// parity: PROP-011
#[gtk::test]
fn recordings_get_a_player_that_starts_only_with_auto_play() {
    let fixture = Fixture::standard();
    // Real recordings: the player of a file it cannot read goes as soon as
    // it says so, which can be before the test sees it.
    write_video(&fixture.path("Clip.mp4"));
    write_song(&fixture.path("Song.mp3"));
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();

    test.select_named("Clip.mp4");
    // The player opens once its file's path is checked off the main thread.
    wait_until("a video player", || !descendants::<gtk::Video>(pane).is_empty());
    let video = descendants::<gtk::Video>(pane).pop().expect("a video player");
    let stream = video.media_stream().expect("the video's stream");
    assert!(!stream.is_playing(), "a video never starts on its own");
    test.select_named("Song.mp3");
    wait_until("audio controls", || {
        !descendants::<gtk::MediaControls>(pane).is_empty()
    });
    let controls = descendants::<gtk::MediaControls>(pane)
        .pop()
        .expect("audio controls");
    assert!(descendants::<gtk::Video>(pane).is_empty());
    assert!(!controls.media_stream().expect("the song's stream").is_playing());

    let mut options = pane.options();
    options.auto_play = true;
    pane.set_options(options);
    test.select_named("Clip.mp4");
    wait_until("the video player again", || {
        !descendants::<gtk::Video>(pane).is_empty()
    });
    let video = descendants::<gtk::Video>(pane).pop().expect("a video player");
    assert!(plays_or_cannot(
        &video.media_stream().expect("the video's stream")
    ));
}

/// Another document shows its valid cached freedesktop thumbnail.
///
/// parity: PROP-011
#[gtk::test]
fn a_document_shows_its_cached_thumbnail() {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    assert!(
        cache
            .as_ref()
            .is_some_and(|cache| cache.starts_with(std::env::temp_dir())),
        "thumbnail tests only run with a private XDG_CACHE_HOME; found {cache:?}"
    );
    let fixture = Fixture::standard();
    let report = fixture.path("Report.pdf");
    fs::write(&report, b"%PDF-1.4 not really").expect("a document");
    write_thumbnail(&fixture.uri_of("Report.pdf"), &report);
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();

    test.select_named("Report.pdf");

    wait_until("the thumbnail", || !descendants::<gtk::Picture>(pane).is_empty());
}

/// Writes a valid normal-size thumbnail of the file at `path`, `uri`, to
/// the thumbnail cache.
fn write_thumbnail(uri: &str, path: &std::path::Path) {
    let folder = glib::user_cache_dir().join("thumbnails").join("normal");
    fs::create_dir_all(&folder).expect("the thumbnail cache");
    let hash = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).expect("a hash");
    let info = gio::File::for_path(path)
        .query_info(
            "time::modified",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .expect("the document's time");
    let modified = info.attribute_uint64("time::modified").to_string();
    let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 16, 16).expect("a picture");
    pixbuf.fill(0x4080_c0ff);
    pixbuf
        .savev(
            folder.join(format!("{hash}.png")),
            "png",
            &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", &modified)],
        )
        .expect("the thumbnail");
}

/// Writes a `width` by `height` PNG called `name` into `fixture`.
fn write_png(fixture: &Fixture, name: &str, width: i32, height: i32) {
    let picture =
        gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).expect("a picture");
    picture.fill(0x3366_99ff);
    picture.savev(fixture.path(name), "png", &[]).expect("png");
}

/// Arrowing through a folder of photos reads only the photo the
/// selection stops on: a photo passed on the way is never decoded, as
/// the Preview pane's pages wait for the selection to rest, so a folder
/// of large photos stays as quick with the pane open as without it.
///
/// parity: PROP-011
#[gtk::test]
fn arrowing_through_photos_reads_only_the_one_the_selection_stops_on() {
    let fixture = Fixture::standard();
    let names: Vec<String> = (1..=6).map(|number| format!("Photo {number}.png")).collect();
    for name in &names {
        write_png(&fixture, name, 64, 48);
    }
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    let before = pane.media_reads();

    for name in &names {
        test.select_named(name);
    }

    wait_until("the last photo's picture", || {
        !descendants::<gtk::Picture>(pane).is_empty()
    });
    assert_eq!(
        pane.media_reads() - before,
        1,
        "only the photo the selection stopped on is read"
    );
    let last = fixture.uri_of(names.last().expect("photos"));
    assert!(pane.shows_media_of(&last), "the last photo is shown");
}

/// The picture the pane shows of a photo, if it shows one.
fn shown_picture(pane: &crate::window::details_pane::DetailsPane) -> Option<gtk::gdk::Paintable> {
    descendants::<gtk::Picture>(pane).pop()?.paintable()
}

/// Going back to a photo shows the picture kept in memory; one edited
/// meanwhile, by whatever program and even with its size and date kept, is
/// read again, and closing the pane forgets them all.
///
/// parity: PROP-011
#[gtk::test]
fn a_photo_seen_before_is_kept_until_it_changes_or_the_pane_closes() {
    let fixture = Fixture::standard();
    write_png(&fixture, "Photo 1.png", 64, 48);
    write_png(&fixture, "Photo 2.png", 64, 48);
    // A photo written just now is not kept, as it could change unseen.
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(3100));
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    let show = |name: &str| {
        test.select_named(name);
        assert_eq!(shown_picture(pane), None, "the one before is gone");
        wait_until("the photo", || shown_picture(pane).is_some());
        shown_picture(pane).expect("shown")
    };

    let first = show("Photo 1.png");
    show("Photo 2.png");
    assert_eq!(pane.kept_pictures(), 2);
    assert_eq!(show("Photo 1.png"), first, "the picture kept");

    show("Photo 2.png");
    let path = fixture.path("Photo 1.png");
    let date = fs::metadata(&path)
        .and_then(|found| found.modified())
        .expect("a date");
    let size = fs::metadata(&path).expect("the photo").len();
    let picture = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 64, 48).expect("a picture");
    picture.fill(0x9966_33ff);
    picture.savev(&path, "png", &[]).expect("the edited photo");
    let file = fs::File::options().append(true).open(&path).expect("the photo");
    file.set_len(size.max(file.metadata().expect("the photo").len()))
        .expect("as long");
    file.set_modified(date).expect("the date before");
    assert_ne!(show("Photo 1.png"), first, "the edited photo is read");

    test.activate("details-pane", None);
    wait_until("the pane to close", || !pane.is_visible());
    assert_eq!(pane.kept_pictures(), 0, "nothing is kept for a closed pane");
}

/// A folder listed again while it changes leaves what the pane shows of the
/// selected file alone, also when that file was read or written meanwhile:
/// a photo is not read again, and a recording's player goes on.
///
/// parity: PROP-011, VIEW-055
#[gtk::test]
fn a_folder_that_changes_leaves_the_preview_of_the_selected_file_alone() {
    let fixture = Fixture::standard();
    write_png(&fixture, "Photo.png", 64, 48);
    write_song(&fixture.path("Song.mp3"));
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    let list_again_after_a_change = |name: &str, times: fs::FileTimes| {
        let file = fs::File::options().append(true).open(fixture.path(name));
        file.and_then(|file| file.set_times(times)).expect("other dates");
        let new = format!("Beside {name}.txt");
        fixture.write(&new);
        wait_until("the folder to be listed again", || test.names().contains(&new));
        wait_for_frames(&test.window, 3);
        assert_eq!(test.selected_names(), [name]);
    };
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);

    test.select_named("Photo.png");
    wait_until("the photo", || shown_picture(pane).is_some());
    let (photo, reads) = (shown_picture(pane), pane.media_reads());
    list_again_after_a_change("Photo.png", fs::FileTimes::new().set_accessed(long_ago));
    assert_eq!(shown_picture(pane), photo, "the photo stays");
    assert_eq!(pane.media_reads(), reads, "it is not read again");

    test.select_named("Song.mp3");
    let player = || descendants::<gtk::MediaControls>(pane).pop();
    wait_until("the player", || player().is_some());
    let playing = player();
    list_again_after_a_change("Song.mp3", fs::FileTimes::new().set_modified(long_ago));
    assert_eq!(player(), playing, "the player stays");
}

/// Waits until what is selected next counts as chosen after a pause.
fn rest() {
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(800));
}

/// A photo chosen after a pause is read at once, and the icon it had
/// meanwhile stays away, as it would only flash up; a photo that cannot be
/// read gets its icon back. Photos the selection passes, right after
/// another, wait with their icon.
///
/// parity: PROP-011
#[gtk::test]
fn a_photo_chosen_after_a_pause_shows_without_its_icon_first() {
    let fixture = Fixture::standard();
    for name in ["Photo 1.png", "Photo 2.png", "Photo 3.png"] {
        write_png(&fixture, name, 64, 48);
    }
    fs::write(fixture.path("Torn.png"), b"\x89PNG\r\n\x1a\nno picture").expect("a file");
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    test.select_named("Photo 1.png");
    wait_until("the first photo", || shown_picture(pane).is_some());
    rest();

    let before = pane.media_reads();
    test.select_named("Photo 2.png");
    assert!(pane.keeps_icon_away());
    test.select_named("Photo 3.png");
    assert!(!pane.keeps_icon_away(), "the second of two waits with its icon");
    wait_until("the photo", || shown_picture(pane).is_some());
    assert_eq!(pane.media_reads() - before, 1);

    rest();
    test.select_named("Torn.png");
    assert!(pane.keeps_icon_away());
    wait_until("the icon", || !pane.keeps_icon_away());
    assert_eq!(shown_picture(pane), None);
}

/// The first click of the double-click that opens a recording starts no
/// player here: it waits, however long nothing was selected.
///
/// parity: PROP-011
#[gtk::test]
fn a_recording_chosen_after_a_pause_still_waits() {
    let fixture = Fixture::standard();
    write_song(&fixture.path("Song.mp3"));
    let test = window_with_pane(&fixture);
    let pane = test.window.details_pane();
    test.select_named("Notes 2.txt");
    rest();

    let before = pane.media_reads();
    test.select_named("Song.mp3");

    assert!(!pane.keeps_icon_away());
    wait_for_frames(&test.window, 2);
    assert_eq!(pane.media_reads(), before, "nothing is read yet");
    assert!(descendants::<gtk::MediaControls>(pane).is_empty());
}
