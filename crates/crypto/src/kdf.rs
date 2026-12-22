//! HKDF-SHA-256 and the key derivations of security.md §3.1.
//!
//! A derivation's info is its label and parts, each preceded by its length as
//! a big-endian u32, so ("sst", x) and ("log", y) can never encode alike, nor
//! can two splits of the same bytes.

use aws_lc_rs::hkdf;

use crate::error::CryptoError;
use crate::key::{KEY_LEN, Key};

/// Most bytes of label and parts one derivation takes, length prefixes included.
const MAX_INFO: usize = 256;

/// HKDF-SHA-256 (RFC 5869): extract with `salt`, expand with the
/// concatenation of `info` into `out`. Fails if `out` is longer than 8,160 bytes.
pub fn hkdf_sha256(
    ikm: &[u8],
    salt: &[u8],
    info: &[&[u8]],
    out: &mut [u8],
) -> Result<(), CryptoError> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    Ok(prk.expand(info, Len(out.len()))?.fill(out)?)
}

/// The key of one SST: HKDF(DEK, "sst" ‖ sst_id).
pub fn sst_key(dek: &Key, sst_id: u128) -> Key {
    dek.derive(b"sst", &[&sst_id.to_be_bytes()])
}

/// Log entries whose segments of one database share a key.
pub const LOG_RUN: u64 = 1024;

/// The key of the log entries of one run, `index / LOG_RUN`: HKDF(DEK, "log" ‖ group ‖ term ‖
/// run). It seals one segment an entry, so at most `LOG_RUN` nonces are drawn under it.
pub fn log_key(dek: &Key, group_id: u64, term: u64, index: u64) -> Key {
    dek.derive(
        b"log",
        &[
            &group_id.to_be_bytes(),
            &term.to_be_bytes(),
            &(index / LOG_RUN).to_be_bytes(),
        ],
    )
}

impl Key {
    /// A key derived from this one for `label` and `parts`. Deterministic, and
    /// changing any input changes the result. Panics if label and parts,
    /// with a 4-byte prefix each, pass 256 bytes: derivation inputs are ids,
    /// not data.
    pub fn derive(&self, label: &[u8], parts: &[&[u8]]) -> Key {
        let mut info = [0u8; MAX_INFO];
        let mut n = 0;
        for piece in std::iter::once(label).chain(parts.iter().copied()) {
            let end = n + 4 + piece.len();
            assert!(end <= MAX_INFO, "derivation inputs over {MAX_INFO} bytes");
            info[n..n + 4].copy_from_slice(&(piece.len() as u32).to_be_bytes());
            info[n + 4..end].copy_from_slice(piece);
            n = end;
        }
        let mut out = [0u8; KEY_LEN];
        hkdf_sha256(self.expose_secret(), &[], &[&info[..n]], &mut out)
            .expect("a 32-byte HKDF output is always in range");
        let key = Key::from_bytes(out);
        zeroize::Zeroize::zeroize(&mut out);
        key
    }
}

/// An HKDF output length.
struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}
