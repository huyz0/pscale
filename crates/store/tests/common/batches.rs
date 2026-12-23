//! Rows read many keys, or many short ranges, at a time.

use std::ops::Bound;

use pscale_store::{Chunk, KeyRange, LOOKUPS, Txn};
use pscale_txn::View;

async fn scan(t: &Txn, view: View, r: &KeyRange) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (mut chunk, mut rows) = (Chunk::new(), Vec::new());
    let end = r.end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
    loop {
        let start = Bound::Included(&r.start[..]);
        t.scan(view, start, end, &mut chunk).await.unwrap();
        let row = |i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec());
        rows.extend((0..chunk.len()).map(row));
        if !chunk.more() {
            return rows;
        }
    }
}

/// The rows of `keys` that have one, read together, in the order of `keys`.
pub async fn many(t: &Txn, view: View, keys: &[Vec<u8>]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let (mut chunk, mut rows, mut at) = (Chunk::new(), Vec::new(), 0);
    while at < keys.len() {
        let read = t.read_many(view, &keys[at..], &mut chunk).await.unwrap();
        assert!(0 < read && read <= LOOKUPS && chunk.len() <= read && !chunk.more());
        let row = |i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec());
        rows.extend((0..chunk.len()).map(row));
        at += read;
    }
    rows
}

/// The rows whose keys begin with one of `starts`, which are in order, read together where they can be.
pub async fn together(t: &Txn, view: View, starts: &[Vec<u8>]) -> (Vec<(Vec<u8>, Vec<u8>)>, usize) {
    let of = |k: &Vec<u8>| KeyRange::new(k, &[k, &[0xff][..]].concat());
    let ranges: Vec<_> = starts.iter().map(of).collect();
    let (mut chunk, mut rows, mut at, mut alone) = (Chunk::new(), Vec::new(), 0, 0);
    while let Some(first) = ranges.get(at) {
        let read = t.scan_many(view, &ranges[at..], &mut chunk).await.unwrap();
        assert!(read <= LOOKUPS && !chunk.more());
        if read == 0 {
            assert!(chunk.is_empty());
            rows.extend(scan(t, view, first).await);
            (at, alone) = (at + 1, alone + 1);
            continue;
        }
        let row = |i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec());
        rows.extend((0..chunk.len()).map(row));
        at += read;
    }
    (rows, alone)
}
