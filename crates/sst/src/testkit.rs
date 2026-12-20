// A keyring for tests: real AES-256-GCM from `pscale-crypto`, with nonces from a seeded stream
// so a test's bytes repeat. Included by the crate's unit tests (`crate::testkit`) and by the
// integration tests (`tests/common`), each with `sst` naming this crate.

use pscale_crypto::{Aead as _, Key, MacKey, Nonce, SeededAead, SeededRandom, sst_key};
use sst::crypt::{Cipher, Keyring, MAC_LEN, NONCE_LEN, TAG_LEN};
use sst::error::{Error, Result};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// A test cipher: AES-256-GCM, nonces from a seeded stream.
pub struct TestCipher(Mutex<SeededAead>);

impl Cipher for TestCipher {
    fn seal(&self, aad: &[u8], buf: &mut [u8]) -> Result<([u8; NONCE_LEN], [u8; TAG_LEN])> {
        let (n, t) = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .seal(aad, buf)
            .map_err(|_| Error::Crypto)?;
        Ok((*n.as_bytes(), t))
    }

    fn open(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &mut [u8]) -> Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .open(Nonce::from_bytes(*nonce), aad, sealed)
            .map(|p| p.len())
            .map_err(|_| Error::Crypto)
    }
}

/// Every database's DEK derived from a fixed root; any database can be revoked.
pub struct TestKeys {
    root: Key,
    revoked: Mutex<BTreeSet<u64>>,
    seed: Mutex<u64>,
}

impl Default for TestKeys {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl TestKeys {
    /// A keyring with no database revoked.
    pub fn new() -> Self {
        TestKeys {
            root: Key::from_bytes([7u8; 32]),
            revoked: Mutex::new(BTreeSet::new()),
            seed: Mutex::new(1),
        }
    }

    /// A keyring whose nonce stream starts at `seed`: two keyrings with different seeds never
    /// draw the same nonce.
    pub fn with_seed(seed: u64) -> Self {
        let k = Self::new();
        *k.seed.lock().unwrap_or_else(|p| p.into_inner()) = seed << 32;
        k
    }

    /// From now on `db_id`'s key is unavailable.
    pub fn revoke(&self, db_id: u64) {
        self.revoked.lock().unwrap_or_else(|p| p.into_inner()).insert(db_id);
    }

    /// `db_id`'s key is available again.
    pub fn grant(&self, db_id: u64) {
        self.revoked.lock().unwrap_or_else(|p| p.into_inner()).remove(&db_id);
    }

    fn dek(&self, db_id: u64, version: u32) -> Result<Key> {
        if self.revoked.lock().unwrap_or_else(|p| p.into_inner()).contains(&db_id) {
            return Err(Error::Revoked(db_id));
        }
        Ok(self.root.derive(b"dek", &[&db_id.to_be_bytes(), &version.to_be_bytes()]))
    }

    fn cipher(&self, key: &Key) -> Arc<dyn Cipher> {
        let mut s = self.seed.lock().unwrap_or_else(|p| p.into_inner());
        *s += 1;
        let rng = SeededRandom::new(pscale_sim::Entropy::new(*s));
        Arc::new(TestCipher(Mutex::new(SeededAead::new(key, rng))))
    }
}

impl Keyring for TestKeys {
    fn current_version(&self, db_id: u64) -> Result<u32> {
        self.dek(db_id, 1).map(|_| 1)
    }

    fn sst_cipher(&self, db_id: u64, key_version: u32, sst_id: u128) -> Result<Arc<dyn Cipher>> {
        let dek = self.dek(db_id, key_version)?;
        Ok(self.cipher(&sst_key(&dek, sst_id)))
    }

    fn range_cipher(&self, db_id: u64, key_version: u32) -> Result<Arc<dyn Cipher>> {
        let dek = self.dek(db_id, key_version)?;
        Ok(self.cipher(&dek.derive(b"range", &[])))
    }

    fn directory_mac(&self, sst_id: u128, payload: &[u8]) -> Result<[u8; MAC_LEN]> {
        let k = self.root.derive(b"sst-dir", &[&sst_id.to_be_bytes()]);
        let mut out = [0u8; MAC_LEN];
        out.copy_from_slice(&MacKey::new(&k).sign(payload)[..MAC_LEN]);
        Ok(out)
    }
}
