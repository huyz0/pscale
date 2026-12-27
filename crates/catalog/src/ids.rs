//! The ids that a database gives its tables, indexes and whatever else has one (decision OQ-122).
//!
//! Each is given out once, but those that only a transaction which rolled back ever had: with them, a migration that
//! failed and is run again makes the same ids as one that did not, and its definitions are those that other databases have.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_store::Kept;
use pscale_txn::TxnId;

/// The first id that is not one: the upper half is left to numbers made of them, as those of the rules of views are.
const END: u32 = 1 << 31;

struct State {
    next: u32,
    /// The first that no transaction that may have committed ever had.
    free: u32,
    /// The transactions that have some and are not over, each with the last that it took.
    under_way: BTreeMap<TxnId, u32>,
}

/// Those of one database.
#[derive(Clone)]
pub(crate) struct Ids(Arc<Mutex<State>>);

/// What a transaction took, as long as it lasts.
struct Taken {
    from: Ids,
    by: TxnId,
}

impl Ids {
    /// The next one is `next`.
    pub(crate) fn new(next: u32) -> Ids {
        Ids(Arc::new(Mutex::new(State {
            next,
            free: next,
            under_way: BTreeMap::new(),
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One that nobody comes to give back, if there is one.
    pub(crate) fn take(&self) -> Option<u32> {
        let s = &mut *self.state();
        let id = s.next;
        (id < END).then(|| {
            s.next += 1;
            s.free = s.next;
            id
        })
    }

    /// One for the transaction `by`, which keeps what comes with its first.
    pub(crate) fn take_for(&self, by: TxnId) -> Option<(u32, Option<Box<dyn Kept>>)> {
        let s = &mut *self.state();
        let id = s.next;
        if id >= END {
            return None;
        }
        s.next += 1;
        let first = s.under_way.insert(by, id).is_none();
        let taken = || -> Box<dyn Kept> {
            Box::new(Taken {
                from: self.clone(),
                by,
            })
        };
        Some((id, first.then(taken)))
    }

    /// Nothing got `id`, which `by` took. It is the next again if none was taken since.
    pub(crate) fn give_back(&self, id: u32, by: TxnId) {
        let s = &mut *self.state();
        if s.next != id + 1 {
            return;
        }
        s.next = id;
        s.free = s.free.min(id);
        if let Some(last) = s.under_way.get_mut(&by) {
            *last = id - 1;
        }
    }

    /// `by` is over. Ids are given out again only once no other transaction has some: what was taken last may be
    /// from one that goes on.
    fn over(&self, by: TxnId, rolled_back: bool) {
        let s = &mut *self.state();
        let Some(last) = s.under_way.remove(&by) else {
            return;
        };
        if !rolled_back {
            s.free = s.free.max(last + 1);
        }
        if s.under_way.is_empty() {
            s.next = s.free;
        }
    }
}

impl Kept for Taken {
    fn over(&self, rolled_back: bool) {
        self.from.over(self.by, rolled_back);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Txn(TxnId, Option<Box<dyn Kept>>);

    impl Txn {
        fn take(&mut self, ids: &Ids) -> u32 {
            let (id, kept) = ids.take_for(self.0).unwrap();
            assert_eq!(kept.is_some(), self.1.is_none(), "it comes with the first");
            self.1 = kept.or(self.1.take());
            id
        }

        fn roll_back(self) {
            self.1.unwrap().over(true);
        }

        fn commit(self) {
            self.1.unwrap().over(false);
        }
    }

    /// AC-803.
    #[test]
    fn what_was_rolled_back_is_given_out_again_once_nobody_has_some() {
        let ids = Ids::new(10);
        let [mut a, mut b, mut c] = [1, 2, 3].map(|n| Txn(n, None));
        assert_eq!((a.take(&ids), a.take(&ids), b.take(&ids)), (10, 11, 12));
        a.roll_back();
        assert_eq!((c.take(&ids), b.take(&ids)), (13, 14));
        c.roll_back();
        b.roll_back();

        // One that may have committed keeps all up to its last.
        let [mut a, mut b, mut c] = [4, 5, 6].map(|n| Txn(n, None));
        assert_eq!((a.take(&ids), b.take(&ids), c.take(&ids)), (10, 11, 12));
        b.commit();
        c.roll_back();
        a.roll_back();
        let mut a = Txn(7, None);
        assert_eq!(a.take(&ids), 12);
        a.roll_back();
        assert_eq!(ids.take(), Some(12));
        assert_eq!(ids.take(), Some(13));
    }

    #[test]
    fn what_nothing_got_is_the_next_again() {
        let ids = Ids::new(10);
        let [mut a, mut b] = [1, 2].map(|n| Txn(n, None));
        let id = a.take(&ids);
        ids.give_back(id, a.0);
        assert_eq!(a.take(&ids), 10);
        let id = a.take(&ids);
        ids.give_back(id, a.0);
        a.commit();
        assert_eq!(b.take(&ids), 11);
        // Another was taken since.
        assert_eq!(b.take(&ids), 12);
        ids.give_back(11, b.0);
        assert_eq!(b.take(&ids), 13);
        b.commit();
        let id = ids.take().unwrap();
        ids.give_back(id, 3);
        assert_eq!(ids.take(), Some(14));
    }

    #[test]
    fn there_is_an_end() {
        let ids = Ids::new(END - 2);
        assert_eq!(ids.take(), Some(END - 2));
        assert_eq!(ids.take_for(1).unwrap().0, END - 1);
        assert!(ids.take_for(1).is_none() && ids.take().is_none());
    }
}
