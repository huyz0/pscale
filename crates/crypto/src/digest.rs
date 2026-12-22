//! SHA-2, one shot, and SHA-256 streaming.

use aws_lc_rs::digest;

/// Bytes in a SHA-256 digest.
pub const SHA256_LEN: usize = 32;

/// The SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    finish(digest::digest(&digest::SHA256, data))
}

/// The SHA-224 digest of `data`.
pub fn sha224(data: &[u8]) -> [u8; 28] {
    finish(digest::digest(&digest::SHA224, data))
}

/// The SHA-384 digest of `data`.
pub fn sha384(data: &[u8]) -> [u8; 48] {
    finish(digest::digest(&digest::SHA384, data))
}

/// The SHA-512 digest of `data`.
pub fn sha512(data: &[u8]) -> [u8; 64] {
    finish(digest::digest(&digest::SHA512, data))
}

/// A streaming SHA-256, for a digest over bytes that arrive in parts (an SST
/// written block by block). Updates do not allocate.
#[derive(Clone)]
pub struct Sha256(digest::Context);

impl Sha256 {
    /// An empty digest state.
    pub fn new() -> Self {
        Self(digest::Context::new(&digest::SHA256))
    }

    /// Adds `data` to the digest.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// The digest of everything added.
    pub fn finish(self) -> [u8; SHA256_LEN] {
        finish(self.0.finish())
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

fn finish<const N: usize>(d: digest::Digest) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(d.as_ref());
    out
}
