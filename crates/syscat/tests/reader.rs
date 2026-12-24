//! Every way to read a system table finds the same rows: recorded ones, and those made of a
//! database's own objects.

mod support;

use pscale_catalog::Snapshot;
use pscale_exec::batch::Column;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{KeyEnd, RowCursor};
use pscale_exec::plan::TableRef;
use pscale_exec::row::decode_into;
use pscale_exec::types::{Datum, Field};
use pscale_sql::plan::table_ref;
use pscale_syscat::{Directory, Reader, is_built_in, is_system, rows, table, view};

fn system(name: &str) -> TableRef {
    table_ref(&table("pg_catalog", name).unwrap()).unwrap()
}

/// The rows a cursor gives.
fn all(mut c: Box<dyn RowCursor + Send>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(r) = c.next_row().unwrap() {
        out.push(r.to_vec());
    }
    assert!(c.next_row().unwrap().is_none());
    out
}

/// The values of a row.
fn decode(bytes: &[u8], t: &TableRef) -> Vec<Datum> {
    let empty = |c: &Field| Column::with_capacity(c.ty, 1).unwrap();
    let mut cols: Vec<Column> = t.columns.iter().map(empty).collect();
    decode_into(bytes, &t.columns, &vec![true; cols.len()], &mut cols).unwrap();
    cols.iter().map(|c| c.datum(0)).collect()
}

/// The first two columns of each row.
fn heads(t: &TableRef, rows: &[Vec<u8>]) -> Vec<[Datum; 2]> {
    let two = |r: &Vec<u8>| {
        let mut v = decode(r, t).into_iter();
        [v.next().unwrap(), v.next().unwrap()]
    };
    rows.iter().map(two).collect()
}

fn with(n: u32, budget: &MemoryBudget, f: impl FnOnce(&Reader<'_>, &Snapshot)) {
    let (catalog, directory) = (support::catalog(n), Directory::new("db", "ann"));
    let reader = Reader {
        catalog: &catalog,
        directory: &directory,
        db: 5,
        budget,
    };
    f(&reader, &catalog);
}

#[test]
fn a_scan_a_range_a_probe_and_a_get_agree() {
    with(20, &MemoryBudget::new(1 << 24), |r, _| {
        for name in [
            "pg_class",
            "pg_attribute",
            "pg_index",
            "pg_attrdef",
            "pg_type",
        ] {
            let t = system(name);
            let scanned = all(r.scan(&t).unwrap());
            assert!(scanned.len() >= 20, "{name}: {}", scanned.len());
            let keys: Vec<Vec<Datum>> = scanned
                .iter()
                .map(|row| {
                    let v = decode(row, &t);
                    t.primary_key.iter().map(|&c| v[c].clone()).collect()
                })
                .collect();
            assert_eq!(all(r.range(&t, None, None).unwrap()), scanned);
            // Backwards and twice, and one that is not there.
            let mut asked: Vec<_> = keys.iter().rev().chain(&keys).cloned().collect();
            asked.push(vec![Datum::Oid(4_000_000_000)]);
            assert_eq!(all(r.probe(&t, &asked).unwrap()), scanned, "{name}");
            let mut got = Vec::new();
            for (k, row) in keys.iter().zip(&scanned).step_by(37) {
                assert!(r.get(&t, k, &mut got).unwrap());
                assert_eq!(&got, row);
                let end = |inclusive| {
                    Some(KeyEnd {
                        values: k,
                        inclusive,
                    })
                };
                let one = r.range(&t, end(true), end(true)).unwrap();
                assert_eq!(all(one), std::slice::from_ref(row));
                if k.len() > 1 {
                    continue;
                }
                let at = scanned.iter().position(|s| s == row).unwrap();
                assert_eq!(
                    all(r.range(&t, end(false), None).unwrap()),
                    scanned[at + 1..]
                );
                assert_eq!(all(r.range(&t, None, end(false)).unwrap()), scanned[..at]);
            }
            assert!(!r.get(&t, &asked[asked.len() - 1..][0], &mut got).unwrap());
            assert!(got.is_empty());
        }
    });
}

#[test]
fn a_cursor_turns_and_lends() {
    with(3, &MemoryBudget::new(1 << 24), |r, _| {
        let t = system("pg_class");
        let forwards = all(r.scan(&t).unwrap());
        let mut c = r.scan(&t).unwrap();
        c.turn().unwrap();
        assert!(c.lends());
        let mut backwards: Vec<Vec<u8>> = Vec::new();
        loop {
            let mut some = Vec::new();
            c.rows(100, &mut some).unwrap();
            assert!(some.len() <= 100);
            if some.is_empty() {
                break;
            }
            backwards.extend(some.iter().map(|r| r.to_vec()));
        }
        backwards.reverse();
        assert_eq!(backwards, forwards);
    });
}

#[test]
fn a_part_of_a_key_finds_the_rows_of_one_table() {
    with(20, &MemoryBudget::new(1 << 24), |r, _| {
        let t = system("pg_attribute");
        for (oid, n) in [(16_384, 10), (16_385, 1), (16_386, 2), (1259, 39), (9, 0)] {
            let key = vec![Datum::Oid(oid)];
            let found = all(r.probe(&t, std::slice::from_ref(&key)).unwrap());
            assert_eq!(found.len(), n, "{oid}");
            assert!(heads(&t, &found).iter().all(|h| h[0] == key[0]));
            let end = Some(KeyEnd {
                values: &key,
                inclusive: true,
            });
            assert_eq!(all(r.range(&t, end, end).unwrap()), found);
        }
    });
}

#[test]
fn rows_that_are_made_are_paid_for() {
    let budget = MemoryBudget::new(20_000);
    with(200, &budget, |r, _| {
        let t = system("pg_attribute");
        assert!(r.scan(&t).is_err());
        assert_eq!(budget.used(), 0);
        // A few are not many.
        let c = r.probe(&t, &[vec![Datum::Oid(16_384)]]).unwrap();
        assert!(budget.used() > 0);
        drop(c);
        assert_eq!(budget.used(), 0);
        // Those every database has are the process's.
        assert!(r.scan(&system("pg_proc")).is_err() || budget.used() < 20_000);
    });
}

#[test]
fn sizes_are_about_what_there_is() {
    with(100, &MemoryBudget::new(1 << 24), |r, c| {
        for name in [
            "pg_class",
            "pg_attribute",
            "pg_index",
            "pg_proc",
            "pg_authid",
            "pg_depend",
        ] {
            let t = system(name);
            let there = all(r.scan(&t).unwrap()).len() as f64;
            let said = rows(t.id as u32, c).unwrap();
            assert!(
                said < 2.0 * there + 1.0 && there < 2.0 * said,
                "{name} {said} {there}"
            );
        }
        assert_eq!(rows(16_384, c), None);
    });
}

#[test]
fn names_of_tables_and_views_are_told_apart() {
    assert!(is_system(16_383) && !is_system(16_384));
    assert!(table("pg_catalog", "pg_class").is_some());
    assert!(table("public", "pg_class").is_none() && table("pg_catalog", "pg_tables").is_none());
    let v = view("pg_catalog", "pg_tables").unwrap();
    assert!(v.query.contains("tablespace") && v.name == "pg_tables" && v.id == 12_033);
    assert!(view("information_schema", "tables").is_some());
    assert!(view("pg_catalog", "tables").is_none() && view("public", "pg_tables").is_none());
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let public = path(&["public"]);
    let mixed = path(&["public", "pg_catalog"]);
    let is = |schema, name, path: &[String], index| {
        is_built_in(schema, name, path, index, |s| {
            s == "public" && name == "pg_type"
        })
    };
    for (schema, name, path, index, answer) in [
        (None, "pg_class", &public, false, true),
        (Some("pg_catalog"), "pg_class", &public, false, true),
        (None, "pg_class_oid_index", &public, true, true),
        (None, "pg_type", &public, false, true),
        (None, "pg_class", &mixed, false, true),
        // The user's own is found first.
        (None, "pg_type", &mixed, false, false),
        (None, "pg_class", &public, true, false),
        (None, "pg_class_oid_index", &public, false, false),
        (None, "pg_tables", &public, false, false),
        (None, "pg_tables", &public, true, false),
        (Some("public"), "pg_class", &public, false, false),
    ] {
        assert_eq!(
            is(schema, name, path, index),
            answer,
            "{schema:?} {name} {index}"
        );
    }
}
