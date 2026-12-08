// SPDX-License-Identifier: AGPL-3.0-only
//! Writing a `.tar` or a `.tar.xz` (ARC-023): POSIX ustar headers, a GNU
//! long-name entry for paths over 100 bytes, sizes over 8 GiB in GNU's
//! base-256 form, stored plain as `tar -c` writes it or compressed with
//! gzip, bzip2 or XZ as `tar -cz`, `-cj` and `-cJ` do. Files are stored with mode 0644 and folders 0755,
//! like the ZIP writer's fixed attributes; links and special files never
//! reach it.

use std::io::{self, Read, Write};

use lzma_rust2::{XzOptions, XzWriter};

use crate::archive::tar::TarOwner;
use crate::archive::ArchiveError;
use crate::transfer::Cancellation;

/// The size of a header and of the blocks data is padded to.
const BLOCK: usize = 512;
/// The longest name a ustar header holds by itself.
const NAME_FIELD: usize = 100;
/// The XZ preset `xz` uses by default.
const XZ_PRESET: u32 = 6;
/// The size of the blocks file data is copied in.
const COPY_BYTES: usize = 64 * 1024;

/// Where the TAR stream goes: the file itself, or an encoder.
enum TarOutput<W: Write> {
    Plain(W),
    Gzip(flate2::write::GzEncoder<W>),
    Bzip2(bzip2::write::BzEncoder<W>),
    Xz(Box<XzWriter<W>>),
}

impl<W: Write> Write for TarOutput<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(output) => output.write(buffer),
            Self::Gzip(output) => output.write(buffer),
            Self::Bzip2(output) => output.write(buffer),
            Self::Xz(output) => output.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(output) => output.flush(),
            Self::Gzip(output) => output.flush(),
            Self::Bzip2(output) => output.flush(),
            Self::Xz(output) => output.flush(),
        }
    }
}

/// Writes TAR entries, plain or into an XZ stream.
pub(in crate::archive) struct TarWriter<W: Write> {
    output: TarOutput<W>,
    /// Who owns the entries written next; root (0, 0) without one.
    owner: Option<TarOwner>,
}

impl<W: Write> TarWriter<W> {
    /// A writer storing the TAR uncompressed into `output`.
    pub(in crate::archive) fn plain(output: W) -> Self {
        Self {
            output: TarOutput::Plain(output),
            owner: None,
        }
    }

    /// A writer compressing into `output` with gzip at `level`, 1
    /// (faster) to 9 (smaller), or gzip's default.
    pub(in crate::archive) fn gzip(output: W, level: Option<u32>) -> Self {
        let level = level.map_or_else(flate2::Compression::default, |level| {
            flate2::Compression::new(level.clamp(1, 9))
        });
        Self {
            output: TarOutput::Gzip(flate2::write::GzEncoder::new(output, level)),
            owner: None,
        }
    }

    /// A writer compressing into `output` with bzip2 at `level`, 1
    /// (faster) to 9 (smaller), or bzip2's default.
    pub(in crate::archive) fn bzip2(output: W, level: Option<u32>) -> Self {
        let level = level.map_or_else(bzip2::Compression::default, |level| {
            bzip2::Compression::new(level.clamp(1, 9))
        });
        Self {
            output: TarOutput::Bzip2(bzip2::write::BzEncoder::new(output, level)),
            owner: None,
        }
    }

    /// A writer compressing into `output` with XZ at the preset `level`,
    /// 1 (faster) to 9 (smaller), or `xz`'s default.
    ///
    /// # Errors
    ///
    /// The XZ encoder's error.
    pub(in crate::archive) fn xz(output: W, level: Option<u32>) -> Result<Self, ArchiveError> {
        let preset = level.map_or(XZ_PRESET, |level| level.clamp(1, 9));
        let output = XzWriter::new(output, XzOptions::with_preset(preset))?;
        Ok(Self {
            output: TarOutput::Xz(Box::new(output)),
            owner: None,
        })
    }

    /// Has the entries written next owned by `owner`, as the archive they
    /// come from records them; root (0, 0) with `None`.
    pub(in crate::archive) fn set_owner(&mut self, owner: Option<TarOwner>) {
        self.owner = owner;
    }

    /// Adds the folder `name` (ending with `/`) with the `rwx` bits
    /// `mode`.
    ///
    /// # Errors
    ///
    /// The output's error.
    pub(in crate::archive) fn add_folder(
        &mut self,
        name: &str,
        modified: u64,
        mode: u32,
    ) -> Result<(), ArchiveError> {
        self.write_header(name, b'5', mode & 0o7777, 0, modified)
    }

    /// Adds the file `name`, modified and with the `rwx` bits as
    /// `(modified, mode)` say, with the `size` bytes `content` holds.
    /// `progress` is told the bytes of it written so far after each block.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::SourceChanged`] when `content` holds more or fewer
    /// bytes than `size`, [`ArchiveError::Cancelled`], or the error of
    /// reading or writing.
    pub(in crate::archive) fn add_file(
        &mut self,
        name: &str,
        (modified, mode): (u64, u32),
        size: u64,
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        self.write_header(name, b'0', mode & 0o7777, size, modified)?;
        let mut left = size;
        let mut block = vec![0u8; COPY_BYTES];
        while left > 0 {
            cancel.check()?;
            let wanted = usize::try_from(left.min(COPY_BYTES as u64)).unwrap_or(COPY_BYTES);
            let count = content.read(&mut block[..wanted])?;
            if count == 0 {
                return Err(ArchiveError::SourceChanged);
            }
            self.output.write_all(&block[..count])?;
            left -= count as u64;
            progress(size - left);
        }
        // A file that grew since it was measured would be cut short.
        if content.read(&mut block[..1])? != 0 {
            return Err(ArchiveError::SourceChanged);
        }
        self.pad(size)
    }

    /// Adds the symbolic link `name` pointing at `target`, with the `rwx`
    /// bits `mode`; a target over 100 bytes goes into a GNU long-link
    /// entry first, as `tar` writes it.
    ///
    /// # Errors
    ///
    /// The output's error.
    pub(in crate::archive) fn add_link(
        &mut self,
        name: &str,
        target: &str,
        modified: u64,
        mode: u32,
    ) -> Result<(), ArchiveError> {
        let target = target.as_bytes();
        if target.len() > NAME_FIELD {
            let long = [target, b"\0"].concat();
            let length = long.len() as u64;
            self.output
                .write_all(&header(b"././@LongLink", b'K', 0o644, length, 0, None))?;
            self.output.write_all(&long)?;
            self.pad(length)?;
        }
        let bytes = name.as_bytes();
        if bytes.len() > NAME_FIELD {
            let long = [bytes, b"\0"].concat();
            let length = long.len() as u64;
            self.output
                .write_all(&header(b"././@LongLink", b'L', 0o644, length, 0, None))?;
            self.output.write_all(&long)?;
            self.pad(length)?;
        }
        let short = &bytes[..bytes.len().min(NAME_FIELD)];
        let mut block = header(short, b'2', mode & 0o7777, 0, modified, self.owner.as_ref());
        let link = &target[..target.len().min(NAME_FIELD)];
        block[157..157 + link.len()].copy_from_slice(link);
        rewrite_checksum(&mut block);
        self.output.write_all(&block)?;
        Ok(())
    }

    /// Writes the two empty blocks that end a TAR and finishes the XZ
    /// stream, if any.
    ///
    /// # Errors
    ///
    /// The output's error.
    pub(in crate::archive) fn finish(mut self) -> Result<W, ArchiveError> {
        self.output.write_all(&[0u8; 2 * BLOCK])?;
        match self.output {
            TarOutput::Plain(mut output) => {
                output.flush()?;
                Ok(output)
            }
            TarOutput::Gzip(output) => Ok(output.finish()?),
            TarOutput::Bzip2(output) => Ok(output.finish()?),
            TarOutput::Xz(output) => Ok(output.finish()?),
        }
    }

    /// Writes the header of `name`, preceded by a GNU long-name entry when
    /// the name does not fit.
    fn write_header(
        &mut self,
        name: &str,
        kind: u8,
        mode: u32,
        size: u64,
        modified: u64,
    ) -> Result<(), ArchiveError> {
        let bytes = name.as_bytes();
        if bytes.len() > NAME_FIELD {
            let long = [bytes, b"\0"].concat();
            let length = long.len() as u64;
            self.output
                .write_all(&header(b"././@LongLink", b'L', 0o644, length, 0, None))?;
            self.output.write_all(&long)?;
            self.pad(length)?;
        }
        let short = &bytes[..bytes.len().min(NAME_FIELD)];
        self.output
            .write_all(&header(short, kind, mode, size, modified, self.owner.as_ref()))?;
        Ok(())
    }

    /// Pads data of `size` bytes to whole blocks.
    fn pad(&mut self, size: u64) -> Result<(), ArchiveError> {
        let used = usize::try_from(size % BLOCK as u64).unwrap_or(0);
        if used > 0 {
            self.output.write_all(&[0u8; BLOCK][used..])?;
        }
        Ok(())
    }
}

/// A ustar header.
fn header(
    name: &[u8],
    kind: u8,
    mode: u32,
    size: u64,
    modified: u64,
    owner: Option<&TarOwner>,
) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..name.len()].copy_from_slice(name);
    block[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    block[108..116].copy_from_slice(b"0000000\0");
    block[116..124].copy_from_slice(b"0000000\0");
    if let Some(owner) = owner {
        write_number(&mut block[108..116], owner.uid);
        write_number(&mut block[116..124], owner.gid);
        // An edit refuses names longer than their fields before writing.
        let uname = &owner.uname.as_bytes()[..owner.uname.len().min(32)];
        block[265..265 + uname.len()].copy_from_slice(uname);
        let gname = &owner.gname.as_bytes()[..owner.gname.len().min(32)];
        block[297..297 + gname.len()].copy_from_slice(gname);
    }
    write_number(&mut block[124..136], size);
    write_number(&mut block[136..148], modified);
    block[156] = kind;
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    rewrite_checksum(&mut block);
    block
}

/// Fills in the checksum of a header whose other fields are written.
fn rewrite_checksum(block: &mut [u8; BLOCK]) {
    block[148..156].copy_from_slice(b"        ");
    let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// `value` as 11 octal digits, or in base-256 when it does not fit.
fn write_number(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    if value < 1 << (3 * digits) {
        field.copy_from_slice(format!("{value:0digits$o}\0").as_bytes());
        return;
    }
    field.fill(0);
    let bytes = value.to_be_bytes();
    let start = field.len() - bytes.len();
    field[start..].copy_from_slice(&bytes);
    field[0] = 0x80;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_too_large_for_octal_use_base_256() {
        let mut field = [0u8; 12];
        write_number(&mut field, 0o777);
        assert_eq!(&field, b"00000000777\0");
        write_number(&mut field, 1 << 40);
        assert_eq!(field[0], 0x80);
        assert_eq!(field[6], 1);
    }
}
