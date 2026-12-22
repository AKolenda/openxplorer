// SPDX-License-Identifier: AGPL-3.0-only
//! The AES-256 encryption of a new `.7z` with a password, as 7-Zip writes
//! it (the coder `7zAES`).
//!
//! The key is made from the password and a random salt by 2^19 rounds of
//! SHA-256, 7-Zip's own number, and the packed data is encrypted in CBC
//! mode, filled up with zeros to whole blocks. Making the key takes a
//! noticeable fraction of a second and a reader makes it again for every
//! block of the archive, so [`super::seven_zip_writer`] packs the files of
//! an encrypted archive into one.

use aes::cipher::{Array, BlockModeEncrypt, KeyIvInit};
use sha2::{Digest, Sha256};

use crate::archive::{ArchiveError, ArchivePassword};

/// 2 to this power SHA-256 rounds make the key, as 7-Zip makes it.
const KEY_ROUNDS_POWER: u8 = 19;
/// The bytes of the salt, of the initialization vector and of a block.
const BLOCK: usize = 16;
/// The bytes of [`SevenZipEncryption::properties`].
pub(super) const PROPERTIES: usize = 2 + 2 * BLOCK;

/// The cipher over one encrypted stream.
pub(super) struct SevenZipEncryption {
    cipher: cbc::Encryptor<aes::Aes256>,
    salt: [u8; BLOCK],
    vector: [u8; BLOCK],
    /// Encrypted up to its last whole block; the rest waits for more.
    waiting: Vec<u8>,
}

impl SevenZipEncryption {
    /// A new stream encrypted with `password` under a random salt and
    /// initialization vector.
    ///
    /// # Errors
    ///
    /// When the kernel's random source cannot be read.
    pub(super) fn new(password: &ArchivePassword) -> Result<Self, ArchiveError> {
        let (mut salt, mut vector) = ([0u8; BLOCK], [0u8; BLOCK]);
        crate::random::fill_random(&mut salt)?;
        crate::random::fill_random(&mut vector)?;
        let mut key = key(password, &salt, KEY_ROUNDS_POWER);
        let cipher = cbc::Encryptor::new(&key.into(), &vector.into());
        // The key stays in memory no longer than the cipher needs it.
        key.fill(0);
        std::hint::black_box(&key);
        Ok(Self {
            cipher,
            salt,
            vector,
            waiting: Vec::new(),
        })
    }

    /// The properties of the coder: the rounds, and the salt and the
    /// vector with their sizes less one in a bit and a half byte each.
    pub(super) fn properties(&self) -> [u8; PROPERTIES] {
        let mut properties = [0xff; PROPERTIES];
        properties[0] = 0xc0 | KEY_ROUNDS_POWER;
        properties[2..2 + BLOCK].copy_from_slice(&self.salt);
        properties[2 + BLOCK..].copy_from_slice(&self.vector);
        properties
    }

    /// `data`, the stream's next bytes, encrypted as far as whole blocks
    /// go.
    pub(super) fn encrypt(&mut self, data: &[u8]) -> Vec<u8> {
        let mut bytes = std::mem::take(&mut self.waiting);
        bytes.extend_from_slice(data);
        self.waiting = bytes.split_off(bytes.len() - bytes.len() % BLOCK);
        let (blocks, _) = Array::slice_as_chunks_mut(&mut bytes);
        self.cipher.encrypt_blocks(blocks);
        bytes
    }

    /// The stream's last block, when its bytes did not fill one.
    pub(super) fn finish(&mut self) -> Vec<u8> {
        if self.waiting.is_empty() {
            return Vec::new();
        }
        self.encrypt(&vec![0; BLOCK - self.waiting.len()])
    }
}

/// The key `password` and `salt` give after 2 to the `power` rounds: the
/// SHA-256 of the salt, the password in UTF-16 and the number of the
/// round, for every round.
fn key(password: &ArchivePassword, salt: &[u8], power: u8) -> [u8; 32] {
    let mut round = salt.to_vec();
    round.extend(password.text().encode_utf16().flat_map(u16::to_le_bytes));
    let number_at = round.len();
    round.extend_from_slice(&[0; 8]);
    let mut hasher = Sha256::new();
    for number in 0..1_u64 << power {
        round[number_at..].copy_from_slice(&number.to_le_bytes());
        hasher.update(&round);
    }
    round.fill(0);
    std::hint::black_box(&round);
    hasher.finalize().into()
}
