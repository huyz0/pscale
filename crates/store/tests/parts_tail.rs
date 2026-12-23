//! The last keys of a range that another node may have, and about how many it has.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::ops::Bound::{Excluded, Included};

use common::run;
use pscale_store::Ended;
use pscale_txn::Isolation::ReadCommitted;
use spanning::{apart, begin, key};

/// Where the last keys of a range begin, asked where the rows are and from another node.
#[test]
fn a_tail_of_another_nodes_rows_is_as_here() {
    run(async {
        let (mut w, leaders) = apart(3);
        // Group 1 is led where the transaction runs, group 2 elsewhere.
        for group in [1, 2] {
            let k = |i: usize| key(group, format!("{i:03}"));
            let t = begin(&w, leaders[0], ReadCommitted);
            let fill = async {
                t.view().unwrap();
                let at = t.at(group).await.unwrap();
                for i in 0..100 {
                    at.write(&k(i), Some(b"v")).await.unwrap();
                }
            };
            w.until(fill).await;
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            let t = begin(&w, leaders[0], ReadCommitted);
            let ask = async {
                t.view().unwrap();
                let at = t.at(group).await.unwrap();
                // One it wrote itself counts as the others do.
                at.write(&k(100), Some(b"own")).await.unwrap();
                let (from, all, few) = (k(0), k(101), k(50));
                let tail = async |to: &[u8], keys| {
                    at.tail(Included(&from), Excluded(to), keys).await.unwrap()
                };
                assert_eq!(tail(&few, 10).await, Some(k(40)));
                assert_eq!(tail(&all, 1).await, Some(k(100)));
                assert_eq!(tail(&few, 51).await, None, "there are fewer");
                assert_eq!(tail(&from, 1).await, None, "nothing is in it");
                let weight = at.weigh(Included(&from), Excluded(&all)).await.unwrap();
                let weight = weight.unwrap();
                assert!(weight.keys <= 2_048 && weight.own == 1, "{weight:?}");
            };
            w.until(ask).await;
            t.rollback();
        }
    });
}
