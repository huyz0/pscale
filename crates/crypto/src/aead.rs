//! AES-256-GCM sealed and opened in place, with no heap allocation.
//!
//! In FIPS 140-3 only the module may choose a GCM nonce when sealing (SP
//! 800-38D §8.2.2): a seal under a caller's nonce is not an approved service.
//! So `seal` returns the nonce it used, and the caller stores it beside the
//! ciphertext. Production seals through `module::ModuleAead`; simulation and
//! tests through `SeededAead`, which only a `sim` or test build has.

use aws_lc_rs::aead;

use crate::error::CryptoError;

/// Bytes in a nonce.
pub const NONCE_LEN: usize = 12;
/// Bytes in a tag.
pub const TAG_LEN: usize = 16;

/// A 96-bit GCM nonce, stored beside the ciphertext it sealed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nonce([u8; NONCE_LEN]);

impl Nonce {
    /// A nonce read back from storage.
    pub fn from_bytes(bytes: [u8; NONCE_LEN]) -> Self {
        Self(bytes)
    }

    /// The bytes to store.
    pub fn as_bytes(&self) -> &[u8; NONCE_LEN] {
        &self.0
    }

    pub(crate) fn module(self) -> aead::Nonce {
        aead::Nonce::assume_unique_for_key(self.0)
    }

    pub(crate) fn from_module(n: aead::Nonce) -> Self {
        let mut b = [0u8; NONCE_LEN];
        b.copy_from_slice(n.as_ref());
        Self(b)
    }
}

/// AES-256-GCM under one key (an SST key, a log-entry key).
pub trait Aead {
    /// Encrypts `buf` in place under a fresh nonce; returns that nonce and the
    /// tag. `aad` binds where the bytes belong (security.md §3.3), so moved
    /// bytes fail to open.
    fn seal(&mut self, aad: &[u8], buf: &mut [u8]) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError>;

    /// Decrypts `sealed`, the ciphertext followed by its tag, in place when the
    /// tag verifies under `nonce` and `aad`; returns the plaintext, the first
    /// `sealed.len() - TAG_LEN` bytes. Never use the bytes on failure.
    fn open<'a>(
        &self,
        nonce: Nonce,
        aad: &[u8],
        sealed: &'a mut [u8],
    ) -> Result<&'a mut [u8], CryptoError>;
}

pub(crate) fn tag_bytes(tag: aead::Tag) -> [u8; TAG_LEN] {
    let mut out = [0u8; TAG_LEN];
    out.copy_from_slice(tag.as_ref());
    out
}

#[cfg(any(test, feature = "sim"))]
pub use seeded::SeededAead;

#[cfg(any(test, feature = "sim"))]
mod seeded {
    use aws_lc_rs::aead;

    use super::{Aead, Nonce, TAG_LEN, tag_bytes};
    use crate::error::CryptoError;
    use crate::key::Key;
    use crate::random::{SecureRandom, SeededRandom};

    /// AES-256-GCM whose nonces come from a seeded stream, so a simulation's
    /// bytes repeat under its seed. Not an approved service and not secure:
    /// only a `sim` or test build has it, and `scripts/check-rust.py` refuses
    /// the `sim` feature in a normal dependency.
    pub struct SeededAead {
        key: aead::LessSafeKey,
        rng: SeededRandom,
    }

    impl SeededAead {
        /// The cipher under `key`, with nonces drawn from `rng`.
        pub fn new(key: &Key, rng: SeededRandom) -> Self {
            let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, key.expose_secret())
                .expect("a 32-byte key is always valid for AES-256-GCM");
            Self {
                key: aead::LessSafeKey::new(unbound),
                rng,
            }
        }
    }

    impl Aead for SeededAead {
        fn seal(
            &mut self,
            aad: &[u8],
            buf: &mut [u8],
        ) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError> {
            let mut n = [0u8; super::NONCE_LEN];
            self.rng.fill(&mut n)?;
            let nonce = Nonce::from_bytes(n);
            let tag =
                self.key
                    .seal_in_place_separate_tag(nonce.module(), aead::Aad::from(aad), buf)?;
            Ok((nonce, tag_bytes(tag)))
        }

        fn open<'a>(
            &self,
            nonce: Nonce,
            aad: &[u8],
            sealed: &'a mut [u8],
        ) -> Result<&'a mut [u8], CryptoError> {
            Ok(self
                .key
                .open_in_place(nonce.module(), aead::Aad::from(aad), sealed)?)
        }
    }
}
