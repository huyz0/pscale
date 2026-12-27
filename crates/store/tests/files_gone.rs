//! Deleted rows in files, in the way of a scan: the first one reads the blocks they lie in, the next ones
//! go around them (AC-605).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::ops::Bound::{Included, Unbounded};
use std::time::Duration;

use cell::Cell;
use common::{begin, key, run};
use pscale_store::{Chunk, Settings, Store};
use pscale_txn::Isolation::ReadCommitted;

const ROWS: u32 = 20_000;
const TAKEN: u32 = 19_000;

fn row(i: u32) -> Vec<u8> {
    key(&format!("{i:05}"))
}

async fn fold(c: &Cell, s: &Store) {
    c.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
}

/// The first row, in a transaction of its own, and the GETs it took.
async fn first(c: &Cell, s: &Store) -> (Vec<u8>, u64) {
    let before = c.served()[0];
    let t = begin(s, ReadCommitted);
    let view = t.view().unwrap();
    let mut chunk = Chunk::new();
    let from = key("");
    loop {
        let scan = t.scan(view, Included(&from), Unbounded, &mut chunk);
        scan.await.unwrap();
        if !chunk.is_empty() {
            return (chunk.row(0).0.to_vec(), c.served()[0] - before);
        }
        assert!(chunk.more());
    }
}

/// The GETs of looks at the first row, one after the other, with all but the last thousand rows deleted.
async fn looks(noted: u32) -> Vec<u64> {
    let mut cell = Cell::default();
    // Room for a scan's blocks and for no table.
    cell.cache_bytes = 256 << 10;
    // No merge takes the deleted rows away.
    cell.fold.policy.l0_ratio_pct = 1_000_000;
    cell.fold.policy.l0_merge_files = 9;
    let mut settings = Settings::default();
    settings.txn.dead_rows_noted = noted;
    let s = cell.open(settings);
    let t = begin(&s, ReadCommitted);
    for i in 0..ROWS {
        // Bytes that don't compress.
        let v = (0..12).map(|n| (i ^ n).wrapping_mul(2_654_435_761).rotate_left(n));
        let v: Vec<u8> = v.flat_map(u32::to_le_bytes).collect();
        t.write(&row(i), Some(&v)).unwrap();
    }
    t.commit().await.unwrap();
    fold(&cell, &s).await;
    let t = begin(&s, ReadCommitted);
    for i in 0..TAKEN {
        t.write(&row(i), None).unwrap();
    }
    t.commit().await.unwrap();
    fold(&cell, &s).await;
    assert_eq!(s.memory_bytes().unwrap(), 0);

    let mut gets = Vec::new();
    for _ in 0..3 {
        let (k, n) = first(&cell, &s).await;
        assert_eq!(k, row(TAKEN));
        gets.push(n);
    }
    // One that is put there again is the first.
    let t = begin(&s, ReadCommitted);
    t.write(&row(TAKEN / 2), Some(b"again")).unwrap();
    t.commit().await.unwrap();
    assert_eq!(first(&cell, &s).await.0, row(TAKEN / 2));
    gets
}

#[test]
fn deleted_rows_in_files_are_read_once() {
    run(async {
        let gets = looks(64).await;
        assert!(gets[0] > 500, "{gets:?}");
        assert!(gets[1] * 10 < gets[0] && gets[2] == gets[1], "{gets:?}");
        // Without it each look reads all of them.
        let all = looks(0).await;
        assert!(all.iter().all(|n| *n + 10 > gets[0]), "{all:?}");
    });
}
