//! AC-43: a node that was down for longer than the log is kept for it takes part again, and leads
//! with every row there is, out of the files.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;

use std::collections::BTreeMap;
use std::ops::Bound::Unbounded;
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::{begin, run};
use pscale_raft::NodeId;
use pscale_store::Chunk;
use pscale_txn::Isolation::ReadCommitted;

const G: u64 = 1;

type Rows = BTreeMap<Vec<u8>, Vec<u8>>;

fn key(i: u64) -> Vec<u8> {
    [&(100 + G).to_be_bytes()[..], &i.to_be_bytes()].concat()
}

/// `n` transactions of ten rows each, at the leader.
async fn write(w: &mut World, rows: &mut Rows, n: u64) {
    let l = w.elect(G);
    for _ in 0..n {
        let v = w.rng.next_u64().to_be_bytes().repeat(8);
        let t = begin(&w.store(l, G), ReadCommitted);
        for _ in 0..10 {
            let k = key(w.rng.below(200));
            t.write(&k, Some(&v)).unwrap();
            rows.insert(k, v.clone());
        }
        w.until(t.commit()).await.unwrap();
    }
}

async fn everything(w: &mut World, id: NodeId) -> Rows {
    let t = begin(&w.store(id, G), ReadCommitted);
    let (v, mut chunk, mut rows) = (t.view().unwrap(), Chunk::new(), Rows::new());
    loop {
        let scan = t.scan(v, Unbounded, Unbounded, &mut chunk);
        w.until(scan).await.unwrap();
        rows.extend((0..chunk.len()).map(|i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec())));
        if !chunk.more() {
            return rows;
        }
    }
}

/// Folds what the leader has until the log is needed for nothing.
async fn fold(w: &mut World) {
    let l = w.elect(G);
    let s = w.store(l, G);
    for _ in 0..5 {
        w.run(Duration::from_secs(1));
        w.until(s.maintain()).await.unwrap();
    }
}

async fn away_for_long(seed: u64, retained_bytes: usize) {
    let mut w = World::new(seed, 3, 1);
    w.cell = Some(Cell::default());
    w.settings = small();
    w.settings.log.retained_bytes = retained_bytes;
    w.start_all();
    let mut rows = Rows::new();
    write(&mut w, &mut rows, 5).await;
    let l = w.elect(G);
    let away = (1..=3).find(|&id| id != l).unwrap();
    let third = 6 - l - away;
    w.crash(away);
    // The first fold that is installed lets go of no log: the next does.
    for _ in 0..3 {
        write(&mut w, &mut rows, 15).await;
        fold(&mut w).await;
    }
    write(&mut w, &mut rows, 1).await;

    w.start(away);
    w.run(Duration::from_secs(1));
    // A commit needs it from here on, and it alone has what comes next beside the leader.
    w.crash(third);
    write(&mut w, &mut rows, 5).await;
    let l = w.elect(G);
    if l != away {
        w.crash(l);
        w.start(third);
    }
    assert_eq!(w.elect(G), away, "seed {seed}");
    assert!(everything(&mut w, away).await == rows, "seed {seed}");
    write(&mut w, &mut rows, 5).await;
    assert!(everything(&mut w, away).await == rows, "seed {seed}");
}

#[test]
fn a_node_away_for_longer_than_the_log_is_kept_comes_back() {
    run(async {
        for seed in 0..10 {
            away_for_long(seed, 0).await;
            // The log is kept for it.
            away_for_long(seed, 1 << 30).await;
        }
    });
}
