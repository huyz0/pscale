//! What all connections of one peer hold together: a bound on what a peer may use here is on the
//! peer, however many connections it has.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Bytes are counted together in steps of so many, so that small frames that come and go touch no
/// memory which the peer's other connections use: each may hold as much uncounted.
const STEP: usize = 64 << 10;

/// Of all connections that one peer opened, or of all that were opened to it.
#[derive(Debug, Default)]
pub(crate) struct Together {
    channels: AtomicUsize,
    /// In steps.
    inbox: AtomicUsize,
}

/// One connection's part of it, given back with the connection.
#[derive(Debug, Default)]
pub(crate) struct Held {
    all: Arc<Together>,
    channels: usize,
    /// Bytes that came in and nobody took.
    inbox: usize,
}

impl Held {
    pub fn new(all: Arc<Together>) -> Self {
        Self {
            all,
            ..Self::default()
        }
    }

    /// One more channel, unless there are `most` already.
    pub fn open(&mut self, most: usize) -> bool {
        let free = self.all.channels.fetch_add(1, Relaxed) < most;
        if free {
            self.channels += 1;
        } else {
            self.all.channels.fetch_sub(1, Relaxed);
        }
        free
    }

    pub fn close(&mut self) {
        self.channels -= 1;
        self.all.channels.fetch_sub(1, Relaxed);
    }

    /// `bytes` came in: whether all is within `most` still.
    pub fn take(&mut self, bytes: usize, most: usize) -> bool {
        let before = self.inbox / STEP;
        self.inbox += bytes;
        let more = self.inbox / STEP - before;
        let all = match more {
            0 => self.all.inbox.load(Relaxed),
            _ => self.all.inbox.fetch_add(more, Relaxed) + more,
        };
        // This connection's own to the byte.
        all * STEP + self.inbox % STEP <= most
    }

    /// `bytes` of them are gone.
    pub fn give(&mut self, bytes: usize) {
        let before = self.inbox / STEP;
        self.inbox -= bytes;
        let less = before - self.inbox / STEP;
        if less > 0 {
            self.all.inbox.fetch_sub(less, Relaxed);
        }
    }

    #[cfg(test)]
    pub fn inbox(&self) -> usize {
        self.inbox
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.give(self.inbox);
        self.all.channels.fetch_sub(self.channels, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_of_one_peer_have_one_bound() {
        let all = Arc::<Together>::default();
        let [mut a, mut b] = [0, 1].map(|_| Held::new(Arc::clone(&all)));
        assert!(a.open(2) && b.open(2));
        assert!(!a.open(2) && !b.open(2));
        a.close();
        assert!(b.open(2) && !a.open(2));
        let most = 4 * STEP;
        assert!(a.take(3 * STEP, most) && b.take(STEP, most));
        assert!(!b.take(1, most));
        b.give(1);
        a.give(1);
        assert!(b.take(STEP, most));
        assert!(!b.take(STEP, most));
        // What a connection held goes with it.
        drop(b);
        assert!(a.open(1) && a.take(STEP, most));
        drop(a);
        let left = (all.channels.load(Relaxed), all.inbox.load(Relaxed));
        assert_eq!(left, (0, 0));
    }
}
