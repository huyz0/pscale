//! The one crypto module (OQ-42): every security function in pscale goes
//! through this crate, and this crate goes through aws-lc-rs. Building with
//! the `fips` feature swaps in AWS-LC-FIPS without a code change.

mod aead;
mod digest;
mod error;
mod kdf;
mod key;
mod mac;
pub mod module;
mod pbkdf;
mod random;

#[cfg(any(test, feature = "sim"))]
pub use aead::SeededAead;
pub use aead::{Aead, NONCE_LEN, Nonce, TAG_LEN};
pub use digest::{SHA256_LEN, Sha256, sha224, sha256, sha384, sha512};
pub use error::CryptoError;
pub use kdf::{LOG_RUN, hkdf_sha256, log_key, sst_key};
pub use key::{KEY_LEN, Key};
pub use mac::{MacKey, hmac_sha256};
pub use pbkdf::{ct_eq, pbkdf2_hmac_sha256};
pub use random::SecureRandom;
#[cfg(any(test, feature = "sim"))]
pub use random::SeededRandom;

/// True when the module runs in its FIPS-approved mode. Only a build with
/// the `fips` feature can return true; a node built that way refuses to serve
/// when it returns false (NFR-X4).
pub fn fips_mode() -> bool {
    aws_lc_rs::try_fips_mode().is_ok()
}

#[cfg(test)]
mod tests;
