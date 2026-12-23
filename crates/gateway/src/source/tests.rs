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

/// Whether every `step`-th of [`ROWS`] rows are looked up, not scanned; the transaction wrote those
/// from row `own` on itself.
fn looks_up(own: u32, step: usize, isolation: Isolation) -> bool {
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
        let mut beside = Beside::new(&Chunks::new(rows, view, all, None, None));
        let (mut keys, mut ends) = (Vec::new(), Vec::new());
        for i in (0..ROWS).step_by(step) {
            keys.extend(key(i));
            ends.push(keys.len());
        }
        match beside.plan(&keys, &ends, 0).unwrap() {
            0 => false,
            alone => alone == ends.len(),
        }
    })
}

#[test]
fn rows_far_apart_are_looked_up_whoever_wrote_them() {
    for own in [0, ROWS / 2, ROWS] {
        assert!(!looks_up(own, 1, Isolation::ReadCommitted), "{own}");
        assert!(!looks_up(own, 2, Isolation::ReadCommitted), "{own}");
        assert!(looks_up(own, 10, Isolation::ReadCommitted), "{own}");
        assert!(looks_up(own, 100, Isolation::ReadCommitted), "{own}");
    }
    assert!(looks_up(ROWS, 1, Isolation::Serializable));
}
