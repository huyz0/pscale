//! About how many keys a range has, in memory and in files (AC-282, AC-283).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use cell::{Cell, small};
use common::{Disk, begin, key, open, run};
use pscale_store::{Store, Txn, Weight};
use pscale_txn::Isolation::{ReadCommitted, Serializable};

/// Rows with entries of three indexes each, `at_once` rows to a commit.
async fn fill(s: &Store, rows: std::ops::Range<u32>, at_once: usize) {
    let all: Vec<u32> = rows.collect();
    for some in all.chunks(at_once) {
        let t = begin(s, ReadCommitted);
        for i in some {
            t.write(&key(&format!("row{i:07}")), Some(&[7; 40]))
                .unwrap();
            for index in ["a", "b", "c"] {
                let spread = u64::from(*i) * 7_919 % 1_000_003;
                t.write(&key(&format!("{index}{spread:07}")), Some(b""))
                    .unwrap();
            }
        }
        t.commit().await.unwrap();
    }
}

async fn weigh(t: &Txn, from: &str, to: &str) -> Option<Weight> {
    let (from, to) = (key(from), key(to));
    t.weigh(Included(&from), Excluded(&to)).await
}

async fn check(s: &Store, rows: usize) {
    let t = begin(s, ReadCommitted);
    for kind in ["row", "a", "b", "c"] {
        let all = weigh(&t, kind, &format!("{kind}~")).await.unwrap();
        assert!(
            (rows / 2..rows * 2).contains(&all.keys),
            "{} of {rows} {kind}",
            all.keys
        );
        assert_eq!(all.own, 0);
    }
    let most = weigh(&t, "row0000100", "row0000200").await.unwrap().keys;
    assert!(most <= 2_048, "{most} of 100");
    assert_eq!(weigh(&t, "row2", "row1").await, Some(Weight::default()));
}

#[test]
fn a_weight_is_near_the_truth_whatever_else_was_written() {
    // One row to a commit, where each key's kind comes in turns, and many.
    for at_once in [1, 1_000] {
        let s = open(&Disk::default());
        run(async {
            fill(&s, 0..20_000, at_once).await;
            check(&s, 20_000).await;
        });
    }
}

#[test]
fn rows_in_files_and_in_memory_weigh_together() {
    let mut c = Cell::default();
    let s = c.open(small());
    run(async {
        fill(&s, 0..20_000, 1_000).await;
        c.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
        check(&s, 20_000).await;
        fill(&s, 20_000..40_000, 1_000).await;
        check(&s, 40_000).await;
    });
}

#[test]
fn own_writes_are_told_and_a_serializable_transaction_asks_nothing() {
    let s = open(&Disk::default());
    run(async {
        let t = begin(&s, ReadCommitted);
        for i in 0..5 {
            t.write(&key(&format!("row{i}")), Some(b"v")).unwrap();
        }
        assert_eq!(weigh(&t, "a", "b").await.unwrap().own, 0);
        assert_eq!(weigh(&t, "row1", "row3").await.unwrap().own, 2);
        let t = begin(&s, Serializable);
        assert_eq!(weigh(&t, "row", "row~").await, None);
    });
}
