//! Builds that take turns, fail, or have little to go on.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pscale_search::{IndexError, Refused, State};

use crate::built;
use crate::common::run;
use crate::world::{BAD, BUCKET, LENIENT, OTHERS, World, index, row_key, settings};

/// what it has.
#[test]
fn a_build_makes_do_with_the_memory_there_is() {
    run(async {
        let few = pscale_search::service::Settings {
            memory: 6 << 20,
            build: 256 << 20,
            ..settings()
        };
        let mut w = World::with(5, few);
        for _ in 0..30 {
            w.write(300, 6_000, true).await;
        }
        w.maintain().await;
        w.wants(&BTreeMap::from([(1, 1)]));
        w.settle().await;
        let set = w.set().await.unwrap();
        let index = set.get(index(1)).unwrap();
        assert!(
            index.state == State::Ready && index.segments.len() > 1,
            "{index:?}"
        );
        w.check(1).await.unwrap();
    });
}

/// An index that lacks more folds in the set than one can take is built anew, and others do not wait for it.
#[test]
fn an_index_too_far_behind_is_built_anew() {
    run(async {
        let mut w = built(settings()).await;
        let before = w.set().await.unwrap().get(index(1)).unwrap().build;
        w.refuses.store(true, Ordering::Relaxed);
        for round in 0..90 {
            w.write(60, 200, true).await;
            w.cell.clock.jump(Duration::from_secs(1));
            let _ = w.store.maintain().await;
            match w.check(1).await {
                Ok(()) => {}
                Err(IndexError::Refused(Refused::Behind | Refused::Building)) => {
                    assert!(round > 30, "{round}");
                }
                Err(e) => panic!("{e}"),
            }
        }
        w.refuses.store(false, Ordering::Relaxed);
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        for _ in 0..6 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        let set = w.set().await.unwrap();
        for id in [1, 2] {
            let now = set.get(index(id)).unwrap();
            assert!(now.state == State::Ready && !now.behind, "{id}: {now:?}");
            w.check(id).await.unwrap();
        }
        assert_ne!(set.get(index(1)).unwrap().build, before);
    });
}

/// What failed for one definition of an index is tried at once for the next.
#[test]
fn a_corrected_definition_does_not_wait() {
    run(async {
        let mut w = World::new(9);
        w.write(50, 200, true).await;
        w.put(&row_key(OTHERS), Some(BAD)).await;
        w.wants(&BTreeMap::from([(1, 1)]));
        for _ in 0..12 {
            w.cell.clock.jump(Duration::from_secs(2000));
            w.maintain().await;
        }
        assert!(w.check(1).await.is_err());
        w.wants(&BTreeMap::from([(1, LENIENT)]));
        w.settle().await;
        w.check(1).await.unwrap();
    });
}

/// A build that fails after some turns waits before it is begun anew, longer each time.
#[test]
fn a_build_that_fails_late_is_not_begun_at_once() {
    run(async {
        let mut w = World::new(12);
        for _ in 0..10 {
            w.write(500, 20_000, true).await;
        }
        w.put(&row_key(OTHERS), Some(BAD)).await;
        w.maintain().await;
        w.wants(&BTreeMap::from([(1, 1)]));
        let mut builds = Vec::new();
        for _ in 0..8 {
            for _ in 0..10 {
                w.maintain().await;
            }
            let set = w.set().await.unwrap();
            let index = set.get(index(1)).unwrap();
            assert!(!index.built.is_empty(), "it fails at its first turn");
            builds.push(index.build);
            w.cell.clock.jump(Duration::from_secs(40));
        }
        assert_eq!(builds[0], 1, "it began again and again: {builds:?}");
        // After 40 seconds, 120 and 240 or so.
        assert!((3..=5).contains(&builds[7]), "{builds:?}");
        // Once it serves, nothing is left that wakes the database.
        w.put(&row_key(OTHERS), None).await;
        for _ in 0..6 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        w.check(1).await.unwrap();
        for _ in 0..3 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        assert_eq!(w.service.indexes(BUCKET).next(), None);
    });
}

/// Builds go on side by side: a small one does not wait for the end of a large one.
#[test]
fn builds_take_turns() {
    run(async {
        let mut w = World::new(13);
        for _ in 0..10 {
            w.write(500, 20_000, true).await;
        }
        w.maintain().await;
        w.wants(&BTreeMap::from([(1, 1), (2, 1), (3, 1)]));
        // Each turn writes a pack and a manifest.
        w.hangs.store(14, Ordering::Relaxed);
        {
            let store = w.store.clone();
            let mut work = std::pin::pin!(store.maintain());
            assert!(futures_util::poll!(&mut work).is_pending());
        }
        w.hangs.store(u64::MAX, Ordering::Relaxed);
        w.restart();
        let set = w.set().await.unwrap();
        let built = [1, 2, 3].map(|i| set.get(index(i)).unwrap().built.len());
        let (least, most) = (built.iter().min().unwrap(), built.iter().max().unwrap());
        assert!(*least > 0 && most - least <= 1, "{built:?}");
        // The next leader ends them, without a commit to wake it.
        w.settle().await;
        for i in 1..=3 {
            w.check(i).await.unwrap();
        }
    });
}

/// Rows that are none of the index's take a build its time too: other work comes in between.
#[test]
fn a_build_over_rows_of_no_index_takes_turns() {
    run(async {
        let mut w = built(settings()).await;
        let mut turns = [0; 2];
        for (i, n) in [100u64, 12_000].into_iter().enumerate() {
            let txn = crate::common::begin(&w.store, pscale_txn::Isolation::ReadCommitted);
            for n in 0..n {
                txn.write(&row_key(OTHERS + n), Some(b"")).unwrap();
            }
            txn.commit().await.unwrap();
            w.settle().await;
            let before = w.asked.load(Ordering::Relaxed);
            w.wants(&BTreeMap::from([(1, 1), (2 + i as u64, 1)]));
            w.settle().await;
            w.check(2 + i as u64).await.unwrap();
            turns[i] = w.asked.load(Ordering::Relaxed) - before;
        }
        assert!(turns[1] > turns[0] + 5, "{turns:?}");
    });
}
