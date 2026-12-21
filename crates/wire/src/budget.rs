//! The node-wide budget for message bodies larger than a connection's idle
//! buffer. A connection reserves a large message's length here before its
//! buffer grows, and returns it once the buffer shrinks back, so many
//! connections sending large messages at once cannot together exhaust the
//! process (the bounded-memory principle).

use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes the listener's connections may hold beyond their idle buffers, together.
#[derive(Debug)]
pub struct MemoryBudget {
    left: AtomicUsize,
}

impl MemoryBudget {
    /// A budget of `bytes`.
    pub fn new(bytes: usize) -> Self {
        Self {
            left: AtomicUsize::new(bytes),
        }
    }

    /// Bytes not reserved now.
    pub fn left(&self) -> usize {
        self.left.load(Ordering::Acquire)
    }

    /// Takes `bytes` if that many are left; false, taking nothing, if not.
    pub fn take(&self, bytes: usize) -> bool {
        self.left
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(bytes)
            })
            .is_ok()
    }

    /// Returns `bytes` taken earlier.
    pub fn give(&self, bytes: usize) {
        self.left.fetch_add(bytes, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_what_is_left_and_gets_it_back() {
        let b = MemoryBudget::new(10);
        assert!(b.take(4));
        assert!(!b.take(7));
        assert_eq!(b.left(), 6);
        assert!(b.take(6));
        assert!(!b.take(1));
        b.give(10);
        assert_eq!(b.left(), 10);
    }
}
