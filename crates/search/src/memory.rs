//! What a database's indexes may take of the node's memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pscale_blob::BlobError;
use pscale_cache::{Cache, Grant, PAGE, Reserved, Span};

struct Inner {
    limit: usize,
    used: AtomicUsize,
}

/// One database's budget. Clones share it. Bytes are held before they are allocated, and what
/// does not fit is refused with [`BlobError::PagesExhausted`]: `53200` to a client.
#[derive(Clone)]
pub struct Memory(Arc<Inner>);

impl Memory {
    /// A budget of `limit` bytes.
    pub fn new(limit: usize) -> Self {
        Memory(Arc::new(Inner {
            limit,
            used: AtomicUsize::new(0),
        }))
    }

    /// Bytes held now.
    pub fn used(&self) -> usize {
        self.0.used.load(Ordering::Relaxed)
    }

    /// Holds `bytes`.
    pub fn hold(&self, bytes: usize) -> Result<Held, BlobError> {
        let mut held = Held {
            memory: self.clone(),
            bytes: 0,
        };
        held.resize(bytes)?;
        Ok(held)
    }
}

/// Bytes held in a [`Memory`] until this is dropped.
pub struct Held {
    memory: Memory,
    bytes: usize,
}

impl Held {
    /// The bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Holds `bytes` from now on. Refused, it holds what it did.
    pub fn resize(&mut self, bytes: usize) -> Result<(), BlobError> {
        let Inner { limit, used } = &*self.memory.0;
        if let Some(more) = bytes.checked_sub(self.bytes) {
            let grown = |used: usize| used.checked_add(more).filter(|u| *u <= *limit);
            used.fetch_update(Ordering::Relaxed, Ordering::Relaxed, grown)
                .map_err(|_| BlobError::PagesExhausted)?;
        } else {
            used.fetch_sub(self.bytes - bytes, Ordering::Relaxed);
        }
        self.bytes = bytes;
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.memory.0.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// Where a database's index files are kept: locked memory, within its budget, until it is
/// revoked.
#[derive(Clone)]
pub struct Room {
    grant: Grant,
    memory: Memory,
}

impl Room {
    /// Room for `db` in the spans of `cache`, within `memory`.
    pub fn new(cache: &Cache, db: u64, memory: &Memory) -> Self {
        Room {
            grant: cache.grant(db),
            memory: memory.clone(),
        }
    }

    /// The database.
    pub fn db(&self) -> u64 {
        self.grant.db()
    }

    /// Its budget.
    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Fails once the database was revoked.
    pub fn check(&self) -> Result<(), BlobError> {
        self.grant.check()
    }

    /// Room for `bytes` of plaintext in locked memory that is no span.
    pub(crate) fn hold_locked(&self, bytes: usize) -> Result<Locked, BlobError> {
        Ok(Locked {
            held: self.memory.hold(bytes)?,
            reserved: self.grant.reserve(bytes)?,
        })
    }

    /// `len` zero bytes, which take whole pages.
    pub(crate) fn span(&self, len: usize) -> Result<Kept, BlobError> {
        let taken = len.checked_next_multiple_of(PAGE);
        let held = self.memory.hold(taken.ok_or(BlobError::PagesExhausted)?)?;
        let span = self.grant.span(len)?;
        Ok(Kept { span, _held: held })
    }
}

/// What locked memory that is no span takes: of the database's budget, and of the node's spans.
pub(crate) struct Locked {
    held: Held,
    reserved: Reserved,
}

impl Locked {
    /// Gives back all but `bytes`, if it has more.
    pub(crate) fn shrink(&mut self, bytes: usize) {
        self.reserved.shrink(bytes);
        // It only gets less, which does not fail.
        let _ = self.held.resize(self.reserved.bytes());
    }
}

/// A span, and its share of the budget.
pub(crate) struct Kept {
    pub(crate) span: Span,
    _held: Held,
}

impl AsRef<[u8]> for Kept {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.span.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_never_passes_the_limit() {
        let memory = Memory::new(100);
        let mut a = memory.hold(60).unwrap();
        let mut b = memory.hold(40).unwrap();
        assert!(memory.hold(1).is_err() && b.resize(41).is_err());
        assert_eq!((a.bytes(), b.bytes(), memory.used()), (60, 40, 100));
        a.resize(10).unwrap();
        b.resize(90).unwrap();
        assert!(b.resize(usize::MAX).is_err());
        assert_eq!(memory.used(), 100);
        drop(b);
        assert_eq!(memory.used(), 10);
        drop(a);
        assert_eq!(memory.used(), 0);
        assert!(memory.hold(0).is_ok());
    }
}
