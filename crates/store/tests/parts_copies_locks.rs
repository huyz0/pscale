//! What is locked and written at each copy of a row, where one statement asks for much at once (AC-105 to AC-108
//! of the spec for joins), and what is asked at the copy at hand alone.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{At, Ended, ROUNDS, StoreError, Txn};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{Current, IfHeld, Insert, LockMode, RowOp, RowOps};
use spanning::{apart, begin, key};

const GROUPS: [u64; 3] = [1, 2, 3];
const ALL: [&str; 5] = ["a", "b", "c", "d", "e"];

/// A row of the table with copies.
fn row(k: &str) -> Vec<u8> {
    key(9, k)
}

/// The lock of the table.
fn whole() -> Vec<u8> {
    key(9, "")
}

async fn copies(t: &Txn) -> At<'_> {
    t.at_all(&GROUPS, whole).await.unwrap()
}

/// A world with the rows [`ALL`], and the node of the first group.
async fn begun() -> (World, NodeId) {
    let (mut w, leaders) = apart(3);
    let t = begin(&w, leaders[0], ReadCommitted);
    let fill = async {
        for k in ALL {
            copies(&t).await.write(&row(k), Some(b"0")).await.unwrap();
        }
        t.commit().await
    };
    assert_eq!(w.until(fill).await, Ok(Ended::Committed));
    w.run(Duration::from_millis(50));
    (w, leaders[0])
}

/// What `f` answers within a tenth of a second.
async fn soon<F: Future>(w: &mut World, mut f: Pin<&mut F>) -> Option<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        if let Poll::Ready(r) = f.as_mut().poll(&mut cx) {
            return Some(r);
        }
        w.step();
        tokio::task::yield_now().await;
    }
    None
}

fn ops(all: &[RowOp<'_>]) -> RowOps {
    let mut out = RowOps::default();
    all.iter().for_each(|op| out.push(*op));
    out
}

/// Does `ops` at all copies.
async fn run_all(t: &Txn, ops: &RowOps) -> (usize, Result<(), StoreError>) {
    let view = t.view().unwrap();
    copies(t).await.run_rows(view, ops, 0).await
}

/// Does them as a statement does, which waits for what is in the way of one and goes on behind it.
async fn finish(t: &Txn, all: &[RowOp<'_>]) {
    let (view, list) = (t.view().unwrap(), ops(all));
    let at = copies(t).await;
    let mut from = 0;
    while from < all.len() {
        let (done, r) = at.run_rows(view, &list, from).await;
        r.unwrap();
        match all.get(done) {
            Some(RowOp::Insert(key, value)) => {
                let now = at.insert_unique(key, value).await;
                assert_eq!(now, Ok(Insert::Inserted));
            }
            Some(RowOp::Lock(key, mode)) => {
                let now = at.lock_current(view, key, *mode).await;
                assert_eq!(now, Ok(Current::Same));
            }
            op => assert_eq!(op, None),
        }
        from = done + 1;
    }
}

async fn lock_all(t: &Txn, ops: &RowOps, how: (IfHeld, usize)) -> Result<Vec<Current>, StoreError> {
    let view = t.view()?;
    copies(t).await.lock_rows(view, ops, how).await
}

/// A lock that others may share is taken at the copy at hand alone, by each way to ask for one: no other node
/// hears of it.
#[test]
fn a_shared_lock_is_one_copys() {
    run(async {
        let (mut w, home) = begun().await;
        let (a, b, table) = (row("a"), row("b"), whole());
        for mode in [LockMode::KeyShare, LockMode::Share] {
            let t = begin(&w, home, ReadCommitted);
            let view = t.view().unwrap();
            let open = async {
                copies(&t)
                    .await
                    .lock_object(&key(8, ""), LockMode::Update)
                    .await
            };
            w.until(open).await.unwrap();
            // The other nodes answer nobody.
            w.starve_parts(1000);
            let all = ops(&[
                RowOp::Lock(&a, mode),
                RowOp::Lock(&b, mode),
                RowOp::Object(&table, mode),
            ]);
            let rows = ops(&[RowOp::Lock(&a, mode), RowOp::Lock(&b, mode)]);
            let ask = async {
                let at = copies(&t).await;
                assert_eq!(at.lock_current(view, &a, mode).await, Ok(Current::Same));
                at.lock_object(&table, mode).await.unwrap();
                assert_eq!(run_all(&t, &all).await, (3, Ok(())));
                for held in [IfHeld::Wait, IfHeld::Skip, IfHeld::Stop] {
                    let now = lock_all(&t, &rows, (held, usize::MAX)).await;
                    assert_eq!(now, Ok(vec![Current::Same; 2]));
                }
            };
            let mut ask = pin!(ask);
            let is = soon(&mut w, ask.as_mut()).await;
            assert_eq!(is, Some(()), "{mode:?}");
            w.run(Duration::from_secs(1));
            // Who asks for more waits for it all the same.
            let other = begin(&w, home, ReadCommitted);
            let want = ops(&[RowOp::Lock(&b, LockMode::Update)]);
            let mut waits = pin!(run_all(&other, &want));
            assert_eq!(soon(&mut w, waits.as_mut()).await, None);
            t.rollback();
            assert_eq!(w.until(waits).await, (1, Ok(())));
        }
    });
}

/// Locks that exclude others are had at all copies or at none while one is waited for, whether a row's or a
/// table's, and however they are asked for.
#[test]
fn who_waits_for_one_has_no_other() {
    run(async {
        let (a, b, table) = (row("a"), row("b"), whole());
        let (update, share) = (LockMode::Update, LockMode::Share);
        let row_first = ops(&[RowOp::Lock(&a, update), RowOp::Lock(&b, update)]);
        let beside = key(8, "");
        let two_tables = ops(&[
            RowOp::Lock(&a, update),
            RowOp::Object(&beside, update),
            RowOp::Object(&table, update),
        ]);
        let table_last = ops(&[RowOp::Lock(&a, update), RowOp::Object(&table, update)]);
        for group in GROUPS {
            for (what, asked, held) in [
                ("a row", Some(&row_first), &b),
                ("a table", Some(&table_last), &table),
                ("the second table", Some(&two_tables), &table),
                ("a table alone", None, &table),
            ] {
                let (mut w, home) = begun().await;
                let holder = begin(&w, home, ReadCommitted);
                let hold = async {
                    let view = holder.view().unwrap();
                    let at = holder.at(group).await.unwrap();
                    match held == &table {
                        true => at.lock_object(held, share).await.unwrap(),
                        false => {
                            let now = at.lock_current(view, held, share).await;
                            assert_eq!(now, Ok(Current::Same));
                        }
                    }
                };
                w.until(hold).await;
                let t = begin(&w, home, ReadCommitted);
                let mut waits = pin!(async {
                    match asked {
                        Some(ops) => run_all(&t, ops).await,
                        None => (2, copies(&t).await.lock_object(&table, update).await),
                    }
                });
                assert_eq!(soon(&mut w, waits.as_mut()).await, None, "{what} {group}");
                // Neither what comes first nor the lock that it waits for at the other copies is held.
                for other in GROUPS {
                    let next = begin(&w, home, ReadCommitted);
                    let free = async {
                        let view = next.view().unwrap();
                        let at = next.at(other).await.unwrap();
                        let now = at.lock_current(view, &a, LockMode::KeyShare).await;
                        assert_eq!(now, Ok(Current::Same));
                        at.lock_object(&beside, share).await.unwrap();
                        if other != group {
                            at.lock_object(&table, share).await.unwrap();
                        }
                    };
                    let mut free = pin!(free);
                    let is = soon(&mut w, free.as_mut()).await;
                    assert_eq!(is, Some(()), "{what} at {other}, waiting at {group}");
                }
                assert_eq!(w.until(holder.commit()).await, Ok(Ended::Committed));
                let (_, r) = w.until(waits).await;
                assert_eq!(r, Ok(()), "{what} {group}");
                // Now each copy has them.
                for other in GROUPS {
                    let next = begin(&w, home, ReadCommitted);
                    let mut there = pin!(async {
                        let at = next.at(other).await.unwrap();
                        at.lock_object(held, share).await
                    });
                    assert_eq!(soon(&mut w, there.as_mut()).await, None, "{what} {other}");
                }
            }
        }
    });
}

/// Rows are locked until there are as many as wanted: those that are gone do not count, and none behind is
/// locked.
#[test]
fn as_many_rows_as_wanted_are_locked() {
    run(async {
        for want in 1..=5 {
            let (mut w, home) = begun().await;
            let t = begin(&w, home, ReadCommitted);
            let view = t.view().unwrap();
            let gone = begin(&w, home, ReadCommitted);
            let delete = async {
                for k in ["a", "c"] {
                    copies(&gone).await.write(&row(k), None).await.unwrap();
                }
                gone.commit().await
            };
            assert_eq!(w.until(delete).await, Ok(Ended::Committed));
            w.run(Duration::from_millis(50));
            let keys = ALL.map(row);
            let all = keys.each_ref().map(|k| RowOp::Lock(k, LockMode::Update));
            let all = ops(&all);
            let at = w.until(copies(&t)).await;
            let now = w
                .until(at.lock_rows(view, &all, (IfHeld::Wait, want)))
                .await;
            let every = [
                Current::Deleted,
                Current::Same,
                Current::Deleted,
                Current::Same,
                Current::Same,
            ];
            let last = [2, 4, 5, 5, 5][want - 1];
            assert_eq!(now.as_deref(), Ok(&every[..last]), "{want}");
            for (i, k) in keys.iter().enumerate().filter(|(i, _)| ![0, 2].contains(i)) {
                for group in GROUPS {
                    let next = begin(&w, home, ReadCommitted);
                    let mut free = pin!(async {
                        let view = next.view().unwrap();
                        let at = next.at(group).await.unwrap();
                        at.lock_current(view, k, LockMode::KeyShare).await
                    });
                    let is = soon(&mut w, free.as_mut()).await;
                    let want = (i >= last).then_some(Ok(Current::Same));
                    assert_eq!(is, want, "row {i} of {last} at {group}");
                }
            }
        }
    });
}

/// A transaction that committed is over at the first copy at once and at the others soon after: who writes
/// there meanwhile waits for that, and goes on behind what waited.
#[test]
fn a_write_waits_for_what_is_over_elsewhere() {
    run(async {
        let (a, b, f, table) = (row("a"), row("b"), row("f"), whole());
        for what in ["rows", "table"] {
            let (mut w, home) = begun().await;
            let other = begin(&w, home, ReadCommitted);
            let change = async {
                let at = copies(&other).await;
                match what {
                    "rows" => {
                        for k in [&a, &b] {
                            let view = other.view().unwrap();
                            let now = at.lock_current(view, k, LockMode::Update).await;
                            assert_eq!(now, Ok(Current::Same));
                            at.write(k, None).await.unwrap();
                        }
                    }
                    _ => at.lock_object(&table, LockMode::Update).await.unwrap(),
                }
                at.write(&row("e"), Some(b"1")).await.unwrap();
            };
            w.until(change).await;
            w.starve_parts(30);
            assert_eq!(w.until(other.commit()).await, Ok(Ended::Committed));
            w.run(Duration::from_millis(5));
            let t = begin(&w, home, ReadCommitted);
            let new = match what {
                "rows" => vec![
                    RowOp::Insert(&a, b"2"),
                    RowOp::Insert(&f, b"2"),
                    RowOp::Insert(&b, b"2"),
                ],
                _ => vec![
                    RowOp::Insert(&f, b"2"),
                    RowOp::Lock(&b, LockMode::Update),
                    RowOp::Delete(&b),
                ],
            };
            let first = async {
                let at = t.at(1).await.unwrap();
                at.lock_object(&table, LockMode::Share).await.unwrap();
            };
            w.until(first).await;
            w.until(finish(&t, &new)).await;
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            w.run(Duration::from_millis(50));
            let t = begin(&w, home, ReadCommitted);
            let view = t.view().unwrap();
            for group in GROUPS {
                for (k, rows, table) in [
                    (&a, Some("2"), Some("0")),
                    (&b, Some("2"), None),
                    (&f, Some("2"), Some("2")),
                ] {
                    let copy = |r: Option<&[u8]>| r.map(<[u8]>::to_vec);
                    let read = async { t.at(group).await.unwrap().read(view, k, copy).await };
                    let want = if what == "rows" { rows } else { table };
                    let want = want.map(|v| v.as_bytes().to_vec());
                    assert_eq!(w.until(read).await, Ok(want), "{what} at {group}");
                }
            }
        }
    });
}

/// Who writes a row has the table's lock at each copy, so whoever changes the whole table there waits.
#[test]
fn a_writer_keeps_the_table_at_each_copy() {
    run(async {
        let table = whole();
        let (a, f) = (row("a"), row("f"));
        for how in ["write", "insert", "run"] {
            let (mut w, home) = begun().await;
            let t = begin(&w, home, ReadCommitted);
            let write = async {
                let first = t.at(1).await.unwrap();
                first.lock_object(&table, LockMode::Share).await.unwrap();
                let at = copies(&t).await;
                match how {
                    "write" => at.write(&a, Some(b"1")).await.unwrap(),
                    "insert" => _ = at.insert_unique(&f, b"1").await.unwrap(),
                    _ => {
                        let all = ops(&[RowOp::Put(&a, b"1")]);
                        assert_eq!(run_all(&t, &all).await, (1, Ok(())));
                    }
                }
            };
            w.until(write).await;
            for group in GROUPS {
                let other = begin(&w, home, ReadCommitted);
                let mut waits = pin!(async {
                    let at = other.at(group).await.unwrap();
                    at.lock_object(&table, LockMode::Update).await
                });
                let is = soon(&mut w, waits.as_mut()).await;
                assert_eq!(is, None, "{how} at {group}");
            }
        }
    });
}

/// A statement that is given up while it waits leaves no lock, and its transaction does not commit.
#[test]
fn who_gives_up_waiting_has_failed() {
    run(async {
        let (mut w, home) = begun().await;
        let (a, b) = (row("a"), row("b"));
        let holder = begin(&w, home, ReadCommitted);
        let hold = async {
            let view = holder.view().unwrap();
            let at = holder.at(2).await.unwrap();
            at.lock_current(view, &b, LockMode::Share).await
        };
        assert_eq!(w.until(hold).await, Ok(Current::Same));
        let t = begin(&w, home, ReadCommitted);
        {
            let all = [&a, &b].map(|k| RowOp::Lock(k, LockMode::Update));
            let all = ops(&all);
            let mut waits = pin!(run_all(&t, &all));
            assert_eq!(soon(&mut w, waits.as_mut()).await, None);
        }
        assert_ne!(w.until(t.commit()).await, Ok(Ended::Committed));
    });
}

/// Who finds another copy taken each time it has waited for one takes them in turn at last, and answers all
/// the same.
#[test]
fn who_waited_often_takes_them_in_turn() {
    run(async {
        for change in [false, true] {
            let (mut w, home) = begun().await;
            let (a, b) = (row("a"), row("b"));
            let share = async |t: &Txn, group: u64| {
                let view = t.view().unwrap();
                let at = t.at(group).await.unwrap();
                let now = at.lock_current(view, &a, LockMode::Share).await;
                assert_eq!(now, Ok(Current::Same));
            };
            let t = begin(&w, home, ReadCommitted);
            t.view().unwrap();
            if change {
                let other = begin(&w, home, ReadCommitted);
                let write = async {
                    copies(&other).await.write(&b, Some(b"1")).await.unwrap();
                    other.commit().await
                };
                assert_eq!(w.until(write).await, Ok(Ended::Committed));
            }
            let mut holder = begin(&w, home, ReadCommitted);
            w.until(share(&holder, 1)).await;
            let all = [&a, &b].map(|k| RowOp::Lock(k, LockMode::Update));
            let all = ops(&all);
            let mut waits = pin!(lock_all(&t, &all, (IfHeld::Wait, 2)));
            assert_eq!(soon(&mut w, waits.as_mut()).await, None);
            for turn in 1..=2 * ROUNDS as u64 {
                let next = begin(&w, home, ReadCommitted);
                {
                    let mut there = pin!(share(&next, 1 + turn % 3));
                    if soon(&mut w, there.as_mut()).await.is_none() {
                        // It is their turn now, in which they keep what they have.
                        assert!(turn >= ROUNDS as u64, "{turn}");
                        break;
                    }
                }
                holder.rollback();
                holder = next;
                assert_eq!(soon(&mut w, waits.as_mut()).await, None, "{turn}");
            }
            holder.rollback();
            let second = match change {
                false => Current::Same,
                true => Current::Changed(b.clone().into()),
            };
            assert_eq!(w.until(waits).await, Ok(vec![Current::Same, second]));
        }
    });
}
