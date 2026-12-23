//! Views that outlive their statement, read in a group that another node leads.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_sim::Entropy;
use pscale_store::{Ended, Pin, Txn};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::View;
use spanning::{ERROR, apart, begin, key};

/// Two groups led by two nodes, who write every commit to files and keep no version for later.
fn forgetful() -> (World, Vec<NodeId>) {
    for seed in 0..200 {
        let mut w = World::new(seed, 3, 2);
        w.cell = Some(Cell::default());
        w.settings = small();
        w.settings.clock_error = Some(ERROR);
        w.settings.txn.fold_bytes = 1;
        w.settings.txn.several_groups = true;
        w.start_all();
        let leaders: Vec<_> = (1..=2).map(|g| w.elect(g)).collect();
        if leaders[0] != leaders[1] {
            return (w, leaders);
        }
    }
    panic!("no such seed");
}

/// The group's rows go to files, and out of memory if no view needs them.
async fn fold(w: &mut World, leaders: &[NodeId]) {
    let s = w.store(leaders[1], 2);
    w.until(s.maintain()).await.unwrap();
}

async fn read(w: &mut World, t: &Txn, view: View) -> u8 {
    let read = async {
        let at = t.at(2).await.unwrap();
        at.read(view, &key(2, "a"), |v| v.unwrap()[0]).await
    };
    w.until(read).await.unwrap()
}

/// `v` in the row, by another transaction.
async fn put(w: &mut World, node: NodeId, v: u8) {
    let t = begin(w, node, ReadCommitted);
    t.view().unwrap();
    let write = async {
        let at = t.at(2).await.unwrap();
        at.write(&key(2, "a"), Some(&[v])).await.unwrap();
    };
    w.until(write).await;
    assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
}

/// Whichever of several is let go of, and however late the group is asked first, each other view shows
/// what there was when its statement began.
#[test]
fn each_view_kept_shows_its_own_moment() {
    run(async {
        let (mut w, leaders) = apart(3);
        let (home, mut now) = (leaders[0], 0);
        put(&mut w, home, now).await;
        for seed in 0..300 {
            let mut r = Entropy::new(seed);
            // From when on the group is asked.
            let late = r.below(12);
            let t = begin(&w, home, ReadCommitted);
            let mut kept: Vec<(Pin, u8)> = Vec::new();
            for step in 0..15 {
                let one = r.below(kept.len().max(1) as u64) as usize;
                match r.below(5) {
                    0 | 1 => {
                        t.statement().unwrap();
                        kept.push((t.pin(t.view().unwrap()).unwrap(), now));
                    }
                    2 if !kept.is_empty() => drop(kept.remove(one)),
                    3 if !kept.is_empty() && step >= late => {
                        let (view, v) = (kept[one].0.view(), kept[one].1);
                        assert_eq!(read(&mut w, &t, view).await, v, "seed {seed}, step {step}");
                    }
                    _ => {
                        now = now.wrapping_add(1);
                        put(&mut w, home, now).await;
                        w.run(Duration::from_millis(r.below(5)));
                        t.statement().unwrap();
                        if step >= late && r.chance(0.5) {
                            let view = t.view().unwrap();
                            assert_eq!(
                                read(&mut w, &t, view).await,
                                now,
                                "seed {seed}, step {step}"
                            );
                        }
                    }
                }
            }
        }
    });
}

/// Versions of rows go once no view needs them: those a view there needs are kept for it alone.
#[test]
fn a_view_kept_keeps_its_rows() {
    run(async {
        let (mut w, leaders) = forgetful();
        let (home, mut now) = (leaders[0], 0);
        put(&mut w, home, now).await;
        for seed in 0..100 {
            let mut r = Entropy::new(seed);
            let t = begin(&w, home, ReadCommitted);
            let mut kept: Vec<(Pin, u8)> = Vec::new();
            for step in 0..15 {
                let one = r.below(kept.len().max(1) as u64) as usize;
                let what = format!("seed {seed}, step {step}");
                match r.below(4) {
                    0 | 1 => {
                        t.statement().unwrap();
                        let pin = t.pin(t.view().unwrap()).unwrap();
                        // Its group hears of it before the row changes again.
                        assert_eq!(read(&mut w, &t, pin.view()).await, now, "{what}");
                        kept.push((pin, now));
                    }
                    2 if kept.len() > 1 => drop(kept.remove(one)),
                    _ => {
                        now = now.wrapping_add(1);
                        put(&mut w, home, now).await;
                        fold(&mut w, &leaders).await;
                        if let Some((pin, v)) = kept.get(one) {
                            assert_eq!(read(&mut w, &t, pin.view()).await, *v, "{what}");
                        }
                    }
                }
            }
        }
    });
}

/// A group that is asked for the first time when a row's version is gone says so.
#[test]
fn a_view_whose_rows_are_gone_is_refused() {
    run(async {
        let (mut w, leaders) = forgetful();
        let (home, mut now, mut refused) = (leaders[0], 0, 0);
        put(&mut w, home, now).await;
        for seed in 0..200 {
            let mut r = Entropy::new(seed);
            let t = begin(&w, home, ReadCommitted);
            let mut kept: Vec<(Pin, u8)> = Vec::new();
            for _ in 0..1 + r.below(5) {
                w.run(Duration::from_millis(2));
                t.statement().unwrap();
                kept.push((t.pin(t.view().unwrap()).unwrap(), now));
                if r.chance(0.6) {
                    now = now.wrapping_add(1);
                    put(&mut w, home, now).await;
                    fold(&mut w, &leaders).await;
                }
            }
            // The newest first or not, and the others in any order.
            while !kept.is_empty() {
                let (pin, v) = kept.swap_remove(r.below(kept.len() as u64) as usize);
                let read = async {
                    let at = t.at(2).await?;
                    at.read(pin.view(), &key(2, "a"), |v| v.map(|v| v[0])).await
                };
                match w.until(read).await {
                    Ok(got) => assert_eq!(got, Some(v), "seed {seed}"),
                    Err(e) => {
                        assert_eq!(e.sqlstate(), "40001", "seed {seed}: {e}");
                        assert_ne!(v, now, "seed {seed}: the row is as it was");
                        refused += 1;
                        break;
                    }
                }
            }
        }
        assert!((50..190).contains(&refused), "{refused} of 200");
    });
}
