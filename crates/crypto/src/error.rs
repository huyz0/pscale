//! The one error every operation returns: it says that an operation failed,
//! never why in a way that leaks key or plaintext bytes.

use std::fmt;

/// A cryptographic operation failed: a tag did not verify, an output length
/// was out of range, or the module refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CryptoError;

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cryptographic operation failed")
    }
}

impl std::error::Error for CryptoError {}

impl From<aws_lc_rs::error::Unspecified> for CryptoError {
    fn from(_: aws_lc_rs::error::Unspecified) -> Self {
        CryptoError
    }
}
