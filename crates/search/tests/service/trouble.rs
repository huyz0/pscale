//! What the service does when something is short, slow, refused or broken.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pscale_search::{IndexError, Refused, State};

use crate::built;
use crate::common::run;
use crate::world::{BAD, BUCKET, LENIENT, OTHERS, PANIC, World, index, paged, row_key, settings};

/// AC-55: folds go on without packs. An index that is open serves all the while, and gives the set what
/// it lacks as soon as the store takes it; one that is not is built anew.
#[test]
fn refused_packs_are_made_up_for() {
    run(async {
        for open in [true, false] {
            let mut w = built(settings()).await;
            let before = w.set().await.unwrap().get(index(1)).unwrap().build;
            w.refuses.store(true, Ordering::Relaxed);
            w.write(60, 200, true).await;
            for _ in 0..3 {
                w.cell.clock.jump(Duration::from_secs(20));
                let _ = w.store.maintain().await;
            }
            assert!(w.set().await.unwrap().get(index(1)).unwrap().behind);
            if !open {
                w.restart();
                let why = w.check(1).await;
                assert!(matches!(why, Err(IndexError::Refused(Refused::Behind))));
            }
            for _ in 0..5 {
                w.write(60, 200, true).await;
                w.cell.clock.jump(Duration::from_secs(100));
                let _ = w.store.maintain().await;
                if open {
                    w.check(1).await.unwrap();
                }
            }
            w.refuses.store(false, Ordering::Relaxed);
            for _ in 0..4 {
                w.cell.clock.jump(Duration::from_secs(4000));
                w.maintain().await;
            }
            let set = w.set().await.unwrap();
            let now = set.get(index(1)).unwrap();
            assert!(!now.behind && now.state == State::Ready, "{now:?}");
            assert_eq!(
                now.build == before,
                open,
                "built anew only if it was closed"
            );
            w.check(1).await.unwrap();
            w.restart();
            w.check(1).await.unwrap();
        }
    });
}

/// AC-51: an index that nobody reads for long lets go of what waits for it, and is opened again.
#[test]
fn a_full_tap_is_no_loss() {
    run(async {
        let small = pscale_search::service::Settings {
            tap: 200,
            ..settings()
        };
        let mut w = built(small).await;
        for i in 0..20 {
            w.write(30, 200, true).await;
            if i % 3 == 0 {
                w.maintain().await;
            }
            w.check(1).await.unwrap();
        }
        w.settle().await;
        let set = w.set().await.unwrap();
        assert!(!set.get(index(1)).unwrap().behind);
    });
}

/// An index that nobody searches is closed after a while, not before.
#[test]
fn an_idle_index_is_closed() {
    run(async {
        let mut w = built(settings()).await;
        assert_eq!(w.service.open(), 1);
        for _ in 0..10 {
            w.cell.clock.jump(Duration::from_secs(50));
            w.maintain().await;
            w.check(1).await.unwrap();
        }
        assert_eq!(w.service.open(), 1);
        for open in [1, 1, 0] {
            w.cell.clock.jump(Duration::from_secs(35));
            w.maintain().await;
            assert_eq!(w.service.open(), open);
        }
        w.check(1).await.unwrap();
    });
}

/// Rows that are none of the index's, and ones that it cannot read: the first are not in it, the
/// second leave it unusable until they are gone, and nothing else.
#[test]
fn rows_an_index_has_no_use_for() {
    run(async {
        let mut w = built(settings()).await;
        for i in 0..200 {
            w.put(&row_key(OTHERS + i), Some(&i.to_be_bytes())).await;
        }
        w.settle().await;
        w.check(1).await.unwrap();
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        w.settle().await;
        w.check(2).await.unwrap();

        w.put(&row_key(OTHERS), Some(BAD)).await;
        assert!(matches!(w.check(1).await, Err(IndexError::Rows(_))));
        for _ in 0..5 {
            w.fold().await;
            w.settle().await;
            w.maintain().await;
        }
        assert!(w.check(1).await.is_err());
        w.put(&row_key(OTHERS), None).await;
        for _ in 0..4 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        w.check(1).await.unwrap();
        w.check(2).await.unwrap();
    });
}

/// Reads that fail are tried again, a few times; then the search has the store's error, and the next
/// one starts over.
#[test]
fn a_store_that_fails_is_asked_again() {
    run(async {
        for settings in [settings(), paged()] {
            let mut w = built(settings).await;
            for (lost, served) in [(1, true), (1000, false), (0, true)] {
                w.restart();
                w.lost.store(lost, Ordering::Relaxed);
                match w.check(1).await {
                    Ok(()) => assert!(served),
                    Err(IndexError::Storage(_)) => assert!(!served),
                    Err(e) => panic!("{e}"),
                }
                assert!(
                    lost == 0 || w.lost.load(Ordering::Relaxed) < lost,
                    "none was read"
                );
            }
        }
    });
}

/// A database whose key is revoked has no index, open or not, until the key is back.
#[test]
fn a_revoked_key_closes_the_indexes() {
    run(async {
        let mut w = built(settings()).await;
        for restart in [false, true] {
            if restart {
                w.restart();
            }
            w.cell.keys.revoke(index(1).0);
            for cache in &w.cell.caches {
                cache.revoke(index(1).0);
            }
            let of = w.service.reader(&w.store, BUCKET, index(1)).await;
            assert!(of.is_err());
            w.cell.keys.grant(index(1).0);
            w.settle().await;
            w.check(1).await.unwrap();
        }
    });
}

/// Whatever memory there is, an index is right or says that it has too little; and a build with
/// room for few rows writes more segments.
#[test]
fn little_memory_never_makes_a_wrong_answer() {
    run(async {
        let mut served = Vec::new();
        for memory in (12..=22).map(|n| 1 << n) {
            let few = pscale_search::service::Settings {
                memory,
                build: 1 << 20,
                ..settings()
            };
            let mut w = World::with(5, few);
            w.write(200, 400, true).await;
            w.maintain().await;
            w.wants(&BTreeMap::from([(1, 1)]));
            w.settle().await;
            served.push(match w.check(1).await {
                Ok(()) => true,
                Err(IndexError::Memory | IndexError::Refused(_)) => false,
                Err(e) => panic!("with {memory} bytes: {e}"),
            });
            w.maintain().await;
        }
        assert!(served.is_sorted() && !served[0] && served[10], "{served:?}");
    });
}

/// AC-55: a reader that panics at a row leaves no index that lacks it and says nothing.
#[test]
fn a_panic_at_a_row_is_no_wrong_answer() {
    run(async {
        for fold in [false, true] {
            let mut w = built(settings()).await;
            w.put(&row_key(OTHERS), Some(PANIC)).await;
            // Lost with it, if anything is: these came in the same piece.
            w.write(20, 200, true).await;
            if fold {
                w.maintain().await;
            }
            for _ in 0..2 {
                let of = w.service.reader(&w.store, BUCKET, index(1)).await;
                assert!(matches!(
                    of,
                    Err(IndexError::Panicked | IndexError::Refused(_))
                ));
            }
            w.put(&row_key(OTHERS), None).await;
            for _ in 0..4 {
                w.cell.clock.jump(Duration::from_secs(4000));
                w.maintain().await;
            }
            w.check(1).await.unwrap();
        }
    });
}

/// A table of many times the memory is indexed: a turn of the build ends while there is room to write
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

/// Looking after open indexes that takes longer than until it is due again keeps nothing else waiting.
#[test]
fn slow_upkeep_leaves_time_for_other_work() {
    run(async {
        // With a clock that runs so fast it is not to count as idle.
        let idle = Duration::from_secs(1 << 30);
        let mut w = built(pscale_search::service::Settings { idle, ..settings() }).await;
        *w.catalog.1.lock().unwrap() = Some(w.cell.clock.clone());
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        for _ in 0..12 {
            w.maintain_and_write().await;
        }
        *w.catalog.1.lock().unwrap() = None;
        let set = w.set().await.unwrap();
        assert_eq!(set.get(index(2)).unwrap().state, State::Ready);
        w.check(1).await.unwrap();
        w.check(2).await.unwrap();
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

/// A node that leads no more has nothing open, and opens it again should it lead once more.
#[test]
fn a_node_that_leads_no_more_closes_its_indexes() {
    run(async {
        let mut w = built(settings()).await;
        let held = w.service.reader(&w.store, BUCKET, index(1)).await.unwrap();
        w.service.indexes(BUCKET).rest();
        assert_eq!(w.service.open(), 0);
        drop(held);
        w.write(10, 200, true).await;
        w.check(1).await.unwrap();
        assert_eq!(w.service.open(), 1);
    });
}

/// A merge that there would never be memory for is not tried at each fold: those cost what they do where
/// nothing is to be merged.
#[test]
fn a_merge_that_cannot_fit_is_not_begun() {
    let after = |fanout, memory| {
        run(async move {
            let never = pscale_search::service::Settings {
                fanout: 60,
                ..settings()
            };
            let mut w = built(never).await;
            for _ in 0..4 {
                w.fold().await;
            }
            (w.settings.memory, w.settings.fanout) = (memory, fanout);
            w.restart();
            for _ in 0..6 {
                w.fold_others().await;
                w.cell.clock.jump(Duration::from_secs(500));
                w.maintain().await;
            }
            let set = w.set().await.unwrap();
            (
                w.cell.served()[1],
                set.get(index(1)).unwrap().segments.len(),
            )
        })
    };
    // By the bytes of the files alone it would fit.
    let few = 9 << 19;
    assert_eq!(after(3, few), after(60, few));
    assert!(after(3, 16 << 20).1 < after(60, few).1);
}

/// A merge that failed waits for the next commit: a database that nobody uses makes no request for it.
#[test]
fn a_failed_merge_wakes_no_idle_database() {
    run(async {
        let many = pscale_search::service::Settings {
            fanout: 60,
            ..settings()
        };
        let mut w = built(many).await;
        for _ in 0..4 {
            w.fold().await;
        }
        w.settings.fanout = 3;
        w.restart();
        w.lost.store(1 << 40, Ordering::Relaxed);
        w.maintain().await;
        w.settle().await;
        let lost = w.lost.load(Ordering::Relaxed);
        let set = w.set().await.unwrap();
        let many = set.get(index(1)).unwrap().segments.len();
        assert!(lost < 1 << 40, "none of {many} segments was read to merge");
        // Old files are deleted once more, and work is looked at with that.
        w.cell.clock.jump(Duration::from_secs(4000));
        w.maintain().await;
        let (lost, served) = (w.lost.load(Ordering::Relaxed), w.cell.served());
        for _ in 0..5 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        assert_eq!(w.lost.load(Ordering::Relaxed), lost);
        assert_eq!(w.cell.served(), served);
        assert_eq!(w.service.indexes(BUCKET).next(), None);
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
