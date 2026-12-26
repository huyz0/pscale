//! Parts that have not yet read all that their sessions told them: they may still have locks that nobody wants
//! any more, of a transaction that ended or that went back to a savepoint. What waits for a lock gets it soon.
//! What passes a row that another has asks here first, or it would pass one that its own session let go of.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use tokio::sync::Notify;

use super::Pipe;

/// The parts that a node serves, by a number.
#[derive(Default)]
pub(crate) struct Parts {
    all: Mutex<(u64, BTreeMap<u64, One>)>,
    /// One has read all or is over.
    moved: Arc<Notify>,
}

struct One {
    db: u64,
    reads: Arc<dyn Reads>,
}

/// How far a part has read.
trait Reads: Send + Sync {
    /// How often it had read all.
    fn rests(&self) -> u64;
    /// Whether there is something that it has not read, or not done yet.
    fn is_behind(&self) -> bool;
}

/// The pipe of a part, which says how far it has read.
pub(crate) struct Heard<P> {
    pub(crate) pipe: P,
    /// It does what it read.
    acts: AtomicBool,
    rests: AtomicU64,
    moved: Arc<Notify>,
}

/// Dropped, the part is over.
pub(crate) struct Listed<'a> {
    parts: &'a Parts,
    n: u64,
}

impl<P: Pipe> Heard<P> {
    /// [`Pipe::recv`]. The part has done all that it read before.
    pub(crate) async fn recv(&self) -> Option<Bytes> {
        let mut next = self.pipe.recv();
        std::future::poll_fn(|cx| {
            // Before it is taken: who looks between the two sees either.
            self.acts.store(true, SeqCst);
            let r = next.as_mut().poll(cx);
            if r.is_pending() {
                self.acts.store(false, SeqCst);
                self.rests.fetch_add(1, SeqCst);
                self.moved.notify_waiters();
            }
            r
        })
        .await
    }
}

impl<P: Pipe> Reads for Heard<P> {
    fn rests(&self) -> u64 {
        self.rests.load(SeqCst)
    }

    fn is_behind(&self) -> bool {
        self.pipe.has_news() || self.acts.load(SeqCst)
    }
}

impl Parts {
    fn all(&self) -> MutexGuard<'_, (u64, BTreeMap<u64, One>)> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes a part of `db`, served over `pipe`.
    pub(crate) fn list<P: Pipe + 'static>(&self, db: u64, pipe: P) -> (Arc<Heard<P>>, Listed<'_>) {
        let heard = Arc::new(Heard {
            pipe,
            acts: AtomicBool::new(true),
            rests: AtomicU64::new(0),
            moved: Arc::clone(&self.moved),
        });
        let mut all = self.all();
        all.0 += 1;
        let n = all.0;
        let reads = Arc::clone(&heard) as Arc<dyn Reads>;
        all.1.insert(n, One { db, reads });
        (heard, Listed { parts: self, n })
    }
}

impl Listed<'_> {
    /// Waits until the other parts of the same database have done what they were told up to now, or are over;
    /// false if they had. It is never long: one that waits for a lock reads on meanwhile.
    pub(crate) async fn others_caught_up(&self) -> bool {
        let behind: Vec<(u64, u64)> = {
            let all = self.parts.all();
            let db = all.1.get(&self.n).map(|p| p.db);
            let others = all
                .1
                .iter()
                .filter(|(n, p)| **n != self.n && Some(p.db) == db);
            // The rests first: one that comes after them had read all that was there.
            let behind = others.map(|(n, p)| (*n, p.reads.rests(), p.reads.is_behind()));
            behind.filter(|b| b.2).map(|b| (b.0, b.1)).collect()
        };
        for &(n, rests) in &behind {
            loop {
                let mut moved = std::pin::pin!(self.parts.moved.notified());
                // From here on nothing is missed.
                moved.as_mut().enable();
                let now = self.parts.all().1.get(&n).map(|p| p.reads.rests());
                if now != Some(rests) {
                    break;
                }
                moved.await;
            }
        }
        !behind.is_empty()
    }
}

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        let one = self.parts.all().1.remove(&self.n);
        // The pipe may tell others that it goes: not under the lock.
        drop(one);
        self.parts.moved.notify_waiters();
    }
}
