//! How stretches of keys are read, over a store.

#[path = "../../../store/tests/common/mod.rs"]
mod common;

use std::ops::Bound;
use std::sync::Arc;

use pscale_txn::Isolation;

use super::InGroup;
use super::beside::Beside;
use super::chunks::Chunks;

const ROWS: u32 = 40_000;

/// Whether every `step`-th of [`ROWS`] rows are looked up, not scanned, from the first on and from the
/// last one back; the transaction wrote those from row `own` on itself.
fn looks_up(own: u32, step: usize, isolation: Isolation) -> [bool; 2] {
    let store = common::open(&common::Disk::default());
    let key = |i: u32| common::key(&format!("{i:08}"));
    common::run(async {
        let t = common::begin(&store, Isolation::ReadCommitted);
        (0..own).for_each(|i| t.write(&key(i), Some(b"row")).unwrap());
        t.commit().await.unwrap();
        let t = common::begin(&store, isolation);
        (own..ROWS).for_each(|i| t.write(&key(i), Some(b"row")).unwrap());
        let view = t.view().unwrap();
        let rows = InGroup {
            txn: Arc::new(t),
            stop: Arc::default(),
            group: None,
        };
        let all = (Bound::Unbounded, Bound::Unbounded);
        let entries = Chunks::new(rows, view, all, None, None);
        let up: Vec<_> = (0..ROWS).step_by(step).map(key).collect();
        let down = up.iter().rev().cloned().collect();
        [up, down].map(|all: Vec<Vec<u8>>| {
            let ends: Vec<_> = (1..=all.len()).map(|n| n * all[0].len()).collect();
            let alone = Beside::new(&entries).plan(&all.concat(), &ends, 0).unwrap();
            assert!(alone == 0 || alone == ends.len());
            alone > 0
        })
    })
}

#[test]
fn rows_far_apart_are_looked_up_whoever_wrote_them() {
    let usual = Isolation::ReadCommitted;
    for own in [0, ROWS / 2, ROWS] {
        assert_eq!(looks_up(own, 1, usual), [false, false], "{own}");
        // One that goes backwards may pass fewer rows.
        assert_eq!(looks_up(own, 2, usual), [false, true], "{own}");
        assert_eq!(looks_up(own, 10, usual), [true, true], "{own}");
        assert_eq!(looks_up(own, 100, usual), [true, true], "{own}");
    }
    assert_eq!(looks_up(ROWS, 1, Isolation::Serializable), [true, true]);
}
