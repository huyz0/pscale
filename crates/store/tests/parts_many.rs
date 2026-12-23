//! Many keys looked up together in groups that other nodes lead (AC-259).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use common::run;
use pscale_store::{Chunk, LOOKUPS};
use pscale_txn::Isolation::ReadCommitted;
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
