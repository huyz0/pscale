//! What only the inside shows of the work on files.

use std::time::Duration;

use pscale_txn::{BeginOptions, Isolation};

use crate::{Limits, Store};

#[path = "../../tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../tests/common/mod.rs"]
mod common;

/// A store of the cell whose one row was folded and is all told.
async fn at_rest(cell: &mut cell::Cell) -> Store {
    let s = cell.open(cell::small());
    let o = BeginOptions::new(Isolation::ReadCommitted);
    let t = s.begin(o, Limits::default()).unwrap();
    t.write(&common::key("k"), Some(b"v")).unwrap();
    t.commit().await.unwrap();
    drop(t);
    cell.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
    assert_eq!(s.memory_bytes().unwrap(), 0, "records were logged");
    s
}

#[test]
fn a_record_whose_outcome_is_told_is_waited_for_no_more() {
    common::run(async {
        let s = at_rest(&mut cell::Cell::default()).await;
        assert!(s.lock().sessions.is_empty());
    });
}

/// A compaction the log refused leaves no other trace: nothing is unfolded, claimed or retired.
#[test]
fn a_bucket_whose_last_round_failed_has_work() {
    common::run(async {
        let s = at_rest(&mut cell::Cell::default()).await;
        assert!(s.work_on(7).is_none());
        s.0.files.pace(7, |p| p.failures = 1);
        assert!(s.work_on(7).is_some());
    });
}
