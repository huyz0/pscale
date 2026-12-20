//! AES-256-GCM in place, under a nonce the caller derives (security.md §3.2).
//! Sealing and opening allocate nothing.

use aws_lc_rs::aead;

use crate::error::CryptoError;
use crate::key::Key;

/// Bytes in a nonce.
pub const NONCE_LEN: usize = 12;
/// Bytes in a tag.
pub const TAG_LEN: usize = 16;

/// A 96-bit GCM nonce. Callers derive it from a position that is unique under
/// the key (a block offset in its SST, a record ordinal in its log entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nonce([u8; NONCE_LEN]);

impl Nonce {
    /// Four zero bytes, then `counter` big-endian.
    pub fn from_counter(counter: u64) -> Self {
        let mut n = [0u8; NONCE_LEN];
        n[4..].copy_from_slice(&counter.to_be_bytes());
        Self(n)
    }

    /// A nonce from raw bytes.
    pub fn from_bytes(bytes: [u8; NONCE_LEN]) -> Self {
        Self(bytes)
    }

    fn module(self) -> aead::Nonce {
        aead::Nonce::assume_unique_for_key(self.0)
    }
}

/// An AES-256-GCM key, prepared once for many blocks.
pub struct Aead(aead::LessSafeKey);

impl Aead {
    /// The cipher under `key` (an SST key, a log-entry key).
    pub fn new(key: &Key) -> Self {
        let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, key.expose_secret())
            .expect("a 32-byte key is always valid for AES-256-GCM");
        Self(aead::LessSafeKey::new(unbound))
    }

    /// Encrypts `buf` in place and returns its tag. `aad` binds where the
    /// block belongs (security.md §3.3), so a moved block fails to open.
    pub fn seal(
        &self,
        nonce: Nonce,
        aad: &[u8],
        buf: &mut [u8],
    ) -> Result<[u8; TAG_LEN], CryptoError> {
        let tag = self
            .0
            .seal_in_place_separate_tag(nonce.module(), aead::Aad::from(aad), buf)?;
        let mut out = [0u8; TAG_LEN];
        out.copy_from_slice(tag.as_ref());
        Ok(out)
    }

    /// Decrypts `sealed`, the ciphertext followed by its tag, in place, when the
    /// tag verifies under `nonce` and `aad`; returns the plaintext, the first
    /// `sealed.len() - TAG_LEN` bytes. Never return or use the bytes on failure.
    pub fn open<'a>(
        &self,
        nonce: Nonce,
        aad: &[u8],
        sealed: &'a mut [u8],
    ) -> Result<&'a mut [u8], CryptoError> {
        Ok(self
            .0
            .open_in_place(nonce.module(), aead::Aad::from(aad), sealed)?)
    }
}
