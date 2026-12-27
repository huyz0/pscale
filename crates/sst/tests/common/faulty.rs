//! A keyring in whose hands memory is not to be trusted: bits of what it seals and opens change.
#![allow(dead_code)]

use pscale_sst::crypt::{Cipher, Keyring, MAC_LEN, NONCE_LEN, SectionKind, TAG_LEN};
use pscale_sst::error::Result;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

/// One section on its way: about to be sealed, or just opened.
pub struct Moment<'a> {
    pub sst: u128,
    pub opened: bool,
    pub kind: SectionKind,
    pub plain: &'a [u8],
}

/// Which bit of a section flips, if one does.
type Flip = dyn FnMut(&Moment<'_>) -> Option<usize> + Send;

/// One flip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// In the `nth` section sealed.
    Seal { nth: usize, bit: usize },
    /// In the `nth` section opened of the file `of`; a bit past its end is counted on from its start.
    Open { of: u128, nth: usize, bit: usize },
}

struct Shared {
    flip: Mutex<Box<Flip>>,
    flips: AtomicU32,
    sealed: Mutex<Vec<(SectionKind, usize)>>,
    opened: Mutex<Vec<u128>>,
}

/// The keys it was made with, but for its flips.
pub struct Faulty {
    keys: Arc<dyn Keyring>,
    shared: Arc<Shared>,
}

impl Faulty {
    /// Flips what `flip` says, as often as it does.
    pub fn new(
        keys: Arc<dyn Keyring>,
        flip: impl FnMut(&Moment<'_>) -> Option<usize> + Send + 'static,
    ) -> Self {
        let shared = Shared {
            flip: Mutex::new(Box::new(flip)),
            flips: AtomicU32::new(0),
            sealed: Mutex::default(),
            opened: Mutex::default(),
        };
        Faulty {
            keys,
            shared: Arc::new(shared),
        }
    }

    /// Flips one bit once, or none.
    pub fn once(keys: Arc<dyn Keyring>, mut fault: Option<Fault>) -> Self {
        Self::new(keys, move |m| {
            let (nth, bit) = match fault.as_mut()? {
                Fault::Seal { nth, bit } if !m.opened => (nth, *bit),
                Fault::Open { of, nth, bit } if m.opened && *of == m.sst => (nth, *bit),
                _ => return None,
            };
            if *nth > 0 {
                *nth -= 1;
                return None;
            }
            fault = None;
            Some(bit)
        })
    }

    /// How many bits flipped.
    pub fn flips(&self) -> u32 {
        self.shared.flips.load(Relaxed)
    }

    /// The kind and the length of all that was sealed, in order.
    pub fn sealed(&self) -> Vec<(SectionKind, usize)> {
        let sealed = self.shared.sealed.lock();
        sealed.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// How many sections of the file `of` were opened.
    pub fn opened(&self, of: u128) -> usize {
        let opened = self.shared.opened.lock();
        let opened = opened.unwrap_or_else(PoisonError::into_inner);
        opened.iter().filter(|&&sst| sst == of).count()
    }
}

/// What kind of section the associated data is of.
fn kind(aad: &[u8]) -> SectionKind {
    use SectionKind::{Block, Database, Filter, Index, Search};
    let all = [Block, Index, Filter, Database, Search];
    *all.iter().find(|&&k| k as u8 == aad[36]).expect("a kind")
}

struct FaultyCipher {
    inner: Arc<dyn Cipher>,
    sst: u128,
    shared: Arc<Shared>,
}

impl FaultyCipher {
    fn touch(&self, opened: bool, aad: &[u8], buf: &mut [u8]) {
        let flip = self.shared.flip.lock();
        let mut flip = flip.unwrap_or_else(PoisonError::into_inner);
        let m = Moment {
            sst: self.sst,
            opened,
            kind: kind(aad),
            plain: &*buf,
        };
        if let Some(bit) = flip(&m) {
            buf[bit / 8 % buf.len()] ^= 1 << (bit % 8);
            self.shared.flips.fetch_add(1, Relaxed);
        }
    }
}

impl Cipher for FaultyCipher {
    fn seal(&self, aad: &[u8], buf: &mut [u8]) -> Result<([u8; NONCE_LEN], [u8; TAG_LEN])> {
        let sealed = self.shared.sealed.lock();
        sealed
            .unwrap_or_else(PoisonError::into_inner)
            .push((kind(aad), buf.len()));
        self.touch(false, aad, buf);
        self.inner.seal(aad, buf)
    }

    fn open(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &mut [u8]) -> Result<usize> {
        let n = self.inner.open(nonce, aad, sealed)?;
        let opened = self.shared.opened.lock();
        let mut opened = opened.unwrap_or_else(PoisonError::into_inner);
        opened.push(self.sst);
        drop(opened);
        self.touch(true, aad, &mut sealed[..n]);
        Ok(n)
    }
}

impl Keyring for Faulty {
    fn current_version(&self, db_id: u64) -> Result<u32> {
        self.keys.current_version(db_id)
    }

    fn sst_cipher(&self, db_id: u64, key_version: u32, sst: u128) -> Result<Arc<dyn Cipher>> {
        let inner = self.keys.sst_cipher(db_id, key_version, sst)?;
        let shared = Arc::clone(&self.shared);
        Ok(Arc::new(FaultyCipher { inner, sst, shared }))
    }

    fn range_cipher(&self, db_id: u64, key_version: u32) -> Result<Arc<dyn Cipher>> {
        self.keys.range_cipher(db_id, key_version)
    }

    fn directory_mac(&self, sst_id: u128, payload: &[u8]) -> Result<[u8; MAC_LEN]> {
        self.keys.directory_mac(sst_id, payload)
    }
}
