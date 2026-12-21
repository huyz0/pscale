//! Power loss at every step of a commit: what was acknowledged is there whole, and nothing is
//! there in part.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{Disk, begin, dump, key, open};
use pscale_sim::Entropy;
use pscale_store::Ended;
use pscale_txn::Isolation::ReadCommitted;

const SESSIONS: u64 = 3;
const ROWS: u64 = 4;

/// Sessions write rows named `<session>-<number>-<row>`; returns the transactions acknowledged.
async fn work(disk: &Disk, life: u64) -> BTreeSet<String> {
    let s = open(disk);
    let session = |n: u64| {
        let s = s.clone();
        async move {
            let mut acked = Vec::new();
            for i in 0..6u64 {
                let t = begin(&s, ReadCommitted);
                let name = format!("{life}.{n}-{i}");
                for r in 0..ROWS {
                    let v = "v".repeat((i * 900) as usize);
                    if t.write(&key(&format!("{name}-{r}")), Some(v.as_bytes()))
                        .is_err()
                    {
                        return acked;
                    }
                }
                tokio::task::yield_now().await;
                match t.commit().await {
                    Ok(e) => assert_eq!(e, Ended::Committed),
                    Err(_) => return acked,
                }
                acked.push(name);
            }
            acked
        }
    };
    let (a, b, c) = tokio::join!(session(0), session(1), session(SESSIONS - 1));
    [a, b, c].concat().into_iter().collect()
}

#[test]
fn acknowledged_transactions_survive_a_crash_whole() {
    let mut lost_tail = 0;
    for seed in 0..1_000u64 {
        let mut rng = Entropy::new(seed);
        let disk = Disk::default();
        let mut acked = BTreeSet::new();
        for life in 0..2 {
            // Opening takes a few operations; a commit takes two.
            let ops = disk.0.lock().unwrap().ops;
            disk.0.lock().unwrap().dies_after = Some(ops + 12 + rng.below(40));
            acked.extend(common::run(work(&disk, life)));
            disk.crash(&mut rng);
        }
        let mut found: BTreeMap<String, u64> = BTreeMap::new();
        for (k, _) in common::run(async { dump(&open(&disk)).await }) {
            let (name, _) = k.rsplit_once('-').unwrap();
            *found.entry(name.to_string()).or_default() += 1;
        }
        for (name, n) in &found {
            assert_eq!(*n, ROWS, "seed {seed}: {name} is there in part");
        }
        for name in &acked {
            assert!(found.contains_key(name), "seed {seed}: {name} was lost");
        }
        lost_tail += usize::from(found.len() > acked.len());
    }
    assert!(lost_tail > 0, "no crash fell between a sync and its reply");
}
