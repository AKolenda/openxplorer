// SPDX-License-Identifier: AGPL-3.0-only
//! `WinZip`'s AES encryption of ZIP members (AE-1 and AE-2), as 7-Zip,
//! `WinZip`, `WinRAR` and Ark read and write it.
//!
//! An encrypted member has compression method 99 and an extra field
//! (0x9901) that holds the vendor version (1 for AE-1, 2 for AE-2), the
//! key strength (1, 2 or 3 for AES-128, -192 or -256) and the method its
//! data is really compressed with. Its data is:
//!
//! - a random salt (8, 12 or 16 bytes, by the strength);
//! - a 2-byte password verifier;
//! - the compressed data, encrypted with AES in counter mode, the counter
//!   a 128-bit little-endian number starting at 1;
//! - a 10-byte authentication code: the first bytes of the HMAC-SHA1 of
//!   the encrypted data.
//!
//! The encryption key, the authentication key and the verifier come from
//! the password and the salt by PBKDF2-HMAC-SHA1 with 1,000 rounds. A
//! wrong password fails the verifier 65,535 times in 65,536; the
//! authentication code catches the rest, and any change to the data. An
//! AE-2 member records no CRC-32 (it would tell something about the
//! plain data): the authentication code is its only check. Compress to
//! writes AE-2 with AES-256, as 7-Zip does.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use aes::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

/// The compression method number of an AES-encrypted member.
pub(in crate::archive) const AES_METHOD: u16 = 99;
/// The header id of the AES extra field.
pub(in crate::archive) const AES_EXTRA_ID: u16 = 0x9901;
/// The size of the AES extra field's data.
const AES_EXTRA_SIZE: u16 = 7;
/// The version needed to extract an AES-encrypted member (5.1).
pub(in crate::archive) const AES_VERSION_NEEDED: u16 = 51;
/// AE-2: no CRC-32 is recorded.
pub(in crate::archive) const AE_2: u16 = 2;
/// AES-256.
pub(in crate::archive) const STRENGTH_256: u8 = 3;
/// The bytes of the password verifier.
const VERIFIER_LENGTH: usize = 2;
/// The bytes of the authentication code.
pub(in crate::archive) const AUTHENTICATION_CODE_LENGTH: usize = 10;
/// PBKDF2's rounds, fixed by the format.
const KEY_DERIVATION_ROUNDS: u32 = 1000;
/// The counter block the keystream starts at: 1, little-endian.
const FIRST_COUNTER: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// What the AES extra field of a member records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AesMethod {
    /// 1 for AE-1, which records the CRC-32; 2 for AE-2, which does not.
    pub(crate) vendor_version: u16,
    /// 1, 2 or 3: AES-128, AES-192 or AES-256.
    pub(crate) strength: u8,
    /// The method the data is compressed with, under the encryption.
    pub(crate) method: u16,
}

impl AesMethod {
    /// The method Compress to writes: AE-2, AES-256, deflated data.
    pub(in crate::archive) const fn written(method: u16) -> Self {
        Self {
            vendor_version: AE_2,
            strength: STRENGTH_256,
            method,
        }
    }

    /// Reads the data of an AES extra field; `None` when it is not one
    /// this reader knows: too short, not "AE", or another strength or
    /// version.
    pub(in crate::archive) fn parse(data: &[u8]) -> Option<Self> {
        let [v0, v1, b'A', b'E', strength, m0, m1, ..] = *data else {
            return None;
        };
        let parsed = Self {
            vendor_version: u16::from_le_bytes([v0, v1]),
            strength,
            method: u16::from_le_bytes([m0, m1]),
        };
        let is_known = matches!(parsed.vendor_version, 1 | AE_2) && parsed.salt_length().is_some();
        is_known.then_some(parsed)
    }

    /// The extra field this method is recorded with, header included.
    pub(in crate::archive) fn extra_field(self) -> [u8; 11] {
        let [v0, v1] = self.vendor_version.to_le_bytes();
        let [i0, i1] = AES_EXTRA_ID.to_le_bytes();
        let [s0, s1] = AES_EXTRA_SIZE.to_le_bytes();
        let [m0, m1] = self.method.to_le_bytes();
        [i0, i1, s0, s1, v0, v1, b'A', b'E', self.strength, m0, m1]
    }

    /// Whether the member records the CRC-32 of its data (AE-1).
    pub(crate) fn records_crc(self) -> bool {
        self.vendor_version != AE_2
    }

    /// The bytes of the salt for this strength.
    fn salt_length(self) -> Option<usize> {
        match self.strength {
            1 => Some(8),
            2 => Some(12),
            3 => Some(16),
            _ => None,
        }
    }

    /// The bytes the encryption adds to the data: salt, verifier and
    /// authentication code.
    pub(in crate::archive) fn overhead(self) -> u64 {
        (self.salt_length().unwrap_or(16) + VERIFIER_LENGTH + AUTHENTICATION_CODE_LENGTH) as u64
    }
}

/// AES in counter mode, at one of the three key sizes.
enum Keystream {
    Aes128(ctr::Ctr128LE<aes::Aes128>),
    Aes192(ctr::Ctr128LE<aes::Aes192>),
    Aes256(ctr::Ctr128LE<aes::Aes256>),
}

impl Keystream {
    fn new(key: &[u8]) -> Self {
        // The key is cut to one of these three lengths below, so every
        // `new_from_slices` succeeds.
        match key.len() {
            16 => Self::Aes128(ctr::Ctr128LE::new_from_slices(key, &FIRST_COUNTER).expect("a 16-byte key")),
            24 => Self::Aes192(ctr::Ctr128LE::new_from_slices(key, &FIRST_COUNTER).expect("a 24-byte key")),
            _ => Self::Aes256(ctr::Ctr128LE::new_from_slices(key, &FIRST_COUNTER).expect("a 32-byte key")),
        }
    }

    /// Encrypts or decrypts `data` in place: the two are the same.
    fn apply(&mut self, data: &mut [u8]) {
        match self {
            Self::Aes128(stream) => stream.apply_keystream(data),
            Self::Aes192(stream) => stream.apply_keystream(data),
            Self::Aes256(stream) => stream.apply_keystream(data),
        }
    }
}

/// The keys one password and salt give.
struct Keys {
    keystream: Keystream,
    authentication: Hmac<Sha1>,
    verifier: [u8; VERIFIER_LENGTH],
}

impl Keys {
    /// Derives the keys from `password` and `salt` for `method`'s strength.
    fn derive(password: &[u8], salt: &[u8], method: AesMethod) -> Self {
        let key_length = match method.strength {
            1 => 16,
            2 => 24,
            _ => 32,
        };
        let mut derived = vec![0u8; 2 * key_length + VERIFIER_LENGTH];
        pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, KEY_DERIVATION_ROUNDS, &mut derived);
        let keystream = Keystream::new(&derived[..key_length]);
        let authentication = <Hmac<Sha1> as KeyInit>::new_from_slice(&derived[key_length..2 * key_length])
            .expect("HMAC takes a key of any length");
        let verifier = [derived[2 * key_length], derived[2 * key_length + 1]];
        // No key stays in memory longer than its cipher needs it.
        derived.fill(0);
        std::hint::black_box(&derived);
        Self {
            keystream,
            authentication,
            verifier,
        }
    }
}

/// The verdict of a member's authentication code, shared by the reader
/// that checks it and the member reader that reports it: 0 while the code
/// is not read yet, then [`AUTHENTIC`] or [`ALTERED`].
#[derive(Debug, Default)]
pub(in crate::archive) struct Authentication(AtomicU8);

const AUTHENTIC: u8 = 1;
const ALTERED: u8 = 2;

impl Authentication {
    /// True once the whole data was read and its code matched.
    pub(in crate::archive) fn is_authentic(&self) -> bool {
        self.0.load(Ordering::SeqCst) == AUTHENTIC
    }

    fn set(&self, authentic: bool) {
        self.0
            .store(if authentic { AUTHENTIC } else { ALTERED }, Ordering::SeqCst);
    }
}

/// Starts decrypting an AES member: reads the salt and verifier from
/// `source`, which holds the member's whole stored data, and checks the
/// password. `None` when the password is wrong.
///
/// # Errors
///
/// The source's read error; an archive that ends inside the salt or the
/// verifier is [`io::ErrorKind::UnexpectedEof`].
pub(in crate::archive) fn open<R: Read>(
    mut source: R,
    password: &[u8],
    method: AesMethod,
    stored_size: u64,
) -> io::Result<Option<(Decrypting<R>, Arc<Authentication>)>> {
    let salt_length = method.salt_length().unwrap_or(16);
    let mut salt = vec![0u8; salt_length];
    source.read_exact(&mut salt)?;
    let mut verifier = [0u8; VERIFIER_LENGTH];
    source.read_exact(&mut verifier)?;
    let keys = Keys::derive(password, &salt, method);
    if keys.verifier != verifier {
        return Ok(None);
    }
    let Some(remaining) = stored_size.checked_sub(method.overhead()) else {
        return Err(io::ErrorKind::UnexpectedEof.into());
    };
    let authentication = Arc::new(Authentication::default());
    let reader = Decrypting {
        source,
        remaining,
        keystream: keys.keystream,
        mac: Some(keys.authentication),
        authentication: Arc::clone(&authentication),
    };
    Ok(Some((reader, authentication)))
}

/// The plain data of an AES member, decrypted as it is read. The
/// authentication code is read and checked as soon as the last byte of
/// data is, and the verdict goes to the shared [`Authentication`].
pub(in crate::archive) struct Decrypting<R: Read> {
    source: R,
    /// Encrypted bytes not read yet.
    remaining: u64,
    keystream: Keystream,
    /// Taken when the code is checked.
    mac: Option<Hmac<Sha1>>,
    authentication: Arc<Authentication>,
}

impl<R: Read> Decrypting<R> {
    /// Reads the authentication code after the data and compares it.
    fn check_code(&mut self) -> io::Result<()> {
        let Some(mac) = self.mac.take() else {
            return Ok(());
        };
        let mut code = [0u8; AUTHENTICATION_CODE_LENGTH];
        self.source.read_exact(&mut code)?;
        self.authentication.set(mac.verify_truncated_left(&code).is_ok());
        Ok(())
    }
}

impl<R: Read> Read for Decrypting<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            self.check_code()?;
            return Ok(0);
        }
        let wanted = usize::try_from(self.remaining).map_or(buffer.len(), |left| left.min(buffer.len()));
        let count = self.source.read(&mut buffer[..wanted])?;
        if count == 0 && wanted > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let data = &mut buffer[..count];
        if let Some(mac) = &mut self.mac {
            mac.update(data);
        }
        self.keystream.apply(data);
        self.remaining -= count as u64;
        if self.remaining == 0 {
            // A decompressor stops at the end of its stream and may never
            // ask again: the code is checked with the last byte.
            self.check_code()?;
        }
        Ok(count)
    }
}

/// The encryption of one member being written: the salt and verifier
/// first, then the encrypted data; [`Self::finish`] adds the code.
pub(in crate::archive) struct Encrypting {
    keystream: Keystream,
    mac: Hmac<Sha1>,
    buffer: Vec<u8>,
}

impl Encrypting {
    /// Starts a member of `method` in `output` with `password`, writing a
    /// new random salt and the verifier.
    ///
    /// # Errors
    ///
    /// When the kernel's random source cannot be read, or the output's
    /// error.
    pub(in crate::archive) fn start(
        output: &mut impl Write,
        password: &[u8],
        method: AesMethod,
    ) -> io::Result<Self> {
        let mut salt = vec![0u8; method.salt_length().unwrap_or(16)];
        crate::random::fill_random(&mut salt)?;
        let keys = Keys::derive(password, &salt, method);
        output.write_all(&salt)?;
        output.write_all(&keys.verifier)?;
        Ok(Self {
            keystream: keys.keystream,
            mac: keys.authentication,
            buffer: Vec::new(),
        })
    }

    /// Writes `data`, the member's next bytes, encrypted into `output`.
    ///
    /// # Errors
    ///
    /// The output's error.
    pub(in crate::archive) fn write_all(&mut self, output: &mut impl Write, data: &[u8]) -> io::Result<()> {
        self.buffer.clear();
        self.buffer.extend_from_slice(data);
        self.keystream.apply(&mut self.buffer);
        self.mac.update(&self.buffer);
        output.write_all(&self.buffer)
    }

    /// Writes the authentication code into `output`.
    ///
    /// # Errors
    ///
    /// The output's error.
    pub(in crate::archive) fn finish(self, output: &mut impl Write) -> io::Result<()> {
        let code = self.mac.finalize().into_bytes();
        output.write_all(&code[..AUTHENTICATION_CODE_LENGTH])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encrypts `plain` as a member's stored data.
    fn encrypt(plain: &[u8], password: &[u8]) -> Vec<u8> {
        let method = AesMethod::written(0);
        let mut stored = Vec::new();
        let mut encrypting = Encrypting::start(&mut stored, password, method).unwrap();
        encrypting.write_all(&mut stored, plain).unwrap();
        encrypting.finish(&mut stored).unwrap();
        stored
    }

    fn decrypt(stored: &[u8], password: &[u8]) -> Option<(Vec<u8>, bool)> {
        let method = AesMethod::written(0);
        let (mut reader, authentication) = open(stored, password, method, stored.len() as u64).unwrap()?;
        let mut plain = Vec::new();
        reader.read_to_end(&mut plain).unwrap();
        Some((plain, authentication.is_authentic()))
    }

    #[test]
    fn data_round_trips_with_the_right_password_only() {
        let plain = b"lighthouse keeper's log, entry 7".repeat(1000);
        let stored = encrypt(&plain, b"tidewater");
        assert_eq!(
            stored.len() as u64,
            plain.len() as u64 + AesMethod::written(0).overhead()
        );
        assert_ne!(&stored[18..50], &plain[..32]);
        assert_eq!(decrypt(&stored, b"tidewater"), Some((plain, true)));
        assert_eq!(decrypt(&stored, b"tidewatex"), None);
    }

    #[test]
    fn a_changed_byte_fails_the_authentication_code() {
        let mut stored = encrypt(b"harbour charts", b"tidewater");
        stored[20] ^= 1;
        let (_, authentic) = decrypt(&stored, b"tidewater").unwrap();
        assert!(!authentic);
    }

    #[test]
    fn two_encryptions_never_share_a_salt() {
        assert_ne!(encrypt(b"same", b"same")[..16], encrypt(b"same", b"same")[..16]);
    }

    #[test]
    fn the_extra_field_round_trips() {
        let method = AesMethod::written(8);
        let field = method.extra_field();
        assert_eq!(&field[..4], &[0x01, 0x99, 7, 0]);
        assert_eq!(AesMethod::parse(&field[4..]), Some(method));
        assert_eq!(AesMethod::parse(b"\x02\x00XE\x03\x08\x00"), None);
        assert_eq!(AesMethod::parse(b"\x02\x00AE\x04\x08\x00"), None);
    }

    /// The key derivation is PBKDF2-HMAC-SHA1, checked against RFC 6070's
    /// first test vector.
    #[test]
    fn keys_follow_pbkdf2_hmac_sha1() {
        let mut derived = [0u8; 20];
        pbkdf2::pbkdf2_hmac::<Sha1>(b"password", b"salt", 1, &mut derived);
        assert_eq!(
            derived,
            [
                0x0c, 0x60, 0xc8, 0x0f, 0x96, 0x1f, 0x0e, 0x71, 0xf3, 0xa9, 0xb5, 0x24, 0xaf, 0x60, 0x12,
                0x06, 0x2f, 0xe0, 0x37, 0xa6
            ]
        );
    }
}
