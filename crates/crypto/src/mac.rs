//! HMAC-SHA-256 with constant-time verification in the module.

use aws_lc_rs::hmac;

use crate::digest::SHA256_LEN;
use crate::error::CryptoError;
use crate::key::Key;

/// The HMAC-SHA-256 of `data` under a key of any length.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; SHA256_LEN] {
    MacKey::from_slice(key).sign(data)
}

/// An HMAC-SHA-256 key, prepared once and used for many messages.
pub struct MacKey(hmac::Key);

impl MacKey {
    /// A MAC key from a 256-bit secret (the cell integrity key, a DEK).
    pub fn new(key: &Key) -> Self {
        Self::from_slice(key.expose_secret())
    }

    /// A MAC key from raw bytes of any length.
    pub fn from_slice(key: &[u8]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, key))
    }

    /// The tag of `data`.
    pub fn sign(&self, data: &[u8]) -> [u8; SHA256_LEN] {
        let mut out = [0u8; SHA256_LEN];
        out.copy_from_slice(hmac::sign(&self.0, data).as_ref());
        out
    }

    /// Ok when `tag` is the tag of `data`, compared in constant time.
    pub fn verify(&self, data: &[u8], tag: &[u8]) -> Result<(), CryptoError> {
        Ok(hmac::verify(&self.0, data, tag)?)
    }
}
