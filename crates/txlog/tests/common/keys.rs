//! Seeded keys and ciphers for tests: a DEK per database, nonces from a seeded stream, and a
//! log of every seal to check that no (key, nonce) pair seals two plaintexts.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use pscale_crypto::SeededRandom;
use pscale_crypto::{Aead, CryptoError, Key, Nonce, SeededAead, TAG_LEN, sha256};
use pscale_sim::Entropy;
use pscale_txlog::Ciphers;

/// Every seal of a run: (key digest, nonce) to the digest of what it sealed.
pub type SealLog = Rc<RefCell<BTreeMap<([u8; 32], [u8; 12]), [u8; 32]>>>;

/// DEKs by database, ciphers with seeded nonces, and the shared seal log.
pub struct TestCiphers {
    pub deks: BTreeMap<u64, Key>,
    /// Databases whose key was revoked; a key merely absent from `deks` is unknown.
    pub revoked: std::collections::BTreeSet<u64>,
    pub rng: Entropy,
    /// Ciphers built.
    pub built: usize,
    pub log: SealLog,
}

fn dek(db: u64) -> Key {
    let mut k = [0u8; 32];
    k[..8].copy_from_slice(&db.to_be_bytes());
    Key::from_bytes(k)
}

impl TestCiphers {
    /// Keys for databases `dbs`, derived from `seed`.
    pub fn new(seed: u64, dbs: impl IntoIterator<Item = u64>, log: SealLog) -> Self {
        let deks = dbs.into_iter().map(|db| (db, dek(db))).collect();
        Self {
            deks,
            revoked: Default::default(),
            rng: Entropy::new(seed),
            built: 0,
            log,
        }
    }

    /// Revokes `db`'s key: its DEK is gone for good.
    pub fn revoke(&mut self, db: u64) {
        self.deks.remove(&db);
        self.revoked.insert(db);
    }

    /// Takes that back.
    #[allow(dead_code)]
    pub fn restore(&mut self, db: u64) {
        self.deks.insert(db, dek(db));
        self.revoked.remove(&db);
    }
}

/// A seeded cipher that records every seal in the run's log.
pub struct Logged {
    inner: SeededAead,
    key: [u8; 32],
    log: SealLog,
}

impl Aead for Logged {
    fn seal(&mut self, aad: &[u8], buf: &mut [u8]) -> Result<(Nonce, [u8; TAG_LEN]), CryptoError> {
        let plain = sha256(buf);
        let (nonce, tag) = self.inner.seal(aad, buf)?;
        let prev = self
            .log
            .borrow_mut()
            .insert((self.key, *nonce.as_bytes()), plain);
        assert!(
            prev.is_none_or(|p| p == plain),
            "a (key, nonce) pair sealed two plaintexts"
        );
        Ok((nonce, tag))
    }

    fn open<'a>(
        &self,
        nonce: Nonce,
        aad: &[u8],
        sealed: &'a mut [u8],
    ) -> Result<&'a mut [u8], CryptoError> {
        self.inner.open(nonce, aad, sealed)
    }
}

impl Ciphers for TestCiphers {
    type Aead = Logged;

    fn dek(&self, db: u64) -> Option<Key> {
        self.deks.get(&db).cloned()
    }

    fn revoked(&self, db: u64) -> bool {
        self.revoked.contains(&db)
    }

    fn aead(&mut self, key: &Key) -> Logged {
        self.built += 1;
        Logged {
            inner: SeededAead::new(key, SeededRandom::new(self.rng.fork())),
            key: sha256(key.expose_secret()),
            log: self.log.clone(),
        }
    }
}
