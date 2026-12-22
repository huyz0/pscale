//! The module's own sources of randomness, the runtime edge the simulator
//! replaces: its DRBG, and AES-256-GCM sealing under a nonce the module picks
//! (the approved GCM service, SP 800-38D §8.2.2). Neither name is re-exported:
//! a caller names it, so `scripts/check-rust.py` refuses it outside the files
//! listed in `scripts/nondeterminism-files.txt`. Code under simulation takes a
//! `SecureRandom` or an `Aead` instead.

use aws_lc_rs::aead;
use aws_lc_rs::rand::{self, SecureRandom as _};

use crate::aead::{Aead, Nonce, TAG_LEN, tag_bytes};
use crate::error::CryptoError;
use crate::key::Key;
use crate::random::SecureRandom;

/// The module's DRBG: the production source of security randomness.
#[derive(Default)]
pub struct ModuleRandom(rand::SystemRandom);

impl ModuleRandom {
    /// The module's DRBG.
    pub fn new() -> Self {
        Self(rand::SystemRandom::new())
    }
}

impl SecureRandom for ModuleRandom {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        Ok(self.0.fill(buf)?)
    }
}

/// AES-256-GCM with module-chosen nonces: the production `Aead`.
pub struct ModuleAead(aead::RandomizedNonceKey);

impl ModuleAead {
    /// The cipher under `key`.
    pub fn new(key: &Key) -> Self {
        Self(
            aead::RandomizedNonceKey::new(&aead::AES_256_GCM, key.expose_secret())
                .expect("a 32-byte key is always valid for AES-256-GCM"),
        )
    }

    /// [`Aead::seal`] by several threads at once: the module draws each nonce.
    pub fn seal_shared(
        &self,
        aad: &[u8],
        buf: &mut [u8],
    ) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError> {
        let (nonce, tag) = self
            .0
            .seal_in_place_separate_tag(aead::Aad::from(aad), buf)?;
        Ok((Nonce::from_module(nonce), tag_bytes(tag)))
    }
}

impl Aead for ModuleAead {
    fn seal(&mut self, aad: &[u8], buf: &mut [u8]) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError> {
        self.seal_shared(aad, buf)
    }

    fn open<'a>(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aead::SeededAead;
    use crate::random::SeededRandom;
    use pscale_sim::Entropy;

    #[test]
    fn module_random_fills_and_two_fills_differ() {
        let mut rng = ModuleRandom::new();
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        rng.fill(&mut a).unwrap();
        rng.fill(&mut b).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
        let _ = ModuleRandom::default();
    }

    #[test]
    fn module_aead_round_trips_with_a_fresh_nonce_per_seal() {
        let key = Key::from_bytes([8; 32]);
        let mut aead = ModuleAead::new(&key);
        let (mut a, mut b) = (*b"same block bytes", *b"same block bytes");
        let (na, ta) = aead.seal(b"aad", &mut a).unwrap();
        let (nb, _) = aead.seal(b"aad", &mut b).unwrap();
        assert_ne!(na, nb, "the module picks a new nonce each seal");
        assert_ne!(a, b, "so equal plaintexts seal to different bytes");
        let mut sealed = a.to_vec();
        sealed.extend_from_slice(&ta);
        assert_eq!(
            aead.open(na, b"aad", &mut sealed).unwrap(),
            b"same block bytes"
        );
        sealed[0] ^= 1;
        assert_eq!(aead.open(na, b"aad", &mut sealed), Err(CryptoError));
    }

    #[test]
    fn module_aead_opens_test_case_14() {
        let aead = ModuleAead::new(&Key::from_bytes([0; 32]));
        let mut sealed = crate::tests::tc14_sealed();
        let plain = aead
            .open(Nonce::from_bytes([0; 12]), &[], &mut sealed)
            .unwrap();
        assert_eq!(plain, &[0u8; 16]);
    }

    #[test]
    fn either_aead_opens_what_the_other_sealed() {
        let key = Key::from_bytes([3; 32]);
        let mut module = ModuleAead::new(&key);
        let mut seeded = SeededAead::new(&key, SeededRandom::new(Entropy::new(1)));
        let mut buf = *b"log record";
        let (n, t) = module.seal(b"g1", &mut buf).unwrap();
        let mut sealed = [&buf[..], &t[..]].concat();
        assert_eq!(seeded.open(n, b"g1", &mut sealed).unwrap(), b"log record");
        let mut buf = *b"log record";
        let (n, t) = seeded.seal(b"g1", &mut buf).unwrap();
        let mut sealed = [&buf[..], &t[..]].concat();
        assert_eq!(module.open(n, b"g1", &mut sealed).unwrap(), b"log record");
    }
}
