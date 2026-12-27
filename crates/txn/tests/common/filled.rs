//! Tables filled by whole sheets, and that each is there as a whole or not at all; and what a memory
//! has of every key.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

use pscale_bucket::Parts;
use pscale_clock::Timestamp;
use pscale_txn::{BeginOptions, Engine, Isolation, Laid, SheetWriter, TxnId};

/// A table: its tag, how many rows it has, and when they were committed.
pub type Filled = (u64, u16, Timestamp);

/// The tables that were filled.
#[derive(Default)]
pub struct Tables {
    /// Their commits are on the way, by node and transaction.
    pub pending: BTreeMap<(u64, TxnId), Filled>,
    /// They were acknowledged.
    pub done: Vec<Filled>,
    /// They failed for certain.
    refused: Vec<Filled>,
}

impl Tables {
    /// The commit is acknowledged: when it was, if it is one of these.
    pub fn acknowledged(&mut self, id: (u64, TxnId)) -> Option<Timestamp> {
        let table = self.pending.remove(&id)?;
        self.done.push(table);
        Some(table.2)
    }

    /// The commit failed.
    pub fn failed(&mut self, id: (u64, TxnId)) {
        self.refused.extend(self.pending.remove(&id));
    }
}

/// A transaction that fills table `tag` with `n` rows, still to be committed.
pub fn fill(e: &mut Engine, db: u64, tag: u64, n: u16) -> TxnId {
    let mut w = SheetWriter::default();
    for i in 0..n {
        let key = [&db.to_be_bytes()[..], &tag.to_be_bytes(), &i.to_be_bytes()];
        w.push(&key.concat(), &tag.to_be_bytes());
    }
    let sheet = Arc::new(w.take().expect("rows"));
    let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
    assert_eq!(e.write_sheet(id, &sheet), Ok(Laid::Whole));
    id
}

/// A key's versions, oldest first.
pub type Chain = Vec<(Timestamp, Option<Vec<u8>>)>;

/// The numbers that a key had, oldest first.
pub fn numbers(chain: &Chain) -> Vec<u64> {
    let number = |v: &Vec<u8>| u64::from_be_bytes(v[..].try_into().expect("8 bytes"));
    let all = chain.iter().map(|(_, v)| v.as_ref().expect("no deletes"));
    all.map(number).collect()
}

/// Every version in the memtable, by key, oldest first.
pub fn versions(m: &Parts) -> BTreeMap<Vec<u8>, Chain> {
    let keys: Vec<Vec<u8>> = m
        .scan_versions(Bound::Unbounded, Bound::Unbounded, Timestamp::ZERO)
        .map(|e| e.key.to_vec())
        .collect();
    keys.into_iter()
        .map(|k| {
            let mut chain = Vec::new();
            let mut ts = Timestamp::ZERO;
            while let Some(next) = m.first_after(&k, ts) {
                let v = m.get(&k, next).expect("a version");
                chain.push((next, v.value.map(<[u8]>::to_vec)));
                ts = next;
            }
            (k, chain)
        })
        .collect()
}

/// Whatever of a table is in `memory` is all of it, and what was acknowledged is there.
pub fn check(seed: u64, all: &Tables, memory: &BTreeMap<Vec<u8>, Chain>) {
    let mut tables: BTreeMap<u64, BTreeMap<u16, &Chain>> = BTreeMap::new();
    for (k, chain) in memory.iter().filter(|(k, _)| k.len() == 18) {
        let tag = u64::from_be_bytes(k[8..16].try_into().expect("8 bytes"));
        let i = u16::from_be_bytes(k[16..].try_into().expect("2 bytes"));
        tables.entry(tag).or_default().insert(i, chain);
    }
    let is_there = |&(tag, n, ts): &Filled| {
        let Some(rows) = tables.get(&tag) else {
            return false;
        };
        assert!(
            rows.keys().copied().eq(0..n),
            "seed {seed}: a part of {tag:#x}"
        );
        let row = [(ts, Some(tag.to_be_bytes().to_vec()))];
        assert!(rows.values().all(|c| **c == row), "seed {seed}: {tag:#x}");
        true
    };
    assert!(all.done.iter().all(is_there), "seed {seed}: one is lost");
    assert!(
        !all.refused.iter().any(is_there),
        "seed {seed}: one was refused"
    );
    all.pending.values().for_each(|t| _ = is_there(t));
}
