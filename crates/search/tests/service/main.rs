//! The service over a real store: what an index finds is what a transaction sees.

mod builds;
#[path = "../../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../../store/tests/common/mod.rs"]
mod common;
mod handed;
#[path = "../index/rows.rs"]
#[allow(dead_code)]
mod rows;
mod trouble;
mod world;

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::run;
use pscale_search::{IndexError, Refused, State};
use world::{World, index, paged, settings};

/// An index made over rows that are there serves once it is built, follows every commit, and is
/// there again after a restart.
#[test]
fn an_index_is_built_and_follows() {
    run(async {
        let mut w = World::new(1);
        for _ in 0..20 {
            w.write(20, 300, true).await;
            w.maintain().await;
        }
        assert!(w.set().await.is_none());
        w.wants(&BTreeMap::from([(1, 1)]));
        let why = w.check(1).await;
        assert!(matches!(why, Err(IndexError::Refused(Refused::Building))));
        w.settle().await;
        assert_eq!(
            w.set().await.unwrap().get(index(1)).unwrap().state,
            State::Ready
        );
        w.check(1).await.unwrap();
        for i in 0..60 {
            w.write(5, 300, i % 3 > 0).await;
            w.check(1).await.unwrap();
            if i % 4 == 0 {
                w.maintain().await;
                w.check(1).await.unwrap();
            }
        }
        for _ in 0..3 {
            w.restart();
            w.check(1).await.unwrap();
            w.write(30, 300, true).await;
            w.maintain().await;
            w.check(1).await.unwrap();
        }
    });
}

/// Whatever happens between: rollbacks, folds, merges, indexes that come, change and go, restarts, long
/// pauses. A search finds just the rows, or is refused, and is not for long.
fn anything(seed: u64) {
    run(async {
        let mut w = World::with(seed, if seed % 3 == 1 { paged() } else { settings() });
        // Version of each index there is to be.
        let mut wanted = BTreeMap::from([(1, 1)]);
        w.wants(&wanted);
        let mut served = 0;
        for _ in 0..150 {
            match w.rng.next(40) {
                0..15 => {
                    let n = 1 + w.rng.next(12);
                    let keep = !w.rng.one_in(5);
                    w.write(n, 200, keep).await;
                }
                15..20 => w.maintain().await,
                20..25 => w.maintain_and_write().await,
                25..28 => {
                    let secs = w.rng.next(100);
                    w.cell.clock.jump(Duration::from_secs(secs));
                    w.maintain().await;
                }
                28 => w.restart(),
                29 => {
                    let id = 1 + w.rng.next(4);
                    if wanted.remove(&id).is_none() {
                        wanted.insert(id, 1);
                    }
                    w.wants(&wanted);
                }
                30 => {
                    let id = 1 + w.rng.next(4);
                    wanted.entry(id).and_modify(|v| *v += 1);
                    w.wants(&wanted);
                }
                _ => {
                    let id = 1 + w.rng.next(4);
                    match w.check(id).await {
                        Ok(()) => served += 1,
                        Err(IndexError::Refused(_)) => {}
                        Err(e) => panic!("seed {seed}: {e}"),
                    }
                }
            }
        }
        // As the next statement would.
        w.wants(&wanted);
        w.settle().await;
        for &id in wanted.keys() {
            w.check(id)
                .await
                .unwrap_or_else(|e| panic!("seed {seed}, index {id}: {e}"));
            served += 1;
        }
        let set = w.set().await;
        let there = set.map_or(vec![], |s| s.indexes().keys().map(|k| k.1).collect());
        assert_eq!(
            there,
            wanted.keys().copied().collect::<Vec<_>>(),
            "seed {seed}"
        );
        assert!(served > 0 || wanted.is_empty());
    });
}

/// A quarter of the histories: the quarters run side by side.
fn whatever_happens(quarter: u64) {
    let seeds: u64 = std::env::var("SEEDS").map_or(20, |s| s.parse().unwrap());
    for seed in (quarter..seeds).step_by(4) {
        anything(seed);
    }
}

#[test]
fn whatever_happens_a_search_finds_the_rows_first() {
    whatever_happens(0);
}

#[test]
fn whatever_happens_a_search_finds_the_rows_second() {
    whatever_happens(1);
}

#[test]
fn whatever_happens_a_search_finds_the_rows_third() {
    whatever_happens(2);
}

#[test]
fn whatever_happens_a_search_finds_the_rows_fourth() {
    whatever_happens(3);
}

async fn built(settings: pscale_search::service::Settings) -> World {
    let mut w = World::with(3, settings);
    w.write(100, 200, true).await;
    w.maintain().await;
    w.wants(&BTreeMap::from([(1, 1)]));
    w.settle().await;
    w.check(1).await.unwrap();
    w
}

/// AC-53: folds of what is none of the index's cost it nothing, and it stays usable.
#[test]
fn an_index_without_commits_takes_part_in_no_fold() {
    run(async {
        let mut w = built(settings()).await;
        w.restart();
        // Nor is the index opened for one.
        let all = 1 << 40;
        w.lost.store(all, Ordering::Relaxed);
        w.fold_others().await;
        assert_eq!(w.lost.swap(0, Ordering::Relaxed), all);
        w.check(1).await.unwrap();
        for _ in 0..3 {
            let before = w.set().await.unwrap();
            let [_, puts, ..] = w.cell.served();
            w.fold_others().await;
            let after = w.set().await.unwrap();
            assert!(after.position() > before.position());
            let segments = |s: &pscale_search::IndexSet| s.get(index(1)).unwrap().segments.clone();
            assert_eq!(segments(&after), segments(&before));
            // The file and the manifest that names it; compactions as many.
            assert!(w.cell.served()[1] - puts <= 4);
            w.check(1).await.unwrap();
        }
    });
}

/// Whoever leads next commits above the snapshot of a build, however far behind its clock is, and wherever
/// the last leader stopped.
#[test]
fn no_commit_comes_below_the_snapshot_of_a_build() {
    let mut building = 0;
    for writes in 0..10 {
        run(async {
            let mut w = World::new(3);
            w.write(50, 200, true).await;
            w.maintain().await;
            w.cell.clock.jump(Duration::from_secs(1_000));
            w.wants(&BTreeMap::from([(1, 1)]));
            w.hangs.store(writes, Ordering::Relaxed);
            {
                let store = w.store.clone();
                let mut work = std::pin::pin!(store.maintain());
                let _ = futures_util::poll!(&mut work);
            }
            w.hangs.store(u64::MAX, Ordering::Relaxed);
            w.cell.clock = common::Steps::default();
            w.restart();
            w.write(5, 200, true).await;
            let Some(set) = w.set().await else { return };
            let index = set.get(index(1)).unwrap();
            building += u64::from(index.state == State::Building);
            let txn = common::begin(&w.store, pscale_txn::Isolation::ReadCommitted);
            assert!(
                txn.view().unwrap().ts().as_u64() > index.built_from,
                "{writes} writes"
            );
        });
    }
    assert!(building > 0, "it never stopped in time");
}
