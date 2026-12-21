//! Shared helpers: SSTs in memory, a store the outputs go to, reads of a whole `SstSet` at a
//! snapshot through the real scan path, and the `BTreeMap` model of a history.
#![allow(dead_code)]

use bytes::Bytes;
use pscale_fold::compact::{self, Job, Options, Outcome, Outputs};
use pscale_sst::entry::{KeyRange, Kind, RangeTombstone};
use pscale_sst::error::Result;
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::merge::{Version, block_versions, visible};
use pscale_sst::read::MemObject;
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::zone::NoZones;
use pscale_sst::{EntryRef, Keyring, Sst, SstWriter, Uncached, WriterOptions};
use std::collections::BTreeMap;

pub mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
pub use testkit::TestKeys;

/// `db ‖ table ‖ k`, the key shape of a row.
pub fn key(db: u64, table: u32, k: u32) -> Vec<u8> {
    let mut v = db.to_be_bytes().to_vec();
    v.extend_from_slice(&table.to_be_bytes());
    v.extend_from_slice(&k.to_be_bytes());
    v
}

/// `[db ‖ table, db ‖ table + 1)`: every row of a table.
pub fn table_range(db: u64, table: u32) -> KeyRange {
    let mut s = db.to_be_bytes().to_vec();
    s.extend_from_slice(&table.to_be_bytes());
    let mut e = db.to_be_bytes().to_vec();
    e.extend_from_slice(&(table + 1).to_be_bytes());
    KeyRange::new(&s, &e)
}

/// One commit of the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// A row version.
    Put(Vec<u8>, Vec<u8>),
    /// A point delete.
    Del(Vec<u8>),
    /// A range tombstone (`TRUNCATE`).
    Range(KeyRange),
}

/// A commit: its op at its timestamp.
pub type Commit = (u64, Op);

/// The objects every SST lives in, by id; outputs go here too.
#[derive(Debug, Default)]
pub struct Store {
    pub objects: BTreeMap<u128, Bytes>,
    pub next_id: u128,
    /// Input block size; 0 is 512 bytes, so small histories still span many blocks.
    pub block_size: usize,
}

impl Outputs for Store {
    type W = Vec<u8>;
    fn next(&mut self) -> Result<(u128, Vec<u8>)> {
        self.next_id += 1;
        Ok((0xC0_0000 + self.next_id, Vec::new()))
    }
}

impl Store {
    /// Builds an L0 SST of `commits` (in any order) and lists it.
    pub fn fold(&mut self, set: &mut SstSet, commits: &[Commit], seq: u64, keys: &dyn Keyring) {
        self.fold_clipped(set, commits, seq, &KeyRange::all(), keys);
    }

    /// As [`Store::fold`], listed with `clip`: the set shows only the keys inside it.
    pub fn fold_clipped(
        &mut self,
        set: &mut SstSet,
        commits: &[Commit],
        seq: u64,
        clip: &KeyRange,
        keys: &dyn Keyring,
    ) {
        self.next_id += 1;
        let id = self.next_id;
        let mut rows: Vec<(&[u8], u64, Kind, &[u8])> = Vec::new();
        let mut tombs = Vec::new();
        for (ts, op) in commits {
            match op {
                Op::Put(k, v) => rows.push((k, *ts, Kind::Put, v)),
                Op::Del(k) => rows.push((k, *ts, Kind::Delete, &[])),
                Op::Range(r) => tombs.push(RangeTombstone {
                    start: r.start.clone(),
                    end: r.end.clone().expect("bounded"),
                    ts: *ts,
                }),
            }
        }
        rows.sort_by(|a, b| pscale_sst::entry::cmp_entry(a.0, a.1, b.0, b.1));
        let opts = WriterOptions {
            block_size: if self.block_size == 0 {
                512
            } else {
                self.block_size
            },
            ..WriterOptions::default()
        };
        let mut w = SstWriter::new(Vec::new(), opts, NoZones, id, keys).unwrap();
        for (key, ts, kind, value) in rows {
            w.add(EntryRef {
                key,
                ts,
                kind,
                value,
            })
            .unwrap();
        }
        for t in tombs {
            w.add_tombstone(t).unwrap();
        }
        let (meta, bytes) = w.finish().unwrap();
        self.objects.insert(id, Bytes::from(bytes));
        set.ssts
            .push(SstEntry::new(0, seq, clip, meta, keys).unwrap());
    }

    /// The inputs' sources, in the job's order.
    pub fn sources(&self, job: &Job) -> Vec<Uncached<MemObject>> {
        job.inputs
            .iter()
            .map(|e| Uncached(MemObject(self.objects[&e.id].clone())))
            .collect()
    }

    /// Runs `job` and keeps its outputs.
    pub fn run(
        &mut self,
        job: &Job,
        set: &SstSet,
        keys: &dyn Keyring,
        opts: &Options,
    ) -> Result<Outcome<Vec<u8>>> {
        let srcs = self.sources(job);
        let refs: Vec<&Uncached<MemObject>> = srcs.iter().collect();
        let out = pollster::block_on(compact::run(
            job, &set.drops, &refs, keys, NoZones, opts, self,
        ))?;
        for o in &out.outputs {
            self.objects
                .insert(o.meta.sst_id, Bytes::from(o.sink.clone()));
        }
        Ok(out)
    }

    /// Every row the set shows at snapshot `s`: through each SST's scan, merged by the
    /// reference merge, then manifest drops.
    pub fn read(&self, set: &SstSet, keys: &dyn Keyring, s: u64) -> BTreeMap<Vec<u8>, Bytes> {
        let mut versions: Vec<Version> = Vec::new();
        let mut tombs = Vec::new();
        for e in &set.ssts {
            let clip = e.clip.bounds();
            let mut sst = Sst::new(&e.meta, keys);
            sst.clip = clip.clone();
            let src = Uncached(MemObject(self.objects[&e.id].clone()));
            let spec = ScanSpec::new(KeyRange::all(), s);
            let mut scan = pollster::block_on(Scan::plan(&sst, &src, &spec)).unwrap();
            for t in scan.tombstones() {
                let r = KeyRange::new(&t.start, &t.end).intersect(&clip);
                if !r.is_empty() {
                    tombs.push(RangeTombstone {
                        start: r.start,
                        end: r.end.unwrap(),
                        ts: t.ts,
                    });
                }
            }
            while let Some(blocks) = pollster::block_on(scan.next_round(&sst, &src)).unwrap() {
                let mut vs = Vec::new();
                for b in &blocks {
                    block_versions(b, &mut vs).unwrap();
                }
                versions.extend(vs.into_iter().filter(|v| clip.contains(&v.key)));
            }
        }
        versions.retain(|v| v.ts <= s && !set.dropped(&v.key, v.ts));
        visible(versions, &tombs, s).into_iter().collect()
    }
}

/// The model: what `commits` show at snapshot `s`, with `drops` as (range, ts).
pub fn model(commits: &[Commit], drops: &[(KeyRange, u64)], s: u64) -> BTreeMap<Vec<u8>, Bytes> {
    let mut newest: BTreeMap<Vec<u8>, (u64, Option<&[u8]>)> = BTreeMap::new();
    for (ts, op) in commits {
        if *ts > s {
            continue;
        }
        let (k, v) = match op {
            Op::Put(k, v) => (k, Some(v.as_slice())),
            Op::Del(k) => (k, None),
            Op::Range(_) => continue,
        };
        if newest.get(k).is_none_or(|(t, _)| t < ts) {
            newest.insert(k.clone(), (*ts, v));
        }
    }
    newest
        .into_iter()
        .filter(|(k, (ts, _))| {
            !commits
                .iter()
                .any(|(t, op)| matches!(op, Op::Range(r) if r.contains(k)) && *t <= s && t > ts)
                && !drops.iter().any(|(r, d)| r.contains(k) && ts < d)
        })
        .filter_map(|(k, (_, v))| v.map(|v| (k, Bytes::copy_from_slice(v))))
        .collect()
}
