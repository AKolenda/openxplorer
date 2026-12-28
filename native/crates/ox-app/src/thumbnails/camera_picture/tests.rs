// SPDX-License-Identifier: AGPL-3.0-only
//! Which photos get their thumbnail from the camera's own small picture,
//! and that it looks as the photo does. The pictures are generated: the
//! photo and its small picture have colors of their own where a test must
//! tell which one was decoded.

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::gio;
use gtk::prelude::*;
use ox_core::entry::ThumbnailFlavor;

use super::super::writer::{write_thumbnail, Failure, Source};
use super::*;
use crate::test_support::pictures::jpeg_sized;

const BLUE: u32 = 0x0010_20e0;
const RED: u32 = 0x00e0_2010;
const TAKEN: &str = "2025:07:05 10:00:00";

/// A photo as a camera writes it, with what a test changes.
struct Photo {
    /// The photo's own JPEG, without EXIF.
    whole: Vec<u8>,
    /// The small picture's JPEG.
    small: Vec<u8>,
    big_endian: bool,
    orientation: Option<u16>,
    small_orientation: Option<u16>,
    compression: u16,
    written: Option<&'static str>,
    taken: Option<&'static str>,
    /// The size its EXIF names.
    named: (u32, u32),
    color_space: u16,
    interoperability: Option<&'static [u8; 4]>,
    /// Bytes between the first directories and the second one, as a
    /// camera's own notes take up.
    notes: usize,
    /// Segments before the EXIF, and after it.
    before: Vec<u8>,
    after: Vec<u8>,
    /// How much longer than it is the small picture is said to be.
    overlong: u32,
}

impl Photo {
    /// A blue photo of 640 × 480 whose small picture is red.
    fn new() -> Self {
        Self::of(jpeg_sized(640, 480, BLUE), jpeg_sized(160, 120, RED), (640, 480))
    }

    fn of(whole: Vec<u8>, small: Vec<u8>, named: (u32, u32)) -> Self {
        Self {
            whole,
            small,
            big_endian: false,
            orientation: Some(1),
            small_orientation: None,
            compression: 6,
            written: Some(TAKEN),
            taken: Some(TAKEN),
            named,
            color_space: 1,
            interoperability: Some(b"R98\0"),
            notes: 0,
            before: Vec::new(),
            after: Vec::new(),
            overlong: 0,
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8];
        bytes.extend_from_slice(&self.before);
        bytes.extend(app(0xe1, &[EXIF, &self.tiff()].concat()));
        bytes.extend_from_slice(&self.after);
        bytes.extend_from_slice(&self.whole[2..]);
        bytes
    }

    fn tiff(&self) -> Vec<u8> {
        let mut tiff = Tiff {
            big_endian: self.big_endian,
            bytes: Vec::new(),
        };
        tiff.bytes
            .extend_from_slice(if self.big_endian { b"MM" } else { b"II" });
        tiff.short(42);
        tiff.long(8);
        // The directories follow each other: IFD0, EXIF, interoperability,
        // the notes, IFD1, the small picture. Each date lies in a directory
        // of its own size, found by laying them out twice.
        let base = tiff.bytes;
        let mut at = [0_u32; 4];
        loop {
            let mut tiff = Tiff {
                big_endian: self.big_endian,
                bytes: base.clone(),
            };
            let mut first = Vec::new();
            first.extend(self.orientation.map(|value| Entry::Short(0x0112, value)));
            first.extend(self.written.map(|date| Entry::Text(0x0132, date)));
            first.push(Entry::Long(0x8769, at[0]));
            tiff.directory(&first, at[2]);
            let mut starts = [tiff.end(), 0, 0, 0];
            let mut second = Vec::new();
            second.extend(self.taken.map(|date| Entry::Text(0x9003, date)));
            second.push(Entry::Short(0xa001, self.color_space));
            second.push(Entry::Long(0xa002, self.named.0));
            second.push(Entry::Long(0xa003, self.named.1));
            second.extend(self.interoperability.map(|_| Entry::Long(0xa005, at[1])));
            tiff.directory(&second, 0);
            starts[1] = tiff.end();
            if let Some(index) = self.interoperability {
                tiff.directory(&[Entry::Index(0x0001, *index)], 0);
            }
            tiff.bytes.resize(tiff.bytes.len() + self.notes, 0x55);
            starts[2] = tiff.end();
            let length = u32::try_from(self.small.len()).expect("short") + self.overlong;
            let mut small = vec![Entry::Short(0x0103, self.compression)];
            small.extend(self.small_orientation.map(|value| Entry::Short(0x0112, value)));
            small.push(Entry::Long(0x0201, at[3]));
            small.push(Entry::Long(0x0202, length));
            tiff.directory(&small, 0);
            starts[3] = tiff.end();
            tiff.bytes.extend_from_slice(&self.small);
            if starts == at {
                return tiff.bytes;
            }
            at = starts;
        }
    }
}

enum Entry {
    Short(u16, u16),
    Long(u16, u32),
    Text(u16, &'static str),
    Index(u16, [u8; 4]),
}

/// A TIFF block being written.
struct Tiff {
    big_endian: bool,
    bytes: Vec<u8>,
}

impl Tiff {
    fn short(&mut self, value: u16) {
        let bytes = if self.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        self.bytes.extend_from_slice(&bytes);
    }

    fn long(&mut self, value: u32) {
        let bytes = if self.big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        };
        self.bytes.extend_from_slice(&bytes);
    }

    fn end(&self) -> u32 {
        u32::try_from(self.bytes.len()).expect("a short block")
    }

    fn directory(&mut self, entries: &[Entry], next: u32) {
        let mut data_at = self.end() + 2 + 12 * u32::try_from(entries.len()).expect("few") + 4;
        let mut data = Vec::new();
        self.short(u16::try_from(entries.len()).expect("few"));
        for entry in entries {
            match entry {
                Entry::Short(tag, value) => {
                    self.short(*tag);
                    self.short(3);
                    self.long(1);
                    self.short(*value);
                    self.short(0);
                }
                Entry::Long(tag, value) => {
                    self.short(*tag);
                    self.short(4);
                    self.long(1);
                    self.long(*value);
                }
                Entry::Text(tag, text) => {
                    self.short(*tag);
                    self.short(2);
                    self.long(u32::try_from(text.len() + 1).expect("short"));
                    self.long(data_at);
                    data.extend_from_slice(text.as_bytes());
                    data.push(0);
                    data_at += u32::try_from(text.len() + 1).expect("short");
                }
                Entry::Index(tag, index) => {
                    self.short(*tag);
                    self.short(2);
                    self.long(4);
                    self.bytes.extend_from_slice(index);
                }
            }
        }
        self.long(next);
        self.bytes.extend_from_slice(&data);
    }
}

fn app(marker: u8, body: &[u8]) -> Vec<u8> {
    let length = u16::try_from(body.len() + 2).expect("a short segment");
    [&[0xff, marker][..], &length.to_be_bytes(), body].concat()
}

/// A color profile's segment with these primaries.
fn profile(primaries: [[f64; 3]; 3]) -> Vec<u8> {
    let mut data = vec![0; 128];
    data[16..20].copy_from_slice(b"RGB ");
    data.extend_from_slice(&3_u32.to_be_bytes());
    for (index, name) in (0_u32..).zip([b"rXYZ", b"gXYZ", b"bXYZ"]) {
        data.extend_from_slice(name);
        data.extend_from_slice(&(132 + 36 + 20 * index).to_be_bytes());
        data.extend_from_slice(&20_u32.to_be_bytes());
    }
    for primary in primaries {
        data.extend_from_slice(b"XYZ \0\0\0\0");
        for part in primary {
            #[expect(clippy::cast_possible_truncation, reason = "a small fixed-point number")]
            let fixed = (part * 65_536.0).round() as i32;
            data.extend_from_slice(&fixed.to_be_bytes());
        }
    }
    app(0xe2, &[PROFILE, &[1, 1], &data].concat())
}

const SRGB_PRIMARIES: [[f64; 3]; 3] = [
    [0.4360, 0.2225, 0.0139],
    [0.3851, 0.7169, 0.0971],
    [0.1431, 0.0606, 0.7139],
];
const DISPLAY_P3: [[f64; 3]; 3] = [
    [0.5151, 0.2412, -0.0011],
    [0.2920, 0.6922, 0.0419],
    [0.1571, 0.0666, 0.7841],
];

/// The thumbnail of a file of these `bytes`, as it is in the cache.
fn thumbnail(bytes: &[u8], flavor: ThumbnailFlavor) -> Result<Pixbuf, Failure> {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("Lake.jpg");
    std::fs::write(&path, bytes).expect("written");
    let source = Source {
        uri: gio::File::for_path(&path).uri().to_string(),
        modified: 1_700_000_000,
        size: None,
        mime_type: Some("image/jpeg".to_owned()),
        shown: 96,
    };
    let made = write_thumbnail(
        &folder.path().join("cache"),
        &source,
        flavor,
        &gio::Cancellable::new(),
    )?;
    let thumbnail = Pixbuf::from_file(made.path).expect("a PNG");
    assert_eq!(
        thumbnail.option("tEXt::Thumb::URI").as_deref(),
        Some(source.uri.as_str())
    );
    assert_eq!(
        thumbnail.option("tEXt::Thumb::MTime").as_deref(),
        Some("1700000000")
    );
    Ok(thumbnail)
}

/// Whether the thumbnail of `bytes` was made of the red small picture.
fn used_small(bytes: &[u8]) -> bool {
    let thumbnail = thumbnail(bytes, ThumbnailFlavor::Normal).expect("a thumbnail");
    assert_eq!(thumbnail.width().max(thumbnail.height()), 128);
    let pixel = thumbnail.read_pixel_bytes();
    pixel[0] > pixel[2]
}

/// The usual photo is not read past its header: its thumbnail comes from
/// the small picture, also when the rest of the file is not there, in
/// either byte order, with the small picture and the header's end far into
/// the file, and with an sRGB profile.
///
/// parity: VIEW-057
#[gtk::test]
fn a_photos_thumbnail_is_made_of_the_cameras_small_picture() {
    let photo = Photo::new().bytes();
    assert!(used_small(&photo));
    let scan = photo
        .windows(2)
        .rposition(|pair| pair == [0xff, 0xda])
        .expect("a scan");
    let header_only = &photo[..scan + 14];
    assert!(matches!(smaller_in(header_only, 128), Smaller::Picture(_)));
    assert!(used_small(header_only));

    let big_endian = Photo {
        big_endian: true,
        ..Photo::new()
    };
    assert!(used_small(&big_endian.bytes()));

    let far = Photo {
        notes: 60_000,
        // A phone's own segments, and the index of a file of several
        // pictures.
        after: [
            app(0xe1, &vec![b'x'; 65_000]),
            app(0xe2, b"MPF\0II*\0\x08\0\0\0\0\0"),
            profile(SRGB_PRIMARIES),
        ]
        .concat(),
        ..Photo::new()
    };
    let far = far.bytes();
    assert_eq!(smaller_in(&far[..64 * 1024], 128), Smaller::ReadOn);
    assert!(used_small(&far));

    // A camera takes a moment to save a photo, or has no clock.
    for (written, taken) in [
        (Some("2025:07:05 10:00:02"), Some(TAKEN)),
        (Some("0000:00:00 00:00:00"), Some("0000:00:00 00:00:00")),
        (None, None),
    ] {
        let saved = Photo {
            written,
            taken,
            ..Photo::new()
        };
        assert!(used_small(&saved.bytes()), "{written:?} {taken:?}");
    }
}

/// A photo whose small picture is missing, damaged, too small, or may look
/// other than the photo does is decoded itself.
///
/// parity: VIEW-057
#[gtk::test]
fn a_photo_is_decoded_itself_when_its_small_picture_may_differ() {
    let small = |width, height| jpeg_sized(width, height, RED);
    let with_small = |small: Vec<u8>| Photo {
        small,
        ..Photo::new()
    };
    let gray = {
        // A gray JPEG's header in a color picture's place.
        let mut bytes = small(160, 120);
        let frame = bytes
            .windows(2)
            .position(|pair| pair == [0xff, 0xc0])
            .expect("a frame");
        bytes[frame + 9] = 1;
        bytes
    };
    let mut cut_short = small(160, 120);
    cut_short.truncate(cut_short.len() - 2);
    let coarse = Pixbuf::new(Colorspace::Rgb, false, 8, 160, 120).expect("a picture");
    coarse.fill(RED << 8 | 0xff);
    let coarse = coarse
        .save_to_bufferv("jpeg", &[("quality", "30")])
        .expect("JPEG bytes");
    let turned_itself = photo_rotate::with_orientation(&small(160, 120), 1).expect("a JPEG");
    let photos = [
        ("just too small", with_small(small(127, 95))),
        ("the bars of a 3:2 photo", with_small(small(160, 107))),
        ("another shape", with_small(small(160, 90))),
        ("upright beside a wide photo", with_small(small(120, 160))),
        ("gray", with_small(gray)),
        ("cut short", with_small(cut_short)),
        ("full of blocks", with_small(coarse)),
        ("EXIF of its own", with_small(turned_itself)),
        ("no JPEG", with_small(b"\x89PNG\r\n\x1a\n not a JPEG".to_vec())),
        ("empty", with_small(Vec::new())),
        (
            "past the EXIF's end",
            Photo {
                overlong: 1,
                ..Photo::new()
            },
        ),
        (
            "uncompressed",
            Photo {
                compression: 1,
                ..Photo::new()
            },
        ),
        (
            "larger than the photo",
            Photo::of(jpeg_sized(144, 108, BLUE), small(160, 120), (144, 108)),
        ),
        (
            "turned otherwise",
            Photo {
                small_orientation: Some(6),
                ..Photo::new()
            },
        ),
        (
            "the photo was resized",
            Photo {
                named: (1280, 960),
                ..Photo::new()
            },
        ),
        (
            "edited later",
            Photo {
                written: Some("2025:07:05 10:04:00"),
                ..Photo::new()
            },
        ),
        (
            "not from a camera",
            Photo {
                taken: None,
                ..Photo::new()
            },
        ),
        (
            "written anew",
            Photo {
                before: app(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"),
                ..Photo::new()
            },
        ),
        (
            "no known color space",
            Photo {
                color_space: 0xffff,
                ..Photo::new()
            },
        ),
        (
            "Adobe RGB",
            Photo {
                interoperability: Some(b"R03\0"),
                ..Photo::new()
            },
        ),
        (
            "Display P3",
            Photo {
                after: profile(DISPLAY_P3),
                ..Photo::new()
            },
        ),
        (
            "a profile that ends early",
            Photo {
                after: app(0xe2, &[PROFILE, &[1, 1], &[0; 90]].concat()),
                ..Photo::new()
            },
        ),
    ];
    for (what, photo) in photos {
        assert!(!used_small(&photo.bytes()), "{what}");
    }

    // EXIF cut off or broken, or none.
    let photo = Photo::new().bytes();
    let mut broken = photo.clone();
    broken[12..20].fill(0xff);
    assert!(!used_small(&broken));
    assert!(!used_small(&jpeg_sized(640, 480, BLUE)));
    assert_eq!(smaller_in(b"\x89PNG\r\n\x1a\n", 128), Smaller::None);

    // The next larger thumbnail is wanted: this one is too small for it.
    let large = thumbnail(&photo, ThumbnailFlavor::Large).expect("a thumbnail");
    assert_eq!(large.width(), 256);
    assert!(large.read_pixel_bytes()[2] > large.read_pixel_bytes()[0]);
}

/// A small picture that looks whole but does not decode leaves the photo
/// to be decoded, not without a thumbnail.
///
/// parity: VIEW-057
#[gtk::test]
fn a_small_picture_that_does_not_decode_leaves_the_photo() {
    let mut small = jpeg_sized(160, 120, RED);
    // Huffman tables that say nothing.
    let mut at = 0;
    while let Some(table) = small[at..].windows(2).position(|pair| pair == [0xff, 0xc4]) {
        at += table + 4;
        small[at + 1..at + 17].fill(0xff);
    }
    assert!(at > 0);
    let photo = Photo {
        small,
        ..Photo::new()
    };
    let bytes = photo.bytes();
    assert!(matches!(smaller_in(&bytes, 128), Smaller::Picture(_)));
    assert!(!used_small(&bytes));
}

/// Whatever way the camera was held, the thumbnail made of the small
/// picture shows what the one made of the photo shows, at the same size.
///
/// parity: VIEW-057
#[gtk::test]
fn the_small_picture_is_turned_as_the_photo_is() {
    let corners = |width: i32, height: i32| {
        let picture = Pixbuf::new(Colorspace::Rgb, false, 8, width, height).expect("a picture");
        let (half_width, half_height) = (width / 2, height / 2);
        for (x, y, color) in [
            (0, 0, 0xe010_10ff_u32),
            (half_width, 0, 0x10e0_10ff),
            (0, half_height, 0x1010_e0ff),
            (half_width, half_height, 0xe0e0_e0ff),
        ] {
            picture.new_subpixbuf(x, y, half_width, half_height).fill(color);
        }
        picture.save_to_bufferv("jpeg", &[]).expect("JPEG bytes")
    };
    for orientation in 0..=9 {
        let photo = Photo {
            orientation: (orientation > 0).then_some(orientation),
            ..Photo::of(corners(640, 480), corners(160, 120), (640, 480))
        };
        let bytes = photo.bytes();
        assert!(matches!(smaller_in(&bytes, 128), Smaller::Picture(_)));
        // The same photo without a small picture.
        let alone = Photo {
            small: Vec::new(),
            ..photo
        }
        .bytes();
        assert_eq!(smaller_in(&alone, 128), Smaller::None);
        let made = |bytes: &[u8]| thumbnail(bytes, ThumbnailFlavor::Normal).expect("a thumbnail");
        let (from_small, from_photo) = (made(&bytes), made(&alone));
        let size = (from_photo.width(), from_photo.height());
        assert_eq!((from_small.width(), from_small.height()), size, "{orientation}");
        let pixel = |picture: &Pixbuf, x: i32, y: i32| {
            let at = usize::try_from(y * picture.rowstride() + 3 * x).expect("inside");
            picture.read_pixel_bytes()[at..at + 3].to_vec()
        };
        for (x, y) in [
            (16, 16),
            (size.0 - 16, 16),
            (16, size.1 - 16),
            (size.0 - 16, size.1 - 16),
        ] {
            let (one, other) = (pixel(&from_small, x, y), pixel(&from_photo, x, y));
            let differ = one
                .iter()
                .zip(&other)
                .any(|(one, other)| one.abs_diff(*other) > 12);
            assert!(!differ, "{orientation}: {one:?} is not {other:?} at {x}, {y}");
        }
    }
}

/// A photo turned by the app's own Rotate keeps its small picture, turned
/// with it.
///
/// parity: HOME-032
#[gtk::test]
fn a_rotated_photo_turns_its_small_picture_too() {
    let turned = photo_rotate::turn_jpeg(&Photo::new().bytes(), 1).expect("turned");
    let thumbnail = thumbnail(&turned, ThumbnailFlavor::Normal).expect("a thumbnail");
    assert_eq!((thumbnail.width(), thumbnail.height()), (96, 128));
    assert!(used_small(&turned));
}
