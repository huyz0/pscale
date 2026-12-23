//! Scans of rows in groups that other nodes lead.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_store::{Chunk, Ended, PART_KEYS};
use pscale_txn::Isolation::ReadCommitted;
use spanning::{apart, begin, begun, key};

#[test]
fn a_scan_of_another_nodes_rows_comes_in_chunks() {
    run(async {
        let (mut w, leaders) = apart(3);
        const N: usize = 3_000;
        let k = |i: usize| key(2, format!("{i:05}"));
        let t = begin(&w, leaders[0], ReadCommitted);
        let fill = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..N {
                at.write(&k(i), Some(&[i as u8; 100])).await.unwrap();
            }
        };
        w.until(fill).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        let t = begin(&w, leaders[0], ReadCommitted);
        for latest in [false, true] {
            let scan = async {
                let v = t.view().unwrap();
                let at = t.at(2).await.unwrap();
                let mut c = Chunk::new();
                let (from, to) = (k(1), k(N - 1));
                let (from, to) = (Included(&from[..]), Excluded(&to[..]));
                let mut rows = 1;
                loop {
                    let r = match latest {
                        false => at.scan(v, from, to, &mut c).await,
                        true => at.scan_latest(from, to, &mut c).await,
                    };
                    r.unwrap();
                    assert!(c.len() <= 1_024);
                    for i in 0..c.len() {
                        assert_eq!(c.row(i), (&k(rows)[..], &[rows as u8; 100][..]));
                        rows += 1;
                    }
                    if !c.more() {
                        break;
                    }
                    if rows > N / 2 {
                        // A portal that rests, and one that goes elsewhere in between.
                        c.rest();
                    } else {
                        c.pause();
                    }
                    at.read(v, &k(5), |_| ()).await.unwrap();
                }
                assert_eq!(rows, N - 1);
                // There is no more to get.
                at.scan(v, from, to, &mut c).await.unwrap();
                assert!(c.is_empty());
            };
            w.until(scan).await;
        }
    });
}

/// Rows sent to the session's node keep no page of the cache where they were read, nor does the
/// scan of those that follow, which goes on all the same.
#[test]
fn a_scan_served_to_another_node_holds_no_page_between_its_chunks() {
    run(async {
        let (mut w, leaders) = (0..200)
            .map(|seed| {
                let mut w = World::new(seed, 3, 2);
                w.settings = cell::small();
                w.cell = Some(cell::Cell::default());
                begun(w)
            })
            .find(|(_, leaders)| leaders[0] != leaders[1])
            .expect("a seed");
        const N: usize = 3_000;
        let k = |i: usize| key(2, format!("{i:05}"));
        let t = begin(&w, leaders[0], ReadCommitted);
        let fill = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..N {
                at.write(&k(i), Some(&[i as u8; 100])).await.unwrap();
            }
        };
        w.until(fill).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        let there = w.store(leaders[1], 2);
        for _ in 0..3 {
            w.run(Duration::from_secs(61));
            w.until(there.maintain()).await.unwrap();
        }
        let t = begin(&w, leaders[0], ReadCommitted);
        let caches = w.cell.as_ref().unwrap().caches.clone();
        let mut unlinked = 0;
        let scan = async {
            let v = t.view().unwrap();
            let mut c = Chunk::new();
            let (from, to) = (k(0), k(N));
            let (from, to) = (Included(&from[..]), Excluded(&to[..]));
            let at = t.at(2).await.unwrap();
            let mut seen = 0;
            loop {
                at.scan(v, from, to, &mut c).await.unwrap();
                assert!((0..c.len()).all(|i| c.row(i).1 == [(seen + i) as u8; 100]));
                seen += c.len();
                // The next chunk, asked for ahead, is read there.
                tokio::time::sleep(Duration::from_millis(1)).await;
                let revoked: Vec<_> = caches.iter().map(|c| c.revoke(spanning::DB)).collect();
                unlinked += revoked.iter().map(|r| r.unlinked_entries).sum::<u64>();
                assert!(revoked.iter().all(|r| r.pinned == 0), "{revoked:?}");
                if !c.more() {
                    break;
                }
            }
            assert_eq!(seen, N);
        };
        w.until(scan).await;
        assert!(unlinked > 0);
    });
}

/// Rows changed between two chunks of the newest rows are in the second as they are by then.
#[test]
fn a_scan_of_the_newest_rows_asks_for_none_ahead() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = |i: u8| key(2, [i]);
        let t = begin(&w, leaders[0], ReadCommitted);
        let scan = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..4 {
                at.write(&k(i), Some(&[0; Chunk::BYTES])).await.unwrap();
            }
            let (from, to, mut c) = (k(0), k(9), Chunk::new());
            let of = (Included(&from[..]), Excluded(&to[..]));
            at.scan_latest(of.0, of.1, &mut c).await.unwrap();
            let next = c.len() as u8;
            assert!(c.more() && next < 4);
            at.write(&k(next), Some(b"new")).await.unwrap();
            at.scan_latest(of.0, of.1, &mut c).await.unwrap();
            assert!(c.row(0) == (&k(next)[..], &b"new"[..]));
        };
        w.until(scan).await;
    });
}

/// A scan is cut for several threads where the transaction's own group has the rows. Those of
/// another are read by one.
#[test]
fn a_scan_is_cut_in_its_own_group_only() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        // A row of the other group is a round trip.
        let rows = [(1, 3 * PART_KEYS as u32), (2, 50)];
        let writes = async {
            t.view().unwrap();
            for (g, n) in rows {
                let at = t.at(g).await.unwrap();
                for i in 0..n {
                    let k = key(g, i.to_be_bytes());
                    at.write(&k, Some(b"v")).await.unwrap();
                }
            }
        };
        w.until(writes).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        // Each group files its rows after that.
        w.run(Duration::from_millis(400));
        let t = begin(&w, leaders[0], ReadCommitted);
        let cuts = async {
            t.view().unwrap();
            let mut all = Vec::new();
            for (g, _) in rows {
                let (lo, hi) = (key(g, ""), key(g + 1, ""));
                let at = t.at(g).await.unwrap();
                all.push(at.cuts(Included(&lo), Excluded(&hi)).await.len());
            }
            all
        };
        let cuts = w.until(cuts).await;
        assert!((2..=3).contains(&cuts[0]) && cuts[1] == 0, "{cuts:?}");
    });
}
