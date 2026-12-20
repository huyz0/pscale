//! Security randomness: the module's DRBG in production, a seeded stream in
//! simulation so a run is reproducible from its seed (OQ-39, OQ-42 rule 4).
//! `ModuleRandom` is not re-exported: a caller names it, so the determinism
//! check refuses it outside the runtime edge.

use aws_lc_rs::rand::{self, SecureRandom as _};
use pscale_sim::Entropy;

use crate::error::CryptoError;

/// A source of random bytes for keys, ids, salts and secrets.
pub trait SecureRandom {
    /// Fills `buf` with random bytes.
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError>;
}

/// The module's DRBG: the production source.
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

/// A seeded stream for simulation. Not secure: never constructed outside a
/// test or a simulation.
pub struct SeededRandom(Entropy);

impl SeededRandom {
    /// A stream drawn from `entropy`.
    pub fn new(entropy: Entropy) -> Self {
        Self(entropy)
    }
}

impl SecureRandom for SeededRandom {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.0.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
