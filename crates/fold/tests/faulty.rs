//! Files that a processor or the memory damages while they are written (AC-833, NFR-D7): over ten thousand
//! folds and merges, each with one bit flipped somewhere, none is taken that reads anything wrong.

mod common;
#[path = "../../sst/tests/common/faulty.rs"]
mod memory;

use common::{Commit, Op, Store, TestKeys, key, model};
use memory::{Fault, Faulty};
use pscale_bucket::Memtable;
use pscale_clock::Timestamp;
use pscale_fold::compact::{self, Options, Outcome, Outputs, Policy, plan};
use pscale_fold::flush::flush;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::read::MemObject;
use pscale_sst::zone::NoZones;
use pscale_sst::{Error, KeyRange, Result, Uncached, WriterOptions};
use std::collections::BTreeMap;
use std::sync::Arc;

const CODECS: [Codec; 3] = [Codec::None, Codec::Lz4, Codec::Zstd];

/// A step of a generator that gives the same numbers each time.
fn next(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 8) as usize
}

fn small(codec: Codec) -> WriterOptions {
    WriterOptions {
        codec,
        block_size: 200,
        index_partition: 200,
        filter_keys: 9,
        ..WriterOptions::default()
    }
}

/// `n` commits after `from`: rows of two databases, deletes, and now and then a truncated range.
fn commits(seed: &mut u64, from: u64, n: u64) -> Vec<Commit> {
    let one = |ts| {
        let (db, k) = (1 + next(seed) as u64 % 2, next(seed) as u32 % 24);
        let op = match next(seed) % 16 {
            0 => Op::Range(KeyRange::new(
                &key(db, 1, k),
                &key(db, 1, k + 1 + next(seed) as u32 % 6),
            )),
            1..=3 => Op::Del(key(db, 1, k)),
            _ => Op::Put(key(db, 1, k), vec![next(seed) as u8; next(seed) % 40]),
        };
        (ts, op)
    };
    (from + 1..=from + n).map(one).collect()
}

/// Every merge takes all files.
fn all_of_it() -> Policy {
    Policy {
        l0_ratio_pct: 0,
        l0_merge_files: 1,
        ..Policy::default()
    }
}

/// Two new files and one that was merged before, and what was committed to them.
fn bucket(seed: &mut u64, keys: &TestKeys) -> (SstSet, Store, Vec<Commit>) {
    let (mut set, mut store) = (
        SstSet::default(),
        Store {
            block_size: 200,
            ..Store::default()
        },
    );
    let mut all = Vec::new();
    for seq in 0..3 {
        let some = commits(seed, all.len() as u64, 14);
        store.fold(&mut set, &some, seq, keys);
        all.extend(some);
        if seq == 0 {
            let job = plan(&set, &all_of_it(), 0).unwrap();
            let done = store.run(&job, &set, keys, &Options::default()).unwrap();
            done.edit(&job, &mut set).unwrap();
        }
    }
    (set, store, all)
}

/// A sink whose memory flips one bit, once the byte that has it is written.
#[derive(Default)]
struct Sink {
    bytes: Vec<u8>,
    flip: Option<usize>,
}

impl std::io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        if let Some(bit) = self.flip
            && let Some(byte) = self.bytes.get_mut(bit / 8)
        {
            *byte ^= 1 << (bit % 8);
            self.flip = None;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl AsRef<[u8]> for Sink {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// Sinks, the first of which flips a bit.
struct Sinks {
    id: u128,
    flip: Option<usize>,
}

impl Outputs for Sinks {
    type W = Sink;
    fn next(&mut self) -> Result<(u128, Sink)> {
        self.id += 1;
        let flip = self.flip.take();
        Ok((
            self.id,
            Sink {
                flip,
                ..Sink::default()
            },
        ))
    }
}

/// Where the checksum of a section covers what changed.
const SEALED: &str = "once a section is sealed";

/// How many files were refused of those that a fault met, and how many read right all the same, by where it was.
#[derive(Default)]
struct Tally(BTreeMap<&'static str, (u32, u32)>);

impl Tally {
    /// Of a file that a fault met: refused as such, or `right` says whether it reads right.
    fn met<T>(&mut self, at: &'static str, done: Result<T>, right: impl FnOnce(T) -> bool) {
        let t = self.0.entry(at).or_default();
        match done {
            Ok(file) => {
                assert!(right(file), "a wrong file was taken: {at}");
                t.1 += 1;
            }
            // A wrong handle leads to other bytes.
            Err(
                Error::Unsound(_)
                | Error::Corrupt(_)
                | Error::TooLarge(_)
                | Error::Crypto
                | Error::OutOfOrder
                | Error::Checksum,
            ) => t.0 += 1,
            Err(e) => panic!("{at}: {e}"),
        }
    }

    fn all(&self) -> u32 {
        self.0
            .values()
            .map(|(refused, right)| refused + right)
            .sum()
    }
}

/// A merge at `horizon` of all that `set` has, with a fault.
fn merge(
    (set, store): (&SstSet, &Store),
    (keys, flip): (&Faulty, Option<usize>),
    (codec, horizon): (Codec, u64),
    checked: bool,
) -> Result<(SstSet, Outcome<Sink>)> {
    let job = plan(set, &all_of_it(), horizon).unwrap();
    let sources = store.sources(&job);
    let options = Options {
        writer: small(codec),
        target_bytes: 1 << 10,
        read_back: checked,
        ..Options::default()
    };
    let mut sinks = Sinks { id: 1 << 90, flip };
    let sources: Vec<&Uncached<MemObject>> = sources.iter().collect();
    let run = compact::run(
        &job, &set.drops, &sources, keys, NoZones, &options, &mut sinks,
    );
    let done = pollster::block_on(run)?;
    let mut now = set.clone();
    done.edit(&job, &mut now)?;
    Ok((now, done))
}

/// Merges `count` times with a fault somewhere, all different.
fn faulty_merges(mut seed: u64, count: u32) -> Tally {
    let seed = &mut seed;
    let (keys, mut tally) = (Arc::new(TestKeys::new()), Tally::default());
    while tally.all() < count {
        let (set, store, all) = bucket(seed, &keys);
        let horizon = next(seed) as u64 % 42;
        let codec = CODECS[next(seed) % 3];
        let good = Faulty::once(keys.clone(), None);
        let (_, done) = merge((&set, &store), (&good, None), (codec, horizon), true).unwrap();
        let sealed = good.sealed();
        for _ in 0..40 {
            let (kind, bit) = (next(seed) % 4, next(seed));
            let nth = next(seed) % sealed.len();
            let (at, fault, flip) = match kind {
                0 => (
                    "before a section is sealed",
                    Some(Fault::Seal {
                        nth,
                        bit: bit % (8 * sealed[nth].1),
                    }),
                    None,
                ),
                1 | 2 => {
                    let of = set.ssts[next(seed) % set.ssts.len()].id;
                    let nth = next(seed) % good.opened(of);
                    (
                        "once an input is opened",
                        Some(Fault::Open { of, nth, bit }),
                        None,
                    )
                }
                _ => {
                    let len = done.outputs[0].sink.bytes.len();
                    (SEALED, None, Some(bit % (8 * len)))
                }
            };
            let bad = Faulty::once(keys.clone(), fault);
            let got = merge((&set, &store), (&bad, flip), (codec, horizon), true);
            if bad.flips() == 0 {
                assert!(flip.is_some() || got.is_ok(), "nothing happened");
                if flip.is_none() {
                    continue;
                }
            }
            tally.met(at, got, |(set, done)| {
                let mut store = Store {
                    objects: store.objects.clone(),
                    ..Store::default()
                };
                let new = done
                    .outputs
                    .into_iter()
                    .map(|o| (o.meta.sst_id, o.sink.bytes.into()));
                store.objects.extend(new);
                let mut snapshots = (horizon..44).step_by(3);
                snapshots.all(|s| store.read(&set, &*keys, s) == model(&all, &[], s))
            });
        }
    }
    tally
}

/// The same for folds.
fn faulty_folds(mut seed: u64, count: u32) -> Tally {
    let seed = &mut seed;
    let (keys, mut tally) = (Arc::new(TestKeys::new()), Tally::default());
    while tally.all() < count {
        let mut all = commits(seed, 0, 50);
        all.retain(|(_, op)| !matches!(op, Op::Range(_)));
        let mut table = Memtable::new();
        for (ts, op) in &all {
            let (k, v) = match op {
                Op::Put(k, v) => (k, Some(&v[..])),
                Op::Del(k) => (k, None),
                Op::Range(_) => unreachable!(),
            };
            table.apply(k, Timestamp::from_u64(*ts), v).unwrap();
        }
        let options = small(CODECS[next(seed) % 3]);
        let good = Faulty::once(keys.clone(), None);
        let sealed = {
            flush(&table, 5, &options, NoZones, &good).unwrap();
            good.sealed()
        };
        for _ in 0..40 {
            let nth = next(seed) % sealed.len();
            let bit = next(seed) % (8 * sealed[nth].1);
            let bad = Faulty::once(keys.clone(), Some(Fault::Seal { nth, bit }));
            let built = flush(&table, 5, &options, NoZones, &bad).unwrap();
            assert_eq!(bad.flips(), 1);
            let done = built.check(&NoZones, &*keys).map(|()| built);
            tally.met("in a fold", done, |b| {
                let (mut set, mut store) = (SstSet::default(), Store::default());
                store.objects.insert(5, b.object);
                set.ssts
                    .push(SstEntry::new(0, 1, &KeyRange::all(), b.meta, &*keys).unwrap());
                (0..52)
                    .step_by(3)
                    .all(|s| store.read(&set, &*keys, s) == model(&all, &[], s))
            });
        }
    }
    tally
}

/// AC-833, NFR-D7: of ten thousand folds and merges with a flipped bit, in four parts, none is taken that
/// reads anything wrong, and what is taken reads as the rows it was made of.
fn no_file_that_reads_wrong_is_taken(part: u64) {
    let tallies = [
        faulty_merges(part * 7_919, 1_700),
        faulty_folds(part * 104_729, 900),
    ];
    let mut all = 0;
    for tally in tallies {
        all += tally.all();
        // What is taken had its fault in a filter's spare bits, in an input's filter, which no merge looks
        // at, or where a codec may say the same in two ways.
        for (at, (refused, right)) in tally.0 {
            let none = at == SEALED && right > 0;
            assert!(!none && right < refused, "{at}: {right} of {refused} taken");
        }
    }
    assert!(all >= 2_500, "{all}");
}

#[test]
fn no_file_that_reads_wrong_is_taken_1() {
    no_file_that_reads_wrong_is_taken(1);
}

#[test]
fn no_file_that_reads_wrong_is_taken_2() {
    no_file_that_reads_wrong_is_taken(2);
}

#[test]
fn no_file_that_reads_wrong_is_taken_3() {
    no_file_that_reads_wrong_is_taken(3);
}

#[test]
fn no_file_that_reads_wrong_is_taken_4() {
    no_file_that_reads_wrong_is_taken(4);
}
