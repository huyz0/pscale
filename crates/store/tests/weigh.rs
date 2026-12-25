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
    // 11 bytes of key and 40 of value, or a key alone. Files have them compressed.
    let size = async |kind: &str| {
        let (from, to) = (key(kind), key(&format!("{kind}~")));
        let size = t.size(Included(&from), Excluded(&to)).await;
        size.unwrap() as usize / rows
    };
    let (row, entry) = (size("row").await, size("a").await);
    assert!((10..80).contains(&row), "{row} bytes a row");
    assert!((4..40).contains(&entry) && entry < row, "{entry} an entry");
    let none = t.size(Included(&key("x")), Excluded(&key("y"))).await;
    assert!(none.unwrap() < 4_096);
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
        assert!(t.size(Included(b"row"), Excluded(b"row~")).await.is_ok());
    });
}

async fn size(t: &Txn, from: &str, to: &str) -> u64 {
    let (from, to) = (key(from), key(to));
    t.size(Included(&from), Excluded(&to)).await.unwrap()
}

/// A leader that began anew knows no files yet, and nobody has read a row.
#[test]
fn a_size_is_told_after_a_restart() {
    let mut c = Cell::default();
    let s = c.open(small());
    run(async {
        fill(&s, 0..20_000, 1_000).await;
        c.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
    });
    let before = run(async { size(&begin(&s, ReadCommitted), "row", "row~").await });
    drop(s);
    let s = c.open(small());
    run(async {
        let t = begin(&s, ReadCommitted);
        assert_eq!(size(&t, "row", "row~").await, before);
        assert!(before > 0);
    });
}

/// Ranges far shorter than a block: each is off by less than one, and all of them as one are right.
#[test]
fn short_ranges_in_files_are_right_to_a_block() {
    let mut c = Cell::default();
    let s = c.open(small());
    run(async {
        let t = begin(&s, ReadCommitted);
        for table in 0..200 {
            for row in 0..10 * u32::from(table != 100) {
                let k = key(&format!("{table:03}/{row}"));
                t.write(&k, Some(&[row as u8; 40])).unwrap();
            }
        }
        t.commit().await.unwrap();
        c.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
        let t = begin(&s, ReadCommitted);
        for table in 0..200 {
            let one = size(&t, &format!("{table:03}/"), &format!("{table:03}~")).await;
            assert!(one < 8_192, "{one} of table {table}");
        }
        let all = size(&t, "000", "999").await;
        assert!((10_000..150_000).contains(&all), "{all}");
    });
}
