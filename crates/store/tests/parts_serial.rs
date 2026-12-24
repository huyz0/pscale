//! SERIALIZABLE over groups that other nodes lead (decision OQ-79): which of them a commit asks, what
//! it refuses, and how long it waits.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{Ended, Limits, StoreError, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{BeginOptions, LockMode, TxnError};
use spanning::{DB, apart, begin, begun, key, start};

const REFUSED: StoreError = StoreError::Txn(TxnError::SerializationFailure);

async fn write(t: &Txn, g: GroupId, k: &str, v: &[u8]) -> Result<(), StoreError> {
    t.view()?;
    t.at(g).await?.write(&key(g, k), Some(v)).await
}

async fn read(t: &Txn, g: GroupId, k: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let view = t.view()?;
    let at = t.at(g).await?;
    at.read(view, &key(g, k), |v| v.map(<[u8]>::to_vec)).await
}

/// One that says it only reads.
fn reader(w: &World, node: NodeId) -> Txn {
    let opts = BeginOptions {
        spread: Some(DB),
        read_only: true,
        ..BeginOptions::new(Serializable)
    };
    w.store(node, 1).begin(opts, Limits::default()).unwrap()
}

/// Messages of commits, and those that nobody waits for.
fn sent(w: &World) -> (u64, u64) {
    let n = w.net.lock().unwrap();
    (n.across, n.late)
}

#[test]
fn a_commit_asks_the_groups_it_read_if_it_wrote_in_any() {
    run(async {
        let (mut w, leaders) = apart(3);
        let sets = [
            (&[1, 2, 3][..], &[][..]),
            (&[1], &[1]),
            (&[2], &[2]),
            (&[], &[2]),
            (&[2], &[1]),
            (&[1], &[2]),
            (&[2, 3], &[1]),
            (&[1, 3], &[2]),
            (&[2, 3], &[2, 3]),
            (&[1, 2], &[2, 3]),
        ];
        for (n, (reads, writes)) in sets.into_iter().enumerate() {
            for level in [Serializable, RepeatableRead] {
                let t = begin(&w, leaders[0], level);
                for &g in reads {
                    w.until(read(&t, g, "a")).await.unwrap();
                }
                for &g in writes {
                    w.until(write(&t, g, "b", &[n as u8])).await.unwrap();
                }
                w.run(Duration::from_millis(20));
                let before = sent(&w);
                assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
                w.run(Duration::from_millis(400));
                let asked = (1..=3).filter(|g| {
                    let reads = level == Serializable && reads.contains(g);
                    writes.contains(g) || (reads && !writes.is_empty())
                });
                let others = (asked.count() as u64).saturating_sub(1);
                let now = sent(&w);
                assert_eq!(
                    (now.0 - before.0, now.1 - before.1),
                    (4 * others, others),
                    "{level:?} {reads:?} {writes:?}"
                );
                for g in 1..=3 {
                    let s = w.store(leaders[g as usize - 1], g);
                    assert_eq!(s.oldest_view(), Ok(None), "{reads:?} {writes:?} in {g}");
                }
            }
        }
    });
}

#[test]
fn of_two_that_read_what_the_other_writes_one_commits() {
    run(async {
        let (mut w, leaders) = apart(3);
        for (x, y) in [(1, 2), (2, 1), (2, 3), (1, 1), (3, 3)] {
            for (level, together) in [
                (Serializable, false),
                (Serializable, true),
                (RepeatableRead, true),
            ] {
                let [t, u] = [(); 2].map(|()| begin(&w, leaders[0], level));
                let both = async {
                    read(&t, x, "x").await?;
                    read(&u, y, "y").await?;
                    write(&t, y, "y", b"t").await?;
                    write(&u, x, "x", b"u").await
                };
                w.until(both).await.unwrap();
                let ends = async {
                    if together {
                        tokio::join!(u.commit(), t.commit())
                    } else {
                        (u.commit().await, t.commit().await)
                    }
                };
                let (a, b) = w.until(ends).await;
                let committed =
                    u8::from(a == Ok(Ended::Committed)) + u8::from(b == Ok(Ended::Committed));
                if level == RepeatableRead {
                    assert_eq!(committed, 2);
                    continue;
                }
                assert_eq!(committed, 1, "{x} {y} {together}: {a:?} {b:?}");
                assert!(a == Err(REFUSED) || b == Err(REFUSED), "{a:?} {b:?}");
                assert!(together || a.is_ok());
            }
        }
    });
}

#[test]
fn one_that_wrote_nothing_commits_whatever_changed() {
    run(async {
        let (mut w, leaders) = apart(3);
        for how in 0..3 {
            let t = match how {
                0 => reader(&w, leaders[0]),
                _ => begin(&w, leaders[0], Serializable),
            };
            for g in 1..=3 {
                w.until(read(&t, g, "a")).await.unwrap();
            }
            if how == 2 {
                // Taken back, so that it wrote nothing.
                let save = t.savepoint().unwrap();
                w.until(write(&t, 2, "b", b"1")).await.unwrap();
                w.until(write(&t, 1, "b", b"1")).await.unwrap();
                t.rollback_to(save).unwrap();
            }
            let u = begin(&w, leaders[0], ReadCommitted);
            for g in 1..=3 {
                w.until(write(&u, g, "a", &[how])).await.unwrap();
            }
            assert_eq!(w.until(u.commit()).await, Ok(Ended::Committed));
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed), "{how}");
        }
    });
}

/// `f`, while the world and tokio's timers go on together, a millisecond at a time.
async fn in_step<T>(w: &mut World, f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    loop {
        tokio::select! {
            biased;
            r = &mut f => return r,
            () = tokio::time::sleep(Duration::from_millis(1)) => w.step(),
        }
    }
}

const LIMIT: Duration = Duration::from_millis(100);

/// Three groups led by three nodes, where a commit waits no longer than [`LIMIT`].
fn hasty() -> (World, Vec<NodeId>) {
    for seed in 0..200 {
        let mut w = World::new(seed, 3, 3);
        w.settings.txn.participant_timeout = LIMIT;
        let (w, leaders) = begun(w);
        if (1..3).all(|i| !leaders[..i].contains(&leaders[i])) {
            return (w, leaders);
        }
    }
    panic!("no such seed");
}

#[test]
fn a_commit_does_not_wait_for_ever_for_the_outcome_of_another() {
    // Where the session is at home, and which group it writes in besides reading group 3's row; in the
    // last it also locks something in group 3, which so decides.
    let cases = [(3, 3), (1, 3), (1, 1), (3, 1), (3, 1)];
    for (case, (home, wrote)) in cases.into_iter().enumerate() {
        let mut met = 0;
        // The other is lost at another moment of its commit each time.
        for after in 1..12 {
            run(async {
                tokio::time::pause();
                let (mut w, leaders) = hasty();
                let t = start(&w.store(leaders[home as usize - 1], home), DB, Serializable);
                in_step(&mut w, read(&t, 3, "a")).await.unwrap();
                in_step(&mut w, write(&t, wrote, "b", b"t")).await.unwrap();
                if case == 4 {
                    let k = key(3, "l");
                    let lock = async { t.at(3).await?.lock_object(&k, LockMode::Share).await };
                    in_step(&mut w, lock).await.unwrap();
                }
                let u = begin(&w, leaders[0], ReadCommitted);
                in_step(&mut w, write(&u, 2, "a", b"u")).await.unwrap();
                in_step(&mut w, write(&u, 3, "a", b"u")).await.unwrap();
                {
                    let mut ends = pin!(u.commit());
                    for _ in 0..after {
                        let polled = tokio::time::timeout(Duration::ZERO, &mut ends).await;
                        if polled.is_ok() {
                            return;
                        }
                        w.step();
                    }
                }
                // Group 2 decides, and nobody leads it for a while.
                w.crash(leaders[1]);
                let since = w.time.ms();
                let r = in_step(&mut w, t.commit()).await;
                let took = w.time.ms() - since;
                assert!(w.serving(2).is_empty(), "too late to tell");
                match r {
                    Err(e) => {
                        assert_eq!(e, REFUSED);
                        assert_eq!(t.savepoint(), Err(TxnError::NoSuchTxn.into()), "it is over");
                        assert!(took <= 140, "{case} {after}: {took}");
                        met += usize::from(took >= 95);
                    }
                    Ok(e) => assert_eq!(e, Ended::Committed),
                }
            });
        }
        assert!(met > 0, "{case}");
    }
}

/// The level of a transaction is no matter of the part's node alone: it is told of it.
#[test]
fn lower_levels_wait_for_no_reads() {
    run(async {
        let (mut w, leaders) = apart(3);
        for level in [ReadCommitted, RepeatableRead] {
            let t = begin(&w, leaders[0], Serializable);
            w.until(read(&t, 2, "a")).await.unwrap();
            let u = begin(&w, leaders[0], level);
            w.until(read(&u, 3, "b")).await.unwrap();
            w.until(write(&u, 2, "a", b"u")).await.unwrap();
            w.until(write(&t, 3, "b", b"t")).await.unwrap();
            assert_eq!(w.until(u.commit()).await, Ok(Ended::Committed));
            assert_eq!(w.until(t.commit()).await, Err(REFUSED));
        }
    });
}
