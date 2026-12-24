//! One worker that does for many what each asked for.

use std::sync::atomic::{
    AtomicU64,
    Ordering::{AcqRel, Acquire, Release},
};

/// Those who asked since nobody was at work, whoever works now among them.
#[derive(Debug, Default)]
pub(super) struct Latest(AtomicU64);

/// The one at work. Dropped before it is done, also by a panic, it lets the next one work.
pub(super) struct Worker<'a> {
    all: &'a Latest,
    /// How many had asked when this round began.
    asked: u64,
}

impl Latest {
    /// None if another is at work, who begins a round after this call.
    pub(super) fn ask(&self) -> Option<Worker<'_>> {
        let first = self.0.fetch_add(1, AcqRel) == 0;
        // Not made for the others: dropped, it would end the first one's work.
        first.then(|| Worker {
            all: self,
            asked: 1,
        })
    }
}

impl<'a> Worker<'a> {
    /// A round is done: the worker for another if somebody asked since it began.
    pub(super) fn done(mut self) -> Option<Worker<'a>> {
        let end = self.all.0.compare_exchange(self.asked, 0, AcqRel, Acquire);
        match end {
            Ok(_) => {
                // The next one may have begun already.
                std::mem::forget(self);
                None
            }
            Err(asked) => {
                self.asked = asked;
                Some(self)
            }
        }
    }
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.all.0.store(0, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_works_for_all_who_ask_and_once_more_after_the_last() {
        let all = Latest::default();
        let first = all.ask().unwrap();
        for _ in 0..3 {
            assert!(all.ask().is_none());
        }
        let again = first.done().unwrap();
        assert!(all.ask().is_none());
        let last = again.done().unwrap();
        assert!(last.done().is_none());
        // The next one works by itself, and one that is gone keeps nobody from it.
        for _ in 0..2 {
            let gone = all.ask().unwrap();
            assert!(all.ask().is_none());
            drop(gone);
        }
        assert!(all.ask().unwrap().done().is_none());
    }
}
