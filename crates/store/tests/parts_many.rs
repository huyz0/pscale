//! Many keys looked up together in groups that other nodes lead (AC-259), and many short
//! ranges (AC-291).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use common::run;
use pscale_store::{Chunk, KeyRange, LOOKUPS};
use pscale_txn::Isolation::ReadCommitted;
use std::ops::Bound;

use spanning::{apart, begin, key};

#[test]
fn many_keys_are_looked_up_on_another_node_as_here() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = |g, i: usize| key(g, format!("{i:03}"));
        for g in [2, 1] {
            let t = begin(&w, leaders[0], ReadCommitted);
            for len in [100, 100_000] {
                let write = async {
                    let at = t.at(g).await.unwrap();
                    for i in 0..60 {
                        at.write(&k(g, i), Some(&vec![i as u8; len])).await.unwrap();
                    }
                };
                w.until(write).await;
                let read = async {
                    let v = t.view().unwrap();
                    let at = t.at(g).await.unwrap();
                    let mut c = Chunk::new();
                    // The last first, and some of no row.
                    let keys: Vec<_> = (0..LOOKUPS + 5).rev().map(|i| k(g, i)).collect();
                    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
                    let (mut from, mut rows, mut looked) = (0, 60, Vec::new());
                    while from < keys.len() {
                        let n = at.read_many(v, &keys[from..], &mut c).await.unwrap();
                        for i in 0..c.len() {
                            rows -= 1;
                            assert!(c.row(i) == (&k(g, rows)[..], &vec![rows as u8; len][..]));
                        }
                        looked.push(n);
                        from += n;
                    }
                    assert_eq!(rows, 0);
                    // A message has room for two megabytes and the row that ends it.
                    let want = if len == 100 {
                        vec![64, 5]
                    } else {
                        vec![30, 21, 18]
                    };
                    assert_eq!(looked, want, "group {g}");
                    assert_eq!(at.read_many(v, &[], &mut c).await, Ok(0));
                    assert!(c.is_empty());
                };
                w.until(read).await;
            }
        }
    });
}

#[test]
fn many_ranges_are_read_on_another_node_as_here() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = |g, i: usize, j: usize| key(g, format!("{i:03}.{j}"));
        for g in [2, 1] {
            let t = begin(&w, leaders[0], ReadCommitted);
            // Range `i` has `i % 4` rows, but for one that is a scan's.
            let rows = |i: usize| if i == 40 { 2_500 } else { i % 4 };
            let write = async {
                let at = t.at(g).await.unwrap();
                for i in 0..70 {
                    for j in 0..rows(i) {
                        at.write(&k(g, i, j), Some(&[i as u8, j as u8]))
                            .await
                            .unwrap();
                    }
                }
            };
            w.until(write).await;
            let read = async {
                let v = t.view().unwrap();
                let at = t.at(g).await.unwrap();
                let of =
                    |i| KeyRange::new(&key(g, format!("{i:03}.")), &key(g, format!("{i:03}/")));
                let ranges: Vec<_> = (0..LOOKUPS + 6).map(of).collect();
                let mut c = Chunk::new();
                // Writes come in order with the first scan after them.
                let (from, to) = (k(g, 0, 0), k(g, 1, 0));
                at.scan(v, Bound::Included(&from), Bound::Excluded(&to), &mut c)
                    .await
                    .unwrap();
                for (from, n) in [(0, 40), (40, 0), (41, 29), (3, 37), (70, 0)] {
                    let read = at.scan_many(v, &ranges[from..], &mut c).await.unwrap();
                    assert_eq!(read, n, "group {g} from {from}");
                    let mut want: Vec<_> = (from..from + n)
                        .flat_map(|i| {
                            (0..rows(i)).map(move |j| (k(g, i, j), vec![i as u8, j as u8]))
                        })
                        .collect();
                    want.sort();
                    let got = (0..c.len()).map(|i| (c.row(i).0.to_vec(), c.row(i).1.to_vec()));
                    assert!(got.eq(want), "group {g} from {from}");
                }
                let few: Vec<_> = (0..LOOKUPS + 6).filter(|i| *i != 40).map(of).collect();
                assert_eq!(at.scan_many(v, &few, &mut c).await, Ok(LOOKUPS));
            };
            w.until(read).await;
        }
    });
}
