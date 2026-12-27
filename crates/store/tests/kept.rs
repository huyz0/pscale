//! What is kept with a transaction.

mod common;

use std::sync::{Arc, Mutex};

use common::{Disk, begin, key, open, run};
use pscale_store::{Ended, Kept, Store};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode::Update;

/// Notes what it is told.
struct Told(Arc<Mutex<Vec<bool>>>, Store);

impl Kept for Told {
    fn over(&self, rolled_back: bool) {
        self.0.lock().unwrap().push(rolled_back);
        // Its locks are free by now.
        let t = begin(&self.1, ReadCommitted);
        let a = key("a");
        let mut lock = std::pin::pin!(t.try_lock_object(&a, Update));
        assert_eq!(common::poll_pinned(lock.as_mut()), Some(Ok(true)));
    }
}

/// AC-803.
#[test]
fn each_that_is_kept_hears() {
    run(async {
        let s = open(&Disk::default());
        let told = [(); 2].map(|()| Arc::<Mutex<Vec<_>>>::default());
        for ends in [false, true] {
            let t = begin(&s, ReadCommitted);
            for told in &told {
                t.keep(Box::new(Told(Arc::clone(told), s.clone())));
            }
            t.write(&key("a"), Some(b"1")).unwrap();
            match ends {
                true => assert_eq!(t.commit().await, Ok(Ended::Committed)),
                false => t.rollback(),
            }
            for told in &told {
                assert_eq!(std::mem::take(&mut *told.lock().unwrap()), [!ends]);
            }
        }
    });
}

/// AC-803.
#[test]
fn what_is_kept_hears_once_how_it_ended() {
    run(async {
        let s = open(&Disk::default());
        let told = Arc::<Mutex<Vec<_>>>::default();
        let with = async || {
            let t = begin(&s, ReadCommitted);
            t.lock_object(&key("a"), Update).await.unwrap();
            t.write(&key("a"), Some(b"1")).unwrap();
            t.keep(Box::new(Told(Arc::clone(&told), s.clone())));
            t
        };
        let heard = || std::mem::take(&mut *told.lock().unwrap());

        let t = with().await;
        t.rollback();
        assert_eq!(heard(), [true]);
        t.rollback();
        drop(t);
        assert!(heard().is_empty());

        drop(with().await);
        assert_eq!(heard(), [true]);

        // Not only once whoever has it lets go of it.
        let t = with().await;
        assert_eq!(t.commit().await, Ok(Ended::Committed));
        assert_eq!(heard(), [false]);
        t.rollback();
        drop(t);
        assert!(heard().is_empty());
    });
}
