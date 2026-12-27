//! What reads of a bucket's files do in vain, for the merges that would have saved it (decision OQ-95): a
//! merge starts once it reaches what the merge costs. In nanoseconds of a core.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// To look for a key in one more file, or to begin a scan of it.
pub const LOOK: u64 = 160;
/// To pass an entry that is no row.
pub const DEAD: u64 = 40;

/// Of so many lookups of one key one is counted, for all of them: the count is written to memory that all
/// threads share. A prime, so that lookups that come by turns are all counted.
const SAMPLE: u32 = 17;

/// The counters of one bucket, which outlive its views.
#[derive(Debug, Default)]
pub struct Waste {
    /// Looks in more than one of the new files.
    new: AtomicU64,
    /// Looks in more than one of all files.
    all: AtomicU64,
    /// Dead entries passed that a merge up to the horizon last looked at drops, and others.
    dead: AtomicU64,
    held: AtomicU64,
    limits: Limits,
}

/// What reads and the store ask for each time, and seldom changes: away from what they write.
#[derive(Debug, Default)]
#[repr(align(128))]
struct Limits {
    horizon: AtomicU64,
    /// The sum from which on somebody is to look whether a merge is due.
    due: AtomicU64,
    /// What that is at first.
    least: u64,
}

/// What was wasted since the last merge that saves it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wasted {
    /// What a merge of all new files into one would have saved.
    pub new: u64,
    /// What one of all files would have.
    pub whole: u64,
}

/// How far a merge went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// New files became one.
    New,
    /// They went into the run.
    IntoRun,
    /// All files became one run, without what was dead.
    Whole,
}

impl Waste {
    /// Nobody needs to look before `due` was wasted.
    pub fn new(due: u64) -> Self {
        Self {
            limits: Limits {
                due: due.into(),
                least: due,
                ..Limits::default()
            },
            ..Self::default()
        }
    }

    fn sum(&self) -> u64 {
        let all = self.all.load(Relaxed);
        all.saturating_add(self.dead.load(Relaxed))
            .saturating_add(self.held.load(Relaxed))
    }

    /// Whether somebody is to look at it.
    pub fn is_due(&self) -> bool {
        self.sum() >= self.limits.due.load(Relaxed)
    }

    /// Looks at it: what a merge up to `horizon` would have saved, where the files' newest version is
    /// `newest`.
    pub fn look(&self, horizon: u64, newest: u64) -> Wasted {
        self.limits.horizon.store(horizon, Relaxed);
        if newest <= horizon {
            self.dead.fetch_add(self.held.swap(0, Relaxed), Relaxed);
        }
        let all = self.all.load(Relaxed);
        Wasted {
            new: self.new.load(Relaxed),
            whole: all.saturating_add(self.dead.load(Relaxed)),
        }
    }

    /// Nobody needs to look again before `more` was wasted from now on.
    pub fn wait_for(&self, more: u64) {
        self.limits
            .due
            .store(self.sum().saturating_add(more), Relaxed);
    }

    /// Forgets all of it: another leader may have merged the files meanwhile.
    pub fn forget(&self) {
        self.merged(Reach::Whole);
        self.limits.due.store(self.limits.least, Relaxed);
    }

    /// A merge is done: what it saves from now on is counted anew.
    pub fn merged(&self, how: Reach) {
        self.new.store(0, Relaxed);
        if how != Reach::New {
            self.all.store(0, Relaxed);
        }
        if how == Reach::Whole {
            self.dead.store(0, Relaxed);
            self.held.store(0, Relaxed);
        }
    }

    /// Reads looked `new` times in new files and `all` times in any, where one look each would do after a
    /// merge.
    pub(crate) fn looked(&self, new: u64, all: u64) {
        add(&self.new, new * LOOK);
        add(&self.all, all * LOOK);
    }

    /// The same for the lookup of one key.
    #[inline]
    pub(crate) fn looked_once(&self, new: u64, all: u64) {
        thread_local!(static LEFT: Cell<u32> = const { Cell::new(0) });
        if all > 0 {
            let n = LEFT.get();
            LEFT.set(n.wrapping_add(1));
            if n.is_multiple_of(SAMPLE) {
                self.looked(new * u64::from(SAMPLE), all * u64::from(SAMPLE));
            }
        }
    }

    /// Scans passed `n` dead entries that versions up to `ts` hide, or are.
    pub(crate) fn passed(&self, n: u64, ts: u64) {
        if n == 0 {
            return;
        }
        let droppable = ts <= self.limits.horizon.load(Relaxed);
        add(if droppable { &self.dead } else { &self.held }, n * DEAD);
    }
}

fn add(to: &AtomicU64, n: u64) {
    if n > 0 {
        to.fetch_add(n, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_merge_starts_the_count_of_what_it_saves_anew() {
        let w = Waste::new(1_000);
        assert!(!w.is_due());
        w.looked(2, 3);
        w.passed(10, 0);
        let some = |new, whole| Wasted { new, whole };
        assert_eq!(w.look(5, 5), some(2 * LOOK, 3 * LOOK + 10 * DEAD));
        w.merged(Reach::New);
        assert_eq!(w.look(5, 5), some(0, 3 * LOOK + 10 * DEAD));
        w.looked(1, 1);
        w.merged(Reach::IntoRun);
        assert_eq!(w.look(5, 5), some(0, 10 * DEAD));
        w.passed(1, 6);
        w.merged(Reach::Whole);
        assert_eq!(w.look(9, 9), some(0, 0));
    }

    #[test]
    fn what_a_snapshot_holds_counts_once_a_merge_may_drop_it() {
        let w = Waste::new(0);
        assert_eq!(w.look(5, 9), Wasted::default());
        w.passed(3, 5);
        w.passed(4, 6);
        assert_eq!(w.look(5, 9).whole, 3 * DEAD);
        assert_eq!(w.look(8, 9).whole, 3 * DEAD);
        assert_eq!(w.look(9, 9).whole, 7 * DEAD);
    }

    #[test]
    fn it_is_looked_at_again_only_after_more_waste() {
        let w = Waste::new(LOOK);
        w.looked(0, 1);
        assert!(w.is_due());
        w.wait_for(DEAD * 2);
        assert!(!w.is_due());
        w.passed(1, 9);
        assert!(!w.is_due());
        w.passed(1, 9);
        assert!(w.is_due());
        w.forget();
        assert!(!w.is_due());
        assert_eq!(w.look(9, 9), Wasted::default());
        w.looked(0, 1);
        assert!(w.is_due(), "as at first");
    }

    #[test]
    fn lookups_of_one_key_are_counted_by_a_sample() {
        let w = Waste::new(0);
        for _ in 0..SAMPLE * 10 {
            w.looked_once(1, 2);
            w.looked_once(0, 0);
        }
        let n = u64::from(SAMPLE) * 10 * LOOK;
        assert_eq!(
            w.look(0, 0),
            Wasted {
                new: n,
                whole: 2 * n
            }
        );
    }
}
