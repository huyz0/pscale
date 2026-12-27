//! How stretches of keys, and index entries alone, are read, over a store.

#[path = "../../../store/tests/common/mod.rs"]
pub(crate) mod common;

use std::ops::Bound;
use std::sync::Arc;

use pscale_catalog::entry::{index_entry, row_key};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::RowCursor;
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::row::encode;
use pscale_exec::types::{Datum, Field, SqlType};
use pscale_sql::IndexDef;
use pscale_txn::Isolation;

use super::beside::Beside;
use super::chunks::Chunks;
use super::found::Found;
use super::keys::{Gets, Indexed, Keys};
use super::{Cursor, InGroup};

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

/// All rows of `cursor`, by at most `max` at a time.
fn all_of(cursor: &mut dyn RowCursor, max: usize) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    loop {
        let mut some = Vec::new();
        cursor.rows(max, &mut some).unwrap();
        assert!(some.len() <= max);
        if some.is_empty() {
            return all;
        }
        all.extend(some.into_iter().map(<[u8]>::to_vec));
    }
}

/// The entries of [`ROWS`] rows that are not there, so that none can be looked up: read by an index that
/// has all that is wanted, from both ends, by few and by many, and in parts.
#[test]
fn entries_give_the_rows_they_cover_whichever_way_they_are_read() {
    let field = |name: &str| Field::new(name, SqlType::INT4, false);
    let table = TableRef {
        alias: None,
        id: 7,
        name: "t".into(),
        columns: ["id", "a", "b"].map(field).into(),
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
    };
    let index = IndexRef {
        id: 9,
        name: "t_a".into(),
        columns: vec![1],
        unique: false,
    };
    let def = IndexDef {
        id: 9,
        name: "t_a".into(),
        columns: vec![1],
        classes: Vec::new(),
        unique: false,
        moved: 0,
    };
    let store = common::open(&common::Disk::default());
    common::run(async {
        let t = common::begin(&store, Isolation::ReadCommitted);
        for i in 0..ROWS as i32 {
            let row = [i, i / 100, 0].map(Datum::Int4);
            let (mut own, mut entry, mut value) = (Vec::new(), Vec::new(), Vec::new());
            row_key(&mut own, 1, &table, &row).unwrap();
            index_entry(&mut entry, &mut value, 1, &table, &def, &row, &own).unwrap();
            t.write(&entry, Some(&value)).unwrap();
        }
        t.commit().await.unwrap();
        let t = common::begin(&store, Isolation::ReadCommitted);
        let view = t.view().unwrap();
        let rows = InGroup {
            txn: Arc::new(t),
            stop: Arc::default(),
            group: None,
        };
        let open = |wanted: [bool; 3]| {
            let all = (Bound::Unbounded, Bound::Unbounded);
            let entries = Chunks::new(rows.clone(), view, all, None, None);
            let held = MemoryBudget::new(1 << 20).reservation();
            let mut cursor = Indexed::new(entries, 0, held);
            assert!(!cursor.covers(&table, &index, &[true; 3]) && !cursor.lends());
            assert!(cursor.covers(&table, &index, &wanted) && cursor.lends());
            cursor
        };
        for wanted in [[true, true, false], [true, false, false], [false; 3]] {
            let row = |i: u32| {
                let of = [i as i32, i as i32 / 100, 0].map(Datum::Int4);
                let of = of.into_iter().zip(wanted);
                let of: Vec<_> = of.map(|(d, w)| if w { d } else { Datum::Null }).collect();
                let mut out = Vec::new();
                encode(&of, &table.columns, &mut out).unwrap();
                out
            };
            let mut want: Vec<_> = (0..ROWS).map(row).collect();
            for max in [1, 7, 1_024] {
                assert!(all_of(&mut open(wanted), max) == want, "{wanted:?} {max}");
            }
            let mut cursor = open(wanted);
            assert_eq!(cursor.next_row().unwrap(), Some(&want[0][..]));
            let mut some = Vec::new();
            cursor.rows(5, &mut some).unwrap();
            assert!(some == want[1..6]);
            // What was read of the chunk at hand ends the cursor; the parts go on from there.
            let mut parts: Vec<Cursor> = cursor.split().unwrap();
            assert!(parts.len() > 1);
            let mut found = all_of(&mut cursor, 1_024);
            for part in &mut parts {
                found.extend(all_of(part.as_mut(), 1_024));
            }
            assert!(found == want[6..], "{wanted:?}");
            want.reverse();
            for max in [1, 7, 1_024] {
                let mut cursor = open(wanted);
                cursor.turn().unwrap();
                assert!(all_of(&mut cursor, max) == want, "{wanted:?} {max} back");
            }
        }
    });
}

/// Rows that are not there, made of the keys that a search finds, the second column of the key first.
#[test]
fn keys_give_the_rows_that_a_search_is_sure_of() {
    let field = |name: &str| Field::new(name, SqlType::INT4, false);
    let table = TableRef {
        scan: 0,
        heap: 0,
        short: None,
        alias: None,
        id: 7,
        name: "t".into(),
        columns: ["a", "b", "c"].map(field).into(),
        primary_key: vec![1, 0],
    };
    let store = common::open(&common::Disk::default());
    common::run(async {
        let t = common::begin(&store, Isolation::ReadCommitted);
        let view = t.view().unwrap();
        let rows = InGroup {
            txn: Arc::new(t),
            stop: Arc::default(),
            group: None,
        };
        let of = |i: i32| [i % 10, i / 10, 0].map(Datum::Int4);
        let keys: Vec<Vec<u8>> = (0..3_000)
            .map(|i| {
                let mut key = Vec::new();
                row_key(&mut key, 1, &table, &of(i)).unwrap();
                key
            })
            .collect();
        let open = |sure: bool| {
            let keys = Keys::whole(keys.iter().rev().map(Vec::as_slice)).unwrap();
            let held = MemoryBudget::new(1 << 20).reservation();
            Gets::new(keys, Found::known(rows.clone(), view, held)).sure(sure)
        };
        for wanted in [[true, true, false], [true, false, false], [false; 3]] {
            let row = |i: i32| {
                let of = of(i).into_iter().zip(wanted);
                let of: Vec<_> = of.map(|(d, w)| if w { d } else { Datum::Null }).collect();
                let mut out = Vec::new();
                encode(&of, &table.columns, &mut out).unwrap();
                out
            };
            let mut want: Vec<_> = (0..3_000).map(row).collect();
            for max in [1, 7, 1_024] {
                let mut cursor = open(true);
                assert!(!cursor.knows(&table, &[true; 3]) && !cursor.lends());
                assert!(cursor.knows(&table, &wanted) && cursor.lends());
                assert!(all_of(&mut cursor, max) == want, "{wanted:?} {max}");
            }
            let mut cursor = open(true);
            assert!(cursor.knows(&table, &wanted));
            assert_eq!(cursor.next_row().unwrap(), Some(&want[0][..]));
            assert!(all_of(&mut cursor, 5) == want[1..], "{wanted:?}");
            want.reverse();
            let mut cursor = open(true);
            cursor.turn().unwrap();
            assert!(cursor.knows(&table, &wanted));
            assert!(all_of(&mut cursor, 1_024) == want, "{wanted:?} back");
            // Else they are looked for, in vain.
            let mut cursor = open(false);
            assert!(!cursor.knows(&table, &wanted) && !cursor.lends());
            assert!(all_of(&mut cursor, 7).is_empty());
        }
    });
}
