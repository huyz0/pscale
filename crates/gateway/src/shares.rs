//! What each database may take of this node, whether its sessions run here or only fragments that other nodes send.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use pscale_exec::memory::{Pool, Share};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How many fragments make a chunk at a time, of all databases. Each has a thread as long as it does.
const AT_ONCE: usize = 256;
/// And how many of one database: others find a place, whatever that one asks.
const OF_ONE: usize = 16;

/// Those of the databases that something here goes on for.
pub(crate) struct Shares {
    memory: Arc<Pool>,
    room: Arc<Semaphore>,
    of: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    all: BTreeMap<u64, Weak<Own>>,
    /// Those that are over are looked for once there are twice as many as after the last time.
    kept: usize,
}

/// What one database has.
pub(crate) struct Own {
    /// Its part of the memory for all queries.
    pub(crate) memory: Arc<Share>,
    room: Arc<Semaphore>,
}

impl Shares {
    pub(crate) fn new(memory: usize) -> Shares {
        Shares {
            memory: Pool::new(memory),
            room: Arc::new(Semaphore::new(AT_ONCE)),
            of: Mutex::default(),
        }
    }

    /// What database `db` has, the same for all who ask while one of them keeps it.
    pub(crate) fn of(&self, db: u64) -> Arc<Own> {
        let mut of = self.of.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(own) = of.all.get(&db).and_then(Weak::upgrade) {
            return own;
        }
        if of.all.len() > 2 * of.kept {
            of.all.retain(|_, own| own.strong_count() > 0);
            of.kept = of.all.len();
        }
        let own = Arc::new(Own {
            memory: self.memory.share(),
            room: Arc::new(Semaphore::new(OF_ONE)),
        });
        of.all.insert(db, Arc::downgrade(&own));
        own
    }

    /// Waits until a fragment of the database that has `own` may make a chunk, which it may as long as it keeps
    /// what this gives. Who waits for its own database's turn is in no other's way.
    pub(crate) async fn place(&self, own: &Own) -> [Option<OwnedSemaphorePermit>; 2] {
        let one = async |of: &Arc<Semaphore>| Arc::clone(of).acquire_owned().await.ok();
        // Nobody closes them.
        [one(&own.room).await, one(&self.room).await]
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    fn now<F: Future>(f: F) -> Option<F::Output> {
        match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(r) => Some(r),
            Poll::Pending => None,
        }
    }

    #[test]
    fn a_database_that_asks_for_all_places_leaves_some() {
        let shares = Shares::new(1 << 20);
        let (one, other) = (shares.of(1), shares.of(2));
        let taken: Vec<_> = (0..OF_ONE).map(|_| now(shares.place(&one))).collect();
        assert!(taken.iter().all(Option::is_some));
        assert!(now(shares.place(&one)).is_none());
        assert!(now(shares.place(&other)).is_some());
        drop(taken);
        assert!(now(shares.place(&one)).is_some());
        // All together have so many.
        let many: Vec<_> = (0..=AT_ONCE as u64).map(|db| shares.of(db)).collect();
        let taken: Vec<_> = many.iter().map(|own| now(shares.place(own))).collect();
        assert_eq!(taken.iter().flatten().count(), AT_ONCE);
    }

    #[test]
    fn who_asks_for_a_database_has_what_others_have() {
        let shares = Shares::new(1 << 20);
        let first = shares.of(1);
        assert!(Arc::ptr_eq(&first, &shares.of(1)));
        assert!(!Arc::ptr_eq(&first, &shares.of(2)));
        // Those that are over are forgotten, and no other.
        for db in 10..1_000 {
            shares.of(db);
        }
        assert!(shares.of.lock().unwrap().all.len() < 10);
        assert!(Arc::ptr_eq(&first, &shares.of(1)));
    }
}
