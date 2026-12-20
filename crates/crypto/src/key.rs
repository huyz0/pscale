//! A 256-bit secret key that never prints and is zeroed on drop.

use std::fmt;

use zeroize::Zeroize;

/// Bytes in a `Key`.
pub const KEY_LEN: usize = 32;

/// A 256-bit secret: a database data key, or a key derived from one.
#[derive(Clone)]
pub struct Key([u8; KEY_LEN]);

impl Key {
    /// Takes ownership of raw key bytes, for a key unwrapped from the key store.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// The raw bytes, for wrapping the key again. Never log or print them.
    pub fn expose_secret(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Compared in constant time, so equality never leaks how many bytes match.
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        aws_lc_rs::constant_time::verify_slices_are_equal(&self.0, &other.0).is_ok()
    }
}

impl Eq for Key {}
