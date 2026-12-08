// SPDX-License-Identifier: AGPL-3.0-only
//! A font file in the quick preview: its name and a specimen, the
//! alphabet, the digits and a pangram at 14, 22 and 36 pixels, as the
//! Windows font viewer shows one.
//!
//! The font is read by `ttf-parser` and its glyphs are drawn by
//! `ab_glyph`, both pure Rust without unsafe code of their own, off the
//! main thread, into pixels the main thread shows as a texture
//! (`gdk::MemoryTexture` in a `gtk::Picture`), as Properties' space ring
//! is drawn. The font is never installed or handed to the desktop's own
//! font machinery. A file over [`FONT_LIMIT`] is not read.

use std::io::Read;
use std::path::Path;

use ab_glyph::{point, Font, FontRef, GlyphId, PxScale, ScaleFont};
use gtk::gio;
use gtk::prelude::*;

/// The largest font file read.
const FONT_LIMIT: u64 = 32 * 1024 * 1024;
/// The widest specimen drawn, in device pixels.
const MAX_WIDTH: u32 = 2400;
/// The tallest specimen drawn, in device pixels: a font whose metrics
/// would make it taller (a huge ascender, a tiny em) is not drawn.
const MAX_HEIGHT: f32 = 4096.0;
/// The room around the specimen, in logical pixels.
const MARGIN: f32 = 16.0;
/// The room between the specimen's groups of lines, in logical pixels.
const GROUP_GAP: f32 = 12.0;

/// The lines of the specimen, with their sizes in logical pixels; `None`
/// stands for the font's own name, and an empty line for a gap.
const LINES: &[(Option<&str>, f32)] = &[
    (None, 36.0),
    (Some(""), 0.0),
    (Some("ABCDEFGHIJKLMNOPQRSTUVWXYZ"), 22.0),
    (Some("abcdefghijklmnopqrstuvwxyz"), 22.0),
    (Some("0123456789 .,:;!?&@#%()[]"), 22.0),
    (Some(""), 0.0),
    (Some("The quick brown fox jumps over the lazy dog."), 14.0),
    (Some("The quick brown fox jumps over the lazy dog."), 22.0),
    (Some("The quick brown fox jumps over the lazy dog."), 36.0),
];

/// A font's specimen, drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Specimen {
    /// The font's full name, from its name table.
    pub name: String,
    /// The width in device pixels.
    pub width: u32,
    /// The height in device pixels.
    pub height: u32,
    /// Premultiplied RGBA pixels, row after row.
    pub pixels: Vec<u8>,
}

/// The specimen of the font file at `path`, `width` logical pixels wide at
/// `scale`, in `colour`; `None` when it is no plain file or no font the
/// parser reads, or the read was cancelled. Blocks.
pub(super) fn read_specimen(
    path: &Path,
    width: i32,
    scale: i32,
    colour: (u8, u8, u8),
    cancellable: &gio::Cancellable,
) -> Option<Specimen> {
    let file = super::open_plain_file(path)?;
    let mut bytes = Vec::new();
    file.take(FONT_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if cancellable.is_cancelled() || u64::try_from(bytes.len()).unwrap_or(u64::MAX) > FONT_LIMIT {
        return None;
    }
    specimen(&bytes, width, scale, colour)
}

/// The full name of the font in `bytes`: its name table's full name, or
/// its family name.
fn font_name(bytes: &[u8]) -> Option<String> {
    let face = ttf_parser::Face::parse(bytes, 0).ok()?;
    let named = |id: u16| {
        face.names()
            .into_iter()
            .filter(|name| name.name_id == id && name.is_unicode())
            .find_map(|name| name.to_string())
            .filter(|name| !name.trim().is_empty())
    };
    named(ttf_parser::name_id::FULL_NAME).or_else(|| named(ttf_parser::name_id::FAMILY))
}

/// The specimen of the font in `bytes` (the first face of a collection).
pub(super) fn specimen(bytes: &[u8], width: i32, scale: i32, colour: (u8, u8, u8)) -> Option<Specimen> {
    let font = FontRef::try_from_slice_and_index(bytes, 0).ok()?;
    let name = font_name(bytes).unwrap_or_default();
    #[expect(clippy::cast_precision_loss, reason = "a window's scale is a small number")]
    let scale = scale.clamp(1, 8) as f32;
    let width = u16::try_from(width.clamp(1, i32::from(u16::MAX))).unwrap_or(1);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive width"
    )]
    let width = ((f32::from(width) * scale) as u32).clamp(1, MAX_WIDTH);
    // Where each line's baseline is, and the whole height.
    let mut placed = Vec::with_capacity(LINES.len());
    let mut y = MARGIN * scale;
    for (text, size) in LINES {
        let text = text.map_or(name.as_str(), |text| text);
        if text.is_empty() {
            y += GROUP_GAP * scale;
            continue;
        }
        let scaled = font.as_scaled(PxScale::from(size * scale));
        let baseline = y + scaled.ascent();
        placed.push((text, size * scale, baseline));
        y = baseline - scaled.descent() + scaled.line_gap();
        if !y.is_finite() || !(0.0..=MAX_HEIGHT).contains(&y) {
            return None;
        }
    }
    let height = (y + MARGIN * scale).ceil();
    if height > MAX_HEIGHT {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "within MAX_HEIGHT"
    )]
    let height = (height as u32).max(1);
    let mut pixels = vec![0_u8; usize::try_from(width).ok()? * usize::try_from(height).ok()? * 4];
    for (text, size, baseline) in placed {
        draw_line(
            &font,
            text,
            size,
            (MARGIN * scale, baseline),
            (width, height),
            colour,
            &mut pixels,
        );
    }
    Some(Specimen {
        name,
        width,
        height,
        pixels,
    })
}

/// Draws `text` at `size` device pixels from `origin`, the start of its
/// baseline, into `pixels` of `bounds`; what goes past the right edge is
/// left out.
fn draw_line(
    font: &FontRef<'_>,
    text: &str,
    size: f32,
    origin: (f32, f32),
    bounds: (u32, u32),
    colour: (u8, u8, u8),
    pixels: &mut [u8],
) {
    let scaled = font.as_scaled(PxScale::from(size));
    let mut x = origin.0;
    let mut previous: Option<GlyphId> = None;
    #[expect(clippy::cast_precision_loss, reason = "at most a few thousand pixels")]
    let right = bounds.0 as f32;
    for character in text.chars() {
        let id = scaled.glyph_id(character);
        if let Some(previous) = previous {
            x += scaled.kern(previous, id);
        }
        previous = Some(id);
        if x >= right {
            break;
        }
        let glyph = id.with_scale_and_position(PxScale::from(size), point(x, origin.1));
        x += scaled.h_advance(id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let area = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            #[expect(clippy::cast_possible_truncation, reason = "pixel positions")]
            let (px, py) = (
                area.min.x as i64 + i64::from(gx),
                area.min.y as i64 + i64::from(gy),
            );
            let (Ok(px), Ok(py)) = (u32::try_from(px), u32::try_from(py)) else {
                return;
            };
            if px >= bounds.0 || py >= bounds.1 {
                return;
            }
            let at = (usize::try_from(py).unwrap_or(0) * usize::try_from(bounds.0).unwrap_or(0)
                + usize::try_from(px).unwrap_or(0))
                * 4;
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0 to 255")]
            let alpha = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
            if alpha <= pixels[at + 3] {
                return;
            }
            let premultiply =
                |channel: u8| u8::try_from(u16::from(channel) * u16::from(alpha) / 255).unwrap_or(0);
            pixels[at] = premultiply(colour.0);
            pixels[at + 1] = premultiply(colour.1);
            pixels[at + 2] = premultiply(colour.2);
            pixels[at + 3] = alpha;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font the system has, for the tests: the first TrueType or
    /// OpenType file in its fonts folder, if any.
    fn system_font() -> Option<std::path::PathBuf> {
        let mut folders = vec![std::path::PathBuf::from("/usr/share/fonts")];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == "ttf" || extension == "otf")
                {
                    return Some(path);
                }
            }
        }
        None
    }

    /// A font is drawn as its specimen, in the colour asked for, with its
    /// name; what is no font is refused.
    #[test]
    fn a_font_is_drawn_as_a_specimen() {
        assert_eq!(specimen(b"not a font", 600, 1, (0, 0, 0)), None);
        let Some(path) = system_font() else {
            eprintln!("no system font to draw: skipped");
            return;
        };
        let bytes = std::fs::read(&path).unwrap();
        let drawn = specimen(&bytes, 600, 2, (0x20, 0x40, 0x80)).expect("a font");
        assert_eq!(drawn.width, 1200, "drawn at the window's scale");
        assert!(drawn.height > 200 && drawn.height < 2000, "{}", drawn.height);
        assert_eq!(drawn.pixels.len(), (drawn.width * drawn.height * 4) as usize);
        assert!(!drawn.name.is_empty(), "named by its name table");
        let inked = drawn.pixels.chunks(4).filter(|pixel| pixel[3] == 255).count();
        assert!(inked > 1000, "the glyphs are drawn: {inked}");
        let solid = drawn.pixels.chunks(4).find(|pixel| pixel[3] == 255).unwrap();
        assert_eq!(solid, [0x20, 0x40, 0x80, 255]);
    }
}
