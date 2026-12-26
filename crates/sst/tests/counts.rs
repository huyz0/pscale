//! AC-470: the directory counts, for each database, the entries a merge may drop and the rows of
//! older SSTs they hide.

mod common;

use common::*;
use proptest::prelude::*;
use pscale_sst::Kind;
use pscale_sst::meta::Counts;
use pscale_sst::over;
use std::collections::{BTreeMap, BTreeSet};

/// What the counts of `rows` are, by their definition.
fn expected(rows: &[Row]) -> BTreeMap<u64, Counts> {
    let mut keys: BTreeMap<&[u8], Vec<(u64, Kind)>> = BTreeMap::new();
    for (k, ts, kind, _) in rows {
        keys.entry(k).or_default().push((*ts, *kind));
    }
    let mut out: BTreeMap<u64, Counts> = BTreeMap::new();
    for (k, mut versions) in keys {
        versions.sort_by_key(|v| v.0);
        let c = out
            .entry(u64::from_be_bytes(k[..8].try_into().unwrap()))
            .or_default();
        let newest = versions.last().unwrap();
        let live = u32::from(newest.1 == Kind::Put);
        c.entries += versions.len() as u32;
        c.dead += versions.len() as u32 - live;
        c.hides += u32::from(versions[0].1 == Kind::Delete);
    }
    out
}

/// The same with `mark`, at a prefix of `rows`' and above all their timestamps, for `most` rows.
fn expected_with(rows: &[Row], mark: &Row, most: u32) -> BTreeMap<u64, Counts> {
    let (over, left): (Vec<Row>, Vec<Row>) =
        rows.iter().cloned().partition(|r| r.0.starts_with(&mark.0));
    let mut out = expected(&left);
    let here: BTreeSet<_> = over.iter().map(|r| &r.0).collect();
    let db = u64::from_be_bytes(mark.0[..8].try_into().unwrap());
    let c = out.entry(db).or_default();
    c.entries += over.len() as u32 + 1;
    c.dead += over.len() as u32 + 1;
    c.hides += most.saturating_sub(here.len() as u32);
    out
}

fn counted(rows: &[Row]) -> BTreeMap<u64, Counts> {
    let opts = pscale_sst::WriterOptions {
        block_size: 64,
        ..Default::default()
    };
    let (meta, bytes) = build(rows, &[], opts);
    // As a reader finds them, not only as the writer returns them.
    let read =
        pollster::block_on(pscale_sst::reader::open(&mem(&bytes), keys(), meta.sst_id)).unwrap();
    assert_eq!(read, meta);
    read.dbs.iter().map(|r| (r.db_id, r.counts)).collect()
}

fn row(db: u64, k: &str, ts: u64, value: Option<&str>) -> Row {
    let kind = if value.is_some() {
        Kind::Put
    } else {
        Kind::Delete
    };
    let value = value.unwrap_or_default().as_bytes().to_vec();
    (key(db, k.as_bytes()), ts, kind, value)
}

#[test]
fn deletes_and_older_versions_are_counted() {
    let rows = [
        row(1, "a", 1, Some("only")),
        // Updated twice: two older versions.
        row(1, "b", 9, Some("new")),
        row(1, "b", 5, Some("old")),
        row(1, "b", 2, Some("older")),
        // Deleted here, put elsewhere.
        row(1, "c", 3, None),
        // Put and deleted here: it hides nothing elsewhere.
        row(1, "d", 4, None),
        row(1, "d", 3, Some("short")),
        // Deleted, put again: the delete hides one elsewhere.
        row(1, "e", 8, Some("again")),
        row(1, "e", 7, None),
        // The next database begins with the key the last one ended with.
        row(2, "e", 6, None),
    ];
    let got = counted(&rows);
    let one = Counts {
        entries: 9,
        dead: 6,
        hides: 2,
    };
    let two = Counts {
        entries: 1,
        dead: 1,
        hides: 1,
    };
    assert_eq!(got, BTreeMap::from([(1, one), (2, two)]));
    assert_eq!(got, expected(&rows));
}

proptest! {
    #![proptest_config(config(400))]
    #[test]
    fn counts_equal_their_definition(
        ops in prop::collection::btree_map((1u64..4, 0u8..6, 1u64..12), any::<bool>(), 1..80)
    ) {
        let mut rows: Vec<Row> = ops
            .iter()
            .map(|(&(db, k, ts), put)| row(db, &format!("{k}"), ts, put.then_some("value")))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        prop_assert_eq!(counted(&rows), expected(&rows));
    }

    /// AC-511: a mark counts the rows it is for but those that are in the file, which are dead there.
    #[test]
    fn marks_are_counted(
        ops in prop::collection::btree_map((1u64..4, 0u8..3, 0u8..6, 1u64..12), any::<bool>(), 1..80),
        (db, index, most) in (1u64..4, 0u8..3, 0u32..9),
    ) {
        let prefix = |index: u8| [0, 0, 0, 5, 0, 0, 0, index];
        let mut rows: Vec<Row> = ops
            .iter()
            .map(|(&(db, i, k, ts), put)| {
                let mut r = row(db, "", ts, put.then_some("value"));
                r.0.extend(prefix(i));
                r.0.push(k);
                r
            })
            .collect();
        let value = over::value(most, false).to_vec();
        let mark = (key(db, &prefix(index)), 12, Kind::Put, value);
        let expected = expected_with(&rows, &mark, most);
        rows.push(mark);
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        prop_assert_eq!(counted(&rows), expected);
    }
}
