// SPDX-License-Identifier: AGPL-3.0-only
//! The small picture a camera stores in a photo, for the photo's thumbnail:
//! it lies in the EXIF at the start of the file, so a thumbnail made of it
//! reads some 64 KB instead of the whole photo, and decodes a few thousand
//! pixels instead of millions.
//!
//! A thumbnail made of it goes into the cache every desktop program shares,
//! so it must look as the photo itself does. [`smaller_in`] hands it over
//! only when everything the photo's header says agrees, and else leaves the
//! photo to be decoded whole:
//!
//! - The EXIF is whole, and comes first in the file, as cameras write it:
//!   most programs that write a photo anew put a JFIF header before it, and
//!   may copy the camera's small picture unchanged.
//! - It is a JPEG, whole, and at least as large as the thumbnail asked for.
//! - It is not compressed so hard that the thumbnail would show its blocks,
//!   as some cameras do.
//! - It has the photo's shape: many cameras put black bars above and below
//!   a 3:2 photo to fill a 4:3 picture, and a cropped photo has another
//!   shape too.
//! - The photo still has the size its EXIF names, and the EXIF was not
//!   written later than the photo was taken, so nothing shows an edit.
//! - Both are in sRGB, and both in color or both in gray.
//!
//! What cannot be seen from the header: an edit that changed only the
//! pixels, keeping the photo's size, shape, dates and layout, and damage
//! further on in the file.
//!
//! The bytes are untrusted: the header is read here in pure Rust, every
//! length checked, and the small picture is decoded where every picture is,
//! in the decoder process ([`crate::picture_guard`]).

use exif::{Exif, In, Tag, Value};

use crate::media_details::NaiveDateTime;
use crate::photo_rotate;
use crate::picture_guard::Smaller;

/// How many seconds later than the photo was taken its EXIF may have been
/// written: cameras take one or two to save a photo, an edit takes longer.
const SAVED_WITHIN: u64 = 10;

/// How coarse a small picture may be, as the mean of the 64 steps its
/// brightness is rounded to, when it is shown at its own size: a JPEG of
/// quality 50 has 58 and the usual one of 160 pixels is made a fifth
/// smaller, which evens out as much. One that is made smaller still may be
/// coarser by as much.
const COARSEST: u64 = 50;

/// EXIF's compression of a small picture kept as a JPEG.
const JPEG_COMPRESSION: u32 = 6;

/// EXIF's color space for sRGB.
const SRGB: u32 = 1;

/// Why a header gives no small picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// It goes on past the bytes read.
    ReadOn,
    /// The photo is to be decoded itself.
    Whole,
}

/// The small picture in `start`, the first bytes of a file, to make a
/// thumbnail of at most `edge` pixels square from, turned as the photo is.
pub(super) fn smaller_in(start: &[u8], edge: i32) -> Smaller {
    // The EXIF reader is another crate's: should it panic on some bytes,
    // the photo is decoded whole.
    match std::panic::catch_unwind(|| camera_picture(start, edge)) {
        Ok(Ok(picture)) => Smaller::Picture(picture),
        Ok(Err(Stop::ReadOn)) => Smaller::ReadOn,
        Ok(Err(Stop::Whole)) | Err(_) => Smaller::None,
    }
}

fn camera_picture(start: &[u8], edge: i32) -> Result<Vec<u8>, Stop> {
    let first = b"\xFF\xD8\xFF\xE1";
    if !start.starts_with(first) {
        return Err(if first.starts_with(start) {
            Stop::ReadOn
        } else {
            Stop::Whole
        });
    }
    let (_, segment, _) = segment(start, 2)?;
    let tiff = segment.strip_prefix(EXIF).ok_or(Stop::Whole)?;
    let exif = exif::Reader::new()
        .read_raw(tiff.to_vec())
        .map_err(|_| Stop::Whole)?;
    let small = thumbnail_of(&exif).ok_or(Stop::Whole)?;
    if edited_later(&exif) || !in_srgb(&exif) {
        return Err(Stop::Whole);
    }

    let photo = Header::read(start)?;
    let small_header = Header::read(small).map_err(|_| Stop::Whole)?;
    // What follows its end is padding; without an end it was cut short.
    let end = small
        .windows(2)
        .rposition(|pair| pair == [0xFF, 0xD9])
        .filter(|end| *end > small_header.scan)
        .ok_or(Stop::Whole)?;
    let small = small.get(..end + 2).ok_or(Stop::Whole)?;
    let edge = u32::try_from(edge).map_err(|_| Stop::Whole)?;
    let named_size = (
        number(&exif, Tag::PixelXDimension, In::PRIMARY),
        number(&exif, Tag::PixelYDimension, In::PRIMARY),
    );
    let same_picture = small_header.width.max(small_header.height) >= edge
        && small_header.is_fine_enough(edge)
        && small_header.fits_in(&photo)
        && small_header.has_shape_of(&photo)
        && small_header.components == photo.components
        && named_size.0.is_none_or(|width| width == photo.width)
        && named_size.1.is_none_or(|height| height == photo.height)
        && photo.srgb
        && small_header.srgb
        && !small_header.has_exif;
    if !same_picture {
        return Err(Stop::Whole);
    }

    // The small picture lies as the photo's own pixels do, and is turned as
    // the photo is, by the same EXIF orientation, where it is decoded.
    let orientation = number(&exif, Tag::Orientation, In::PRIMARY);
    let own = number(&exif, Tag::Orientation, In::THUMBNAIL);
    if own.is_some() && own != orientation {
        return Err(Stop::Whole);
    }
    let Some(orientation) = orientation.filter(|orientation| (2..=8).contains(orientation)) else {
        return Ok(small.to_vec());
    };
    let orientation = u16::try_from(orientation).map_err(|_| Stop::Whole)?;
    photo_rotate::with_orientation(small, orientation).ok_or(Stop::Whole)
}

/// The JPEG the EXIF's second image directory names, if it names one that
/// lies whole in the EXIF.
fn thumbnail_of(exif: &Exif) -> Option<&[u8]> {
    if number(exif, Tag::Compression, In::THUMBNAIL).is_some_and(|kind| kind != JPEG_COMPRESSION) {
        return None;
    }
    let at = |tag| usize::try_from(number(exif, tag, In::THUMBNAIL)?).ok();
    let offset = at(Tag::JPEGInterchangeFormat)?;
    let length = at(Tag::JPEGInterchangeFormatLength)?;
    exif.buf()
        .get(offset..offset.checked_add(length)?)
        .filter(|bytes| bytes.starts_with(b"\xFF\xD8\xFF"))
}

/// Whether the EXIF was written later than the photo was taken, as an
/// editor's is, or does not say when it was taken though it says when it
/// was written.
fn edited_later(exif: &Exif) -> bool {
    let Some(written) = text(exif, Tag::DateTime) else {
        return false;
    };
    let Some(taken) = text(exif, Tag::DateTimeOriginal) else {
        return true;
    };
    let seconds = |date: &[u8]| {
        NaiveDateTime::parse_exif(std::str::from_utf8(date).ok()?).and_then(NaiveDateTime::local_unix_seconds)
    };
    // Compared as written first: a camera whose clock was never set writes
    // the same zeros for both.
    written != taken
        && seconds(written)
            .zip(seconds(taken))
            .is_none_or(|(written, taken)| written.abs_diff(taken) > SAVED_WITHIN)
}

/// Whether the EXIF says the photo is in sRGB, or nothing else.
fn in_srgb(exif: &Exif) -> bool {
    // R03 is Adobe RGB, whose color space cameras give as uncalibrated.
    let adobe = text(exif, Tag::InteroperabilityIndex).is_some_and(|index| index.starts_with(b"R03"));
    !adobe && number(exif, Tag::ColorSpace, In::PRIMARY).is_none_or(|space| space == SRGB)
}

fn number(exif: &Exif, tag: Tag, image: In) -> Option<u32> {
    exif.get_field(tag, image)?.value.get_uint(0)
}

/// The text of the photo's `tag`, without the spaces that pad it.
fn text(exif: &Exif, tag: Tag) -> Option<&[u8]> {
    let Value::Ascii(parts) = &exif.get_field(tag, In::PRIMARY)?.value else {
        return None;
    };
    let text = parts.first()?.trim_ascii();
    (!text.is_empty()).then_some(text)
}

/// What an EXIF segment starts with.
const EXIF: &[u8] = b"Exif\0\0";
/// What a color profile's segment starts with.
const PROFILE: &[u8] = b"ICC_PROFILE\0";

/// What a JPEG says before its scan.
#[derive(Debug)]
struct Header {
    width: u32,
    height: u32,
    /// 1 for gray, 3 for color.
    components: u8,
    /// It has no color profile, or sRGB's.
    srgb: bool,
    has_exif: bool,
    /// The sum of the 64 steps its brightness is rounded to.
    steps: u64,
    /// Where the scan starts.
    scan: usize,
}

impl Header {
    /// The header of the JPEG `bytes`, up to its scan.
    fn read(bytes: &[u8]) -> Result<Self, Stop> {
        let mut frame = None;
        let (mut srgb, mut has_exif) = (true, false);
        let mut tables = [None; 4];
        let mut at = 2;
        loop {
            let (marker, body, next) = segment(bytes, at)?;
            match marker {
                // Baseline, extended and progressive frames of 8 bits, the
                // ones the decoder reads.
                0xC0..=0xC2 if frame.is_none() => {
                    let &[8, h1, h2, w1, w2, components, _, _, table, ..] = body else {
                        return Err(Stop::Whole);
                    };
                    let side = |high, low| u32::from(u16::from_be_bytes([high, low]));
                    frame = Some((side(w1, w2), side(h1, h2), components, table));
                }
                0xC4 => {}
                0xC0..=0xCF => return Err(Stop::Whole),
                0xDA => {
                    let (width, height, components, table) = frame.ok_or(Stop::Whole)?;
                    let steps = tables.get(usize::from(table)).copied().flatten();
                    if width == 0 || height == 0 || !matches!(components, 1 | 3) {
                        return Err(Stop::Whole);
                    }
                    return Ok(Self {
                        width,
                        height,
                        components,
                        srgb,
                        has_exif,
                        steps: steps.ok_or(Stop::Whole)?,
                        scan: next,
                    });
                }
                0xDB => read_tables(body, &mut tables).ok_or(Stop::Whole)?,
                0xE1 => has_exif |= body.starts_with(EXIF),
                0xE2 => {
                    if let Some(profile) = body.strip_prefix(PROFILE) {
                        srgb &= is_srgb_profile(profile);
                    }
                }
                _ => {}
            }
            at = next;
        }
    }

    /// Whether this picture, made to fit `edge` pixels square, shows no
    /// blocks ([`COARSEST`]).
    fn is_fine_enough(&self, edge: u32) -> bool {
        self.steps * u64::from(edge) <= COARSEST * 64 * u64::from(self.width.max(self.height))
    }

    /// Whether this picture is no larger than `photo`.
    fn fits_in(&self, photo: &Self) -> bool {
        self.width <= photo.width && self.height <= photo.height
    }

    /// Whether this picture has `photo`'s shape, but for the one pixel its
    /// shorter side may be rounded by.
    fn has_shape_of(&self, photo: &Self) -> bool {
        let product = |one: u32, other: u32| u64::from(one) * u64::from(other);
        product(self.width, photo.height).abs_diff(product(self.height, photo.width))
            <= u64::from(photo.width.max(photo.height))
    }
}

/// Adds up each of the quantization tables in `body`, a segment of them,
/// into its place in `tables`; `None` when they are not whole.
fn read_tables(mut body: &[u8], tables: &mut [Option<u64>; 4]) -> Option<()> {
    while let Some((kind, rest)) = body.split_first() {
        let bytes_each = match kind >> 4 {
            0 => 1,
            1 => 2,
            _ => return None,
        };
        let (steps, rest) = rest.split_at_checked(64 * bytes_each)?;
        let sum = steps
            .chunks_exact(bytes_each)
            .map(|step| step.iter().fold(0, |value, byte| value << 8 | u64::from(*byte)))
            .sum();
        *tables.get_mut(usize::from(kind & 0x0F))? = Some(sum);
        body = rest;
    }
    Some(())
}

/// The JPEG segment at `at` in `bytes`: its marker, its body and where the
/// next one starts.
fn segment(bytes: &[u8], at: usize) -> Result<(u8, &[u8], usize), Stop> {
    let mut at = at;
    if *bytes.get(at).ok_or(Stop::ReadOn)? != 0xFF {
        return Err(Stop::Whole);
    }
    // Any number of fill bytes may come before the marker's code.
    while *bytes.get(at + 1).ok_or(Stop::ReadOn)? == 0xFF {
        at += 1;
    }
    let marker = bytes[at + 1];
    // Markers without a body have no place before the scan.
    if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD9) {
        return Err(Stop::Whole);
    }
    let length = bytes.get(at + 2..at + 4).ok_or(Stop::ReadOn)?;
    let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
    if length < 2 {
        return Err(Stop::Whole);
    }
    let next = at + 2 + length;
    let body = bytes.get(at + 4..next).ok_or(Stop::ReadOn)?;
    Ok((marker, body, next))
}

/// Whether `segment`, a color profile's segment after its name, holds a
/// whole profile with sRGB's primary colors: phones and editors write sRGB
/// profiles of many names, and those of Adobe RGB and Display P3 differ in
/// their primaries.
fn is_srgb_profile(segment: &[u8]) -> bool {
    /// sRGB's red, green and blue as a profile gives them (D50).
    const PRIMARIES: [(&[u8; 4], [f64; 3]); 3] = [
        (b"rXYZ", [0.4361, 0.2225, 0.0139]),
        (b"gXYZ", [0.3851, 0.7169, 0.0971]),
        (b"bXYZ", [0.1431, 0.0606, 0.7141]),
    ];
    // Its number among the profile's segments, and how many there are.
    let Some(profile) = segment.strip_prefix(&[1, 1]) else {
        return false;
    };
    let word = |at: usize| <[u8; 4]>::try_from(profile.get(at..at.checked_add(4)?)?).ok();
    let index = |at: usize| usize::try_from(u32::from_be_bytes(word(at)?)).ok();
    let primary = |name: &[u8; 4]| {
        let tags = profile.get(132..)?.chunks_exact(12).take(index(128)?);
        let tag = tags.take(64).position(|tag| tag.starts_with(name))?;
        let data = index(132 + 12 * tag + 4)?;
        let part = |number: usize| {
            let fixed = i32::from_be_bytes(word(data.checked_add(8 + 4 * number)?)?);
            Some(f64::from(fixed) / 65_536.0)
        };
        Some([part(0)?, part(1)?, part(2)?])
    };
    word(16).as_ref() == Some(b"RGB ")
        && PRIMARIES.iter().all(|(name, expected)| {
            primary(name).is_some_and(|found| {
                found
                    .iter()
                    .zip(expected)
                    .all(|(found, expected)| (found - expected).abs() < 0.001)
            })
        })
}

/// Reads `bytes` as the start of a photo, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_camera_picture(bytes: &[u8]) {
    let _ = camera_picture(bytes, 128);
}

#[cfg(test)]
mod tests;
