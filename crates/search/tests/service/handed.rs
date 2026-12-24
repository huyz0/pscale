//! Which indexes there are to be: what the set says, and what is handed over.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_search::{IndexError, State, Status};

use crate::built;
use crate::common::{key, run};
use crate::world::{BAD, BUCKET, OTHERS, UNREAD, World, index, row_key, settings};

async fn there(w: &World) -> Vec<u64> {
    let set = w.set().await;
    set.map_or(vec![], |s| s.indexes().keys().map(|k| k.1).collect())
}

/// AC-84: the higher version of a term counts, whichever comes first, and one of an earlier term says
/// nothing: not to a leader that knows its own, nor to one that has yet to look.
#[test]
fn only_the_newest_handover_of_the_term_counts() {
    run(async {
        for new_leader in [false, true] {
            let mut w = built(settings()).await;
            if new_leader {
                w.restart();
            }
            let (term, _) = w.store.in_this_term().unwrap();
            let of = |ids: &[u64]| ids.iter().map(|id| (*id, 1)).collect::<BTreeMap<_, _>>();
            w.hand_over(term - 1, 99, &of(&[]));
            w.settle().await;
            assert_eq!(there(&w).await, [1]);
            w.hand_over(term, 12, &of(&[1, 2]));
            w.hand_over(term, 11, &of(&[3]));
            w.hand_over(term - 1, 99, &of(&[]));
            w.settle().await;
            assert_eq!(there(&w).await, [1, 2]);
            w.hand_over(term, 13, &of(&[2]));
            w.settle().await;
            assert_eq!(there(&w).await, [2]);
            // One of a term to come waits for it.
            w.hand_over(term + 1, 1, &of(&[]));
            w.settle().await;
            assert_eq!(there(&w).await, [2]);
            // Which is asked for until then.
            let next = w.service.indexes(BUCKET).next();
            assert_eq!(next, Some(Timestamp::ZERO));
            w.check(2).await.unwrap();
        }
    });
}

/// AC-84: without a word from any catalog a new leader goes on with a build that another began, and
/// changes nothing else.
#[test]
fn a_new_leader_goes_on_from_the_set() {
    run(async {
        let mut w = built(settings()).await;
        for _ in 0..10 {
            w.write(500, 20_000, true).await;
        }
        w.maintain().await;
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        w.hangs.store(9, Ordering::Relaxed);
        {
            let store = w.store.clone();
            let mut work = std::pin::pin!(store.maintain());
            assert!(futures_util::poll!(&mut work).is_pending());
        }
        w.hangs.store(u64::MAX, Ordering::Relaxed);
        w.restart();
        let set = w.set().await.unwrap();
        assert_eq!(set.get(index(2)).unwrap().state, State::Building);
        assert_eq!(w.status(2).await, Status::Building);
        w.settle().await;
        assert_eq!(there(&w).await, [1, 2]);
        w.check(1).await.unwrap();
        w.check(2).await.unwrap();
        assert_eq!(w.status(2).await, Status::Ready);
    });
}

/// AC-94: each state shows while it holds.
#[test]
fn the_status_is_what_the_index_is_in() {
    run(async {
        let mut w = World::new(21);
        w.write(50, 200, true).await;
        // Before there is a file, a manifest or a set.
        assert_eq!(w.status(1).await, Status::Building);
        w.put(&row_key(OTHERS), Some(BAD)).await;
        w.wants(&BTreeMap::from([(1, 1)]));
        assert_eq!(w.status(1).await, Status::Building);
        w.maintain().await;
        assert_eq!(w.status(1).await, Status::Failed);
        w.put(&row_key(OTHERS), None).await;
        w.cell.clock.jump(Duration::from_secs(4000));
        w.settle().await;
        assert_eq!(w.status(1).await, Status::Ready);
        // It lacks a fold in the set, but not here as long as it is open.
        w.check(1).await.unwrap();
        w.refuses.store(true, Ordering::Relaxed);
        w.write(60, 200, true).await;
        for _ in 0..3 {
            w.cell.clock.jump(Duration::from_secs(20));
            let _ = w.store.maintain().await;
        }
        assert!(w.set().await.unwrap().get(index(1)).unwrap().behind);
        assert_eq!(w.status(1).await, Status::Ready);
        w.restart();
        assert_eq!(w.status(1).await, Status::Behind);
    });
}

/// AC-94: what searches are refused for is `behind`, also where a fold brought no seals and the set
/// says nothing of it yet.
#[test]
fn an_index_that_lacks_a_fold_is_behind_before_the_set_says_so() {
    run(async {
        let mut w = built(settings()).await;
        w.refuses.store(true, Ordering::Relaxed);
        let mut met = false;
        // The process ends after so many writes, one of which is the fold's.
        for writes in 0..12 {
            w.write(60, 200, true).await;
            // At the third try a fold goes without its pack.
            for _ in 0..2 {
                w.cell.clock.jump(Duration::from_secs(20));
                let _ = w.store.maintain().await;
            }
            w.cell.clock.jump(Duration::from_secs(20));
            w.hangs.store(writes, Ordering::Relaxed);
            {
                let store = w.store.clone();
                let mut work = std::pin::pin!(store.maintain());
                let _ = futures_util::poll!(&mut work);
            }
            w.hangs.store(u64::MAX, Ordering::Relaxed);
            w.restart();
            let files = w.store.files_at(&key("t")).await.unwrap().unwrap();
            let set = w.set().await.unwrap();
            let lacks = set.position() != files.manifest().freeze_index;
            let is = set.get(index(1)).unwrap();
            if lacks && is.state == State::Ready && !is.behind {
                met = true;
                assert_eq!(w.status(1).await, Status::Behind);
            }
        }
        assert!(met);
    });
}

/// A set that cannot be read is not looked at every second for what was handed over.
#[test]
fn a_set_that_cannot_be_read_is_tried_ever_later() {
    run(async {
        let mut w = built(settings()).await;
        w.misread = true;
        w.restart();
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        let before = w.asked.load(Ordering::Relaxed);
        for _ in 0..60 {
            w.cell.clock.jump(Duration::from_secs(1));
            w.maintain().await;
        }
        let asked = w.asked.load(Ordering::Relaxed) - before;
        assert!((2..15).contains(&asked), "{asked}");
        // Nor by a leader to whom nothing was handed over.
        w.restart();
        let before = w.asked.load(Ordering::Relaxed);
        for _ in 0..60 {
            w.write(1, 200, true).await;
            w.cell.clock.jump(Duration::from_secs(1));
            w.maintain().await;
        }
        let asked = w.asked.load(Ordering::Relaxed) - before;
        assert!((1..15).contains(&asked), "{asked}");
        // Nor is it written over.
        assert_eq!(there(&w).await, [1]);
        w.misread = false;
        w.restart();
        w.wants(&BTreeMap::from([(1, 1), (2, 1)]));
        w.settle().await;
        assert_eq!(there(&w).await, [1, 2]);
    });
}

/// AC-94: an index that the set has no room for writes nothing and wakes nobody, and is built once
/// another went.
#[test]
fn an_index_waits_for_room() {
    run(async {
        let mut w = built(settings()).await;
        let (term, _) = w.store.in_this_term().unwrap();
        // Definitions as long as this leave room for one.
        let long = |id: u64| (id, World::long(2_500_000));
        w.hand_over_as(term, 2, [long(2)].into());
        w.settle().await;
        assert_eq!(there(&w).await, [2]);
        w.hand_over_as(term, 3, [long(2), long(3)].into());
        w.settle().await;
        assert_eq!(there(&w).await, [2]);
        assert_eq!(w.status(3).await, Status::Full);
        w.check(2).await.unwrap();
        for _ in 0..4 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        assert_eq!(w.service.indexes(BUCKET).next(), None);
        let served = w.cell.served();
        for _ in 0..4 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        assert_eq!(w.cell.served(), served);
        w.write(20, 200, true).await;
        w.hand_over_as(term, 4, [long(3)].into());
        w.settle().await;
        assert_eq!(there(&w).await, [3]);
        w.check(3).await.unwrap();
        assert_eq!(w.status(3).await, Status::Ready);
    });
}

/// A definition that this node cannot read is left as it is, and holds up no other.
#[test]
fn what_cannot_be_read_is_left_alone() {
    run(async {
        let mut w = built(settings()).await;
        w.wants(&BTreeMap::from([(1, UNREAD), (2, 1)]));
        w.settle().await;
        assert_eq!(there(&w).await, [1, 2]);
        w.fold().await;
        w.check(2).await.unwrap();
        for _ in 0..4 {
            w.cell.clock.jump(Duration::from_secs(4000));
            w.maintain().await;
        }
        assert_eq!(w.service.indexes(BUCKET).next(), None);
        w.wants(&BTreeMap::from([(2, 1)]));
        w.settle().await;
        assert_eq!(there(&w).await, [2]);
    });
}

/// AC-90: whoever waits for an index can stop after each piece, in the middle of a commit too; the next
/// goes on from there, and never finds a commit in part.
#[test]
fn catching_up_stops_when_asked() {
    run(async {
        let more = pscale_search::service::Settings {
            tap: 1 << 30,
            ..settings()
        };
        let mut w = built(more).await;
        // Of one commit many pieces, and of many commits one.
        let txn = crate::common::begin(&w.store, pscale_txn::Isolation::ReadCommitted);
        for n in 0..20_000u64 {
            txn.write(&row_key(OTHERS + n), Some(&[7; 200])).unwrap();
        }
        txn.commit().await.unwrap();
        w.write(100, 200, true).await;
        for _ in 0..3 {
            w.write(10, 200, true).await;
        }
        let at = key("t");
        let mut stops = 0;
        loop {
            // Each search has time for one piece.
            let stop = || true;
            let service = &w.service;
            match service
                .reader(&w.store, (BUCKET, &at), index(1), &stop)
                .await
            {
                Ok(_) => break,
                Err(IndexError::Stopped) => stops += 1,
                Err(e) => panic!("{e}"),
            }
            assert_eq!(w.service.open(), 1, "it begins anew each time");
        }
        assert!(stops >= 3, "{stops}");
        w.check(1).await.unwrap();
        // What was left half way by a search is sealed whole.
        let txn = crate::common::begin(&w.store, pscale_txn::Isolation::ReadCommitted);
        for n in 0..20_000u64 {
            txn.write(&row_key(OTHERS + n), Some(&[8; 200])).unwrap();
        }
        txn.commit().await.unwrap();
        w.write(100, 200, true).await;
        let stopped = w
            .service
            .reader(&w.store, (BUCKET, &at), index(1), &|| true);
        assert!(matches!(stopped.await, Err(IndexError::Stopped)));
        w.maintain().await;
        w.check(1).await.unwrap();
        w.restart();
        w.check(1).await.unwrap();
    });
}
