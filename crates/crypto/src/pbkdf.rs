//! PBKDF2-HMAC-SHA-256 (RFC 8018) and constant-time comparison, for SCRAM
//! (RFC 5802, RFC 7677): the salted password a verifier is made from, and the
//! check of a client proof against a stored key.

use std::num::NonZeroU32;

use aws_lc_rs::{constant_time, pbkdf2};

use crate::digest::SHA256_LEN;
use crate::error::CryptoError;

/// PBKDF2 with HMAC-SHA-256, one 32-byte block: SCRAM's `SaltedPassword`.
/// The FIPS-approved service needs a salt of at least 16 bytes, a secret of
/// at least 14 and 1,000 iterations; SCRAM's defaults (16 and 4,096) meet the
/// first and last.
pub fn pbkdf2_hmac_sha256(secret: &[u8], salt: &[u8], iterations: NonZeroU32) -> [u8; SHA256_LEN] {
    let mut out = [0u8; SHA256_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        secret,
        &mut out,
    );
    out
}

/// Ok when `a` equals `b`, compared in time that depends on the lengths only.
pub fn ct_eq(a: &[u8], b: &[u8]) -> Result<(), CryptoError> {
    #[allow(deprecated)]
    Ok(constant_time::verify_slices_are_equal(a, b)?)
}
