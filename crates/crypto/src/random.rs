//! Security randomness: `module::ModuleRandom` (the module's DRBG) in
//! production, a seeded stream in simulation so a run is reproducible from its
//! seed (OQ-39, OQ-42 rule 4).

#[cfg(any(test, feature = "sim"))]
use pscale_sim::Entropy;

use crate::error::CryptoError;

/// A source of random bytes for keys, ids, salts and secrets.
pub trait SecureRandom {
    /// Fills `buf` with random bytes.
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError>;
}

/// A seeded stream for simulation. Not secure: only a `sim` or test build has
/// it, and `scripts/check-rust.py` refuses the `sim` feature in a normal
/// dependency.
#[cfg(any(test, feature = "sim"))]
pub struct SeededRandom(Entropy);

#[cfg(any(test, feature = "sim"))]
impl SeededRandom {
    /// A stream drawn from `entropy`.
    pub fn new(entropy: Entropy) -> Self {
        Self(entropy)
    }
}

#[cfg(any(test, feature = "sim"))]
impl SecureRandom for SeededRandom {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.0.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }
}
