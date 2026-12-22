//! Power loss at every step of a commit: what was acknowledged is there whole, nothing is there
//! in part, and what was refused for certain is not there.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use common::{Commit, Disk, begin_with, dump, key, open, poll};
use pscale_sim::Entropy;
use pscale_store::{Ended, Limits, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;

const SESSIONS: u64 = 3;
const ROWS: u64 = 4;

/// What the sessions were told, by transaction.
#[derive(Default)]
struct Told {
    acked: BTreeSet<String>,
    refused: BTreeSet<String>,
    unknown: usize,
}

impl Told {
    fn file(&mut self, name: String, r: Result<Ended, StoreError>) {
        match r {
            Ok(e) => {
                assert_eq!(e, Ended::Committed);
                self.acked.insert(name);
            }
            Err(StoreError::Unknown) => self.unknown += 1,
            Err(_) => {
                self.refused.insert(name);
            }
        }
    }
}

/// A commit of `ROWS` rows named `<name>-<row>`, `None` once the store stopped.
fn start(s: &Store, name: &str, bytes: usize) -> Option<Commit> {
    let t = begin_with(s, ReadCommitted, Limits::default()).ok()?;
    let v = vec![b'v'; bytes];
    for r in 0..ROWS {
        t.write(&key(&format!("{name}-{r}")), Some(&v)).ok()?;
    }
    Some(Box::pin(async move { t.commit().await }))
}

/// Sessions commit one after another, and while each flush is on its way more commits arrive,
/// so windows hold several and the next one is open when the power goes.
async fn work(disk: &Disk, life: u64, joining: u64) -> Told {
    let s = open(disk);
    let told = Arc::new(Mutex::new(Told::default()));
    let joined: Arc<Mutex<Vec<(String, Commit)>>> = Arc::default();
    let (s2, joined2, mut n) = (s.clone(), joined.clone(), 0);
    disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
        for _ in 0..joining {
            n += 1;
            let name = format!("{life}.joined-{n}");
            let mut c = start(&s2, &name, 100).expect("it serves while it flushes");
            assert_eq!(poll(&mut c), None, "acknowledged before its flush");
            joined2.lock().unwrap().push((name, c));
        }
    }));
    let session = |n: u64| {
        let (s, told, joined) = (s.clone(), told.clone(), joined.clone());
        async move {
            for i in 0..6u64 {
                let name = format!("{life}.{n}-{i}");
                let Some(c) = start(&s, &name, (i * 900) as usize) else {
                    return;
                };
                tokio::task::yield_now().await;
                let r = c.await;
                told.lock().unwrap().file(name, r);
                // Those that joined are awaited every other time, so some flushes find none.
                let others = match i % 2 {
                    0 => std::mem::take(&mut *joined.lock().unwrap()),
                    _ => Vec::new(),
                };
                for (name, c) in others {
                    let r = c.await;
                    told.lock().unwrap().file(name, r);
                }
            }
        }
    };
    tokio::join!(session(0), session(1), session(SESSIONS - 1));
    disk.0.lock().unwrap().during_sync = None;
    let rest = std::mem::take(&mut *joined.lock().unwrap());
    for (name, c) in rest {
        let r = c.await;
        told.lock().unwrap().file(name, r);
    }
    drop(s);
    std::mem::take(&mut *told.lock().unwrap())
}

/// Runs a seed range; returns how often the end of the log was durable though nobody was told,
/// and how many commits were lost with their window still open.
fn seeds(range: std::ops::Range<u64>) -> (usize, usize) {
    let (mut told_nobody, mut lost_open) = (0, 0);
    for seed in range {
        let mut rng = Entropy::new(seed);
        let disk = Disk::default();
        let mut told = Told::default();
        for life in 0..2 {
            // Opening takes a few operations; a flush takes two.
            let ops = disk.0.lock().unwrap().ops;
            disk.0.lock().unwrap().dies_after = Some(ops + 12 + rng.below(40));
            let t = common::run(work(&disk, life, rng.below(3)));
            told.acked.extend(t.acked);
            told.refused.extend(t.refused);
            told.unknown += t.unknown;
            disk.crash(&mut rng);
        }
        let mut found: BTreeMap<String, u64> = BTreeMap::new();
        for (k, _) in common::run(async { dump(&open(&disk)).await }) {
            let (name, _) = k.rsplit_once('-').unwrap();
            *found.entry(name.to_string()).or_default() += 1;
        }
        for (name, n) in &found {
            assert_eq!(*n, ROWS, "seed {seed}: {name} is there in part");
            assert!(!told.refused.contains(name), "seed {seed}: {name} refused");
        }
        for name in &told.acked {
            assert!(found.contains_key(name), "seed {seed}: {name} was lost");
        }
        let extra = found.len() - told.acked.len();
        told_nobody += usize::from(extra > 0);
        lost_open += told.unknown - extra;
    }
    (told_nobody, lost_open)
}

fn whole(range: std::ops::Range<u64>) {
    let (told_nobody, lost_open) = seeds(range);
    assert!(
        told_nobody > 0,
        "no crash fell between a sync and its reply"
    );
    assert!(
        lost_open > 250,
        "few crashes met several commits: {lost_open}"
    );
}

#[test]
fn acknowledged_transactions_survive_a_crash_whole() {
    whole(0..250);
}

#[test]
fn acknowledged_transactions_survive_a_crash_whole_seeds_250_to_500() {
    whole(250..500);
}

#[test]
fn acknowledged_transactions_survive_a_crash_whole_seeds_500_to_750() {
    whole(500..750);
}

#[test]
fn acknowledged_transactions_survive_a_crash_whole_seeds_750_to_1000() {
    whole(750..1_000);
}
