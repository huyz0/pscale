//! The key source behind one type, so a store is not generic over it.

use pscale_crypto::{Aead, CryptoError, Key, Nonce, TAG_LEN};
use pscale_txlog::Ciphers;

/// A cipher of any kind. One call through it seals a whole window of commits.
pub struct BoxedAead(Box<dyn Aead + Send + Sync>);

impl BoxedAead {
    /// Wraps `aead`.
    pub fn new(aead: impl Aead + Send + Sync + 'static) -> Self {
        Self(Box::new(aead))
    }
}

impl Aead for BoxedAead {
    fn seal(&mut self, aad: &[u8], buf: &mut [u8]) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError> {
        self.0.seal(aad, buf)
    }

    fn open<'a>(
        &self,
        nonce: Nonce,
        aad: &[u8],
        sealed: &'a mut [u8],
    ) -> Result<&'a mut [u8], CryptoError> {
        self.0.open(nonce, aad, sealed)
    }
}

/// Where a store's data keys come from.
pub struct Keys(Box<dyn Ciphers<Aead = BoxedAead> + Send + Sync>);

impl Keys {
    /// Wraps `source`.
    pub fn new(source: impl Ciphers<Aead = BoxedAead> + Send + Sync + 'static) -> Self {
        Self(Box::new(source))
    }
}

impl Ciphers for Keys {
    type Aead = BoxedAead;

    fn dek(&self, db: u64) -> Option<Key> {
        self.0.dek(db)
    }

    fn revoked(&self, db: u64) -> bool {
        self.0.revoked(db)
    }

    fn aead(&mut self, key: &Key) -> BoxedAead {
        self.0.aead(key)
    }
}
