//! What only the inside shows of the work on files.

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use pscale_bucket::{Frozen, Manifest};
use pscale_clock::Timestamp;
use pscale_fold::indexes::{Job, Sealed, Turn};
use pscale_fold::{FoldError, Indexes, Round};
use pscale_txn::{BeginOptions, Isolation};

use crate::tests::{cell, common};
use crate::{Limits, Store};

async fn put(s: &Store, v: &[u8]) {
    let o = BeginOptions::new(Isolation::ReadCommitted);
    let t = s.begin(o, Limits::default()).unwrap();
    t.write(&common::key("k"), Some(v)).unwrap();
    t.commit().await.unwrap();
}

/// A store of the cell whose one row was folded and is all told.
async fn at_rest(cell: &mut cell::Cell) -> Store {
    let s = cell.open(cell::small());
    put(&s, b"v").await;
    cell.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
    assert_eq!(s.memory_bytes().unwrap(), 0, "records were logged");
    s
}

#[test]
fn a_record_whose_outcome_is_told_is_waited_for_no_more() {
    common::run(async {
        let s = at_rest(&mut cell::Cell::default()).await;
        assert!(s.lock().groups[0].sessions.is_empty());
    });
}

/// A compaction the log refused leaves no other trace: nothing is unfolded, claimed or retired.
#[test]
fn a_bucket_whose_last_round_failed_has_work() {
    common::run(async {
        let s = at_rest(&mut cell::Cell::default()).await;
        assert!(s.work_on(7).is_none());
        s.files().pace(7, |p| p.failures = 1);
        assert!(s.work_on(7).is_some());
    });
}

/// A bucket is counted as late once, stays so while its turns leave it with too many files, and no longer.
#[test]
fn late_buckets_are_counted_once() {
    common::run(async {
        for most in [0, 1] {
            // With no file at all it has as many as it may, or one less.
            let mut cell = cell::Cell::default();
            cell.fold.policy.l0_files_max = most;
            let s = cell.open(cell::small());
            put(&s, &[1; 2_000]).await;
            let turn = s.next_turn(&mut BTreeSet::new()).unwrap();
            let files = s.files();
            if most == 1 {
                files.pace(7, |p| p.late = true);
                files.late.store(1, Relaxed);
            }
            let next = Some(Timestamp::from_parts(5, 0));
            for _ in 0..2 {
                s.had_turn(&turn, &Ok(Round { next, more: false }));
                assert_eq!(files.late.load(Relaxed), 1 - most);
                assert_eq!(s.merges_are_late(), most == 0);
                let pace = files.pace(7, |p| *p);
                assert_eq!(pace.again, next);
                assert!(pace.busy, "until the turn is over");
            }
            drop(turn);
            assert!(!files.pace(7, |p| p.busy));
        }
    });
}

#[test]
fn a_bucket_that_fails_waits_twice_as_long_each_time() {
    common::run(async {
        let mut cell = cell::Cell::default();
        let s = cell.open(cell::small());
        put(&s, &[1; 2_000]).await;
        let turn = s.next_turn(&mut BTreeSet::new()).unwrap();
        for wait in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
            let now = s.all.clock.now();
            s.had_turn(&turn, &Err(FoldError::Log));
            let until = s.files().pace(7, |p| p.not_before);
            // The clock moves by a millisecond each time it is asked.
            let least = now + Duration::from_secs(wait);
            assert!(until > least && until < least + Duration::from_millis(9));
        }
        drop(turn);
        assert!(s.work_on(7).is_none());
        cell.clock.jump(Duration::from_secs(61));
        assert!(s.work_on(7).is_some());
    });
}

/// Indexes with nothing to do, and how often they were closed.
struct Idle(Arc<AtomicU64>);

impl Indexes for Idle {
    fn seal<'a>(
        &'a self,
        _: &'a Manifest,
        _: &'a Arc<Frozen>,
        _: u128,
    ) -> Pin<Box<dyn Future<Output = Sealed> + Send + 'a>> {
        unreachable!("the manifest has no set")
    }

    fn job(&self, _: Turn<'_>) -> Option<Box<dyn Job>> {
        None
    }

    fn rest(&self) {
        self.0.fetch_add(1, Relaxed);
    }

    fn next(&self) -> Option<Timestamp> {
        None
    }
}

#[test]
fn a_leader_does_not_close_its_indexes() {
    common::run(async {
        let rests = Arc::new(AtomicU64::new(0));
        let mut cell = cell::Cell::default();
        let given = rests.clone();
        cell.equip = Some(Arc::new(move |shared| {
            let given = given.clone();
            shared.indexes = Some(Arc::new(move |_| Arc::new(Idle(given.clone()))));
        }));
        let s = at_rest(&mut cell).await;
        s.maintain().await.unwrap();
        assert_eq!(rests.load(Relaxed), 0);
    });
}
