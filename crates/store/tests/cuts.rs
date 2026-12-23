//! A scan cut into parts for several threads: together they read what one scan reads, with about
//! as many requests.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::collections::BTreeMap;
use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::time::Duration;

use cell::Cell;
use common::{Disk, begin, key, open, run};
use pscale_blob::Faults;
use pscale_sim::Entropy;
use pscale_store::{Chunk, PART_KEYS, Settings, Store, Txn};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// Any key of `n`, each once, in a scattered order.
fn scattered(n: u32) -> impl Iterator<Item = u32> {
    (0..n).map(move |i| (u64::from(i) * 7_919 % u64::from(n)) as u32)
}

fn row(i: u32) -> Vec<u8> {
    key(&format!("{i:07}"))
}

async fn fill(s: &Store, n: u32, value: usize) {
    let mut rng = Entropy::new(1);
    let keys: Vec<u32> = scattered(n).collect();
    for some in keys.chunks(10_000) {
        let t = begin(s, ReadCommitted);
        for i in some {
            let v: Vec<u8> = (0..value).map(|_| rng.below(256) as u8).collect();
            t.write(&row(*i), Some(&v)).unwrap();
        }
        t.commit().await.unwrap();
    }
}

async fn read(t: &Txn, from: Bound<&[u8]>, to: Bound<&[u8]>, mut chunk: Chunk) -> Rows {
    let view = t.view().unwrap();
    let mut rows = Rows::new();
    loop {
        t.scan(view, from, to, &mut chunk).await.unwrap();
        rows.extend((0..chunk.len()).map(|i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec())));
        if !chunk.more() {
            return rows;
        }
    }
}

/// The parts of `[from, to)`, one after the other, and how many they are.
async fn parts(t: &Txn, from: Bound<&[u8]>, to: Bound<&[u8]>) -> (Rows, usize) {
    let cuts = t.cuts(from, to).await;
    assert!(cuts.is_sorted_by(|a, b| a < b));
    let mut rows = Rows::new();
    let mut lo = from.map(<[u8]>::to_vec);
    for c in &cuts {
        let lower = lo.as_ref().map(Vec::as_slice);
        rows.extend(read(t, lower, Included(c), Chunk::whole()).await);
        lo = Excluded(c.clone());
    }
    let lower = lo.as_ref().map(Vec::as_slice);
    rows.extend(read(t, lower, to, Chunk::whole()).await);
    (rows, cuts.len() + 1)
}

async fn check(t: &Txn, from: Bound<&[u8]>, to: Bound<&[u8]>) -> usize {
    let whole = read(t, from, to, Chunk::new()).await;
    let (rows, n) = parts(t, from, to).await;
    assert!(rows == whole, "{} rows of {}", rows.len(), whole.len());
    n
}

const N: u32 = 6 * PART_KEYS as u32;

#[test]
fn the_parts_of_a_scan_are_the_scan() {
    let s = open(&Disk::default());
    run(async {
        fill(&s, N, 4).await;
        let t = begin(&s, RepeatableRead);
        let (lo, hi) = (key(""), key("~"));
        let all = (Included(&lo[..]), Excluded(&hi[..]));
        assert!((5..=7).contains(&check(&t, all.0, all.1).await));
        // Its own writes and what others commit meanwhile change nothing about that.
        for i in 0..100 {
            let at = i * (N / 100);
            t.write(&row(at), (i % 2 == 0).then_some(b"mine")).unwrap();
            t.write(&key(&format!("{at:07}+")), Some(b"new")).unwrap();
        }
        let other = begin(&s, ReadCommitted);
        other.write(&row(3), None).unwrap();
        other.commit().await.unwrap();
        check(&t, all.0, all.1).await;
        let mid = row(N / 2);
        assert!(check(&t, Excluded(&mid), all.1).await >= 2);
        assert!(check(&t, all.0, Included(&mid)).await >= 2);
        // One that was begun is ended where it stands, and another reads on from there.
        let (view, mut chunk) = (t.view().unwrap(), Chunk::new());
        t.scan(view, all.0, all.1, &mut chunk).await.unwrap();
        let last = chunk.last().unwrap().to_vec();
        let n = chunk.len();
        assert_eq!(chunk.row(n - 1).0, last);
        chunk.end();
        assert!(!chunk.more() && chunk.len() == n);
        let rest = read(&t, Excluded(&last), all.1, Chunk::new()).await;
        assert_eq!(
            n + rest.len(),
            read(&t, all.0, all.1, Chunk::new()).await.len()
        );
        // Short, empty, or upside down: whole.
        assert_eq!(
            check(&t, Included(&mid), Excluded(&row(N / 2 + 500))).await,
            1
        );
        assert_eq!(t.cuts(Included(&mid), Excluded(&mid)).await, [[0; 0]; 0]);
        assert_eq!(t.cuts(Included(&hi), Excluded(&lo)).await, [[0; 0]; 0]);
        assert_eq!(t.cuts(Unbounded, Excluded(&lo)).await, [[0; 0]; 0]);
        // What a serializable transaction reads is recorded in one piece.
        let t = begin(&s, Serializable);
        assert_eq!(t.cuts(all.0, all.1).await, [[0; 0]; 0]);
    });
}

/// A store whose files are of the size a node writes, with a cache too small to keep them.
fn node() -> (Cell, Settings) {
    let mut cell = Cell::default();
    cell.fold = pscale_fold::Settings::default();
    cell.cache_bytes = 4 << 20;
    (cell, Settings::default())
}

async fn fold(c: &Cell, s: &Store) {
    c.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
}

#[test]
fn a_cold_scan_in_parts_makes_the_requests_of_one() {
    let (mut cell, settings) = node();
    run(async {
        let (lo, hi) = (key(""), key("~"));
        let all = (Included(&lo[..]), Excluded(&hi[..]));
        // One run, then newer files that each meet all of it.
        for newer in 0..6 {
            let s = cell.open(settings.clone());
            fill(&s, if newer == 0 { 40_000 } else { 800 }, 1_000).await;
            fold(&cell, &s).await;
            drop(s);
            let mut gets = BTreeMap::new();
            let mut answers = Vec::new();
            for whole in [true, false] {
                let s = cell.open(settings.clone());
                let t = begin(&s, ReadCommitted);
                // Reads what the node knows of its files, which no scan is cut without.
                read(&t, Included(&row(1)), Included(&row(1)), Chunk::new()).await;
                let before = cell.served();
                if whole {
                    answers.push(read(&t, all.0, all.1, Chunk::new()).await);
                } else {
                    let (rows, n) = parts(&t, all.0, all.1).await;
                    assert!(n >= 5, "{n} parts over {newer} newer files");
                    answers.push(rows);
                }
                let after = cell.served();
                assert_eq!(after[3], before[3], "a LIST");
                gets.insert(whole, after[0] - before[0]);
            }
            assert!(answers[0].len() == 40_000 && answers[0] == answers[1]);
            let most = gets[&true] + gets[&true] / 4;
            assert!(gets[&false] <= most, "{newer} newer files: {gets:?}");
        }

        // Rows in memory over those in files.
        let s = cell.open(settings.clone());
        fill(&s, 30_000, 10).await;
        let t = begin(&s, ReadCommitted);
        assert!(check(&t, all.0, all.1).await >= 5);
    });
}

/// A part that reads ahead may fail on what nobody asks for: that alone ends no transaction.
#[test]
fn a_read_that_fails_leaves_its_transaction() {
    let (mut cell, settings) = node();
    run(async {
        let s = cell.open(settings.clone());
        fill(&s, 20_000, 1_000).await;
        fold(&cell, &s).await;
        drop(s);
        let s = cell.open(settings);
        let t = begin(&s, ReadCommitted);
        t.write(&key("mine"), Some(b"1")).unwrap();
        read(&t, Included(&row(1)), Included(&row(1)), Chunk::new()).await;
        cell.objects.set_faults(Faults {
            server_error: 1.0,
            ..Faults::NONE
        });
        let view = t.view().unwrap();
        let (from, to) = (row(15_000), row(16_000));
        let mut chunk = Chunk::whole();
        let r = t
            .scan(view, Included(&from), Included(&to), &mut chunk)
            .await;
        assert!(r.is_err());
        assert!(t.read(view, &row(18_000), |_| ()).await.is_err());
        cell.objects.set_faults(Faults::NONE);
        assert_eq!(t.commit().await, Ok(pscale_store::Ended::Committed));
    });
}
