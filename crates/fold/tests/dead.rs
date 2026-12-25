//! AC-471, AC-475 to AC-477: when dead rows alone are due for a merge, by the files' counts.

mod common;

use common::{Commit, Op, Store, TestKeys, key, model};
use proptest::prelude::*;
use pscale_clock::Timestamp;
use pscale_fold::compact::dead::{Dead, whole};
use pscale_fold::compact::{DeadRows, Options, Policy, Prices, plan};
use pscale_sst::Keyring;
use pscale_sst::crypt::Cipher;
use pscale_sst::error::{Error, Result};
use pscale_sst::manifest::SstSet;
use std::sync::Arc;
use std::time::Duration;

/// A horizon above every commit.
const ALL: u64 = u64::MAX - 1;
const HOUR: u64 = 3_600_000_000;

/// The timestamp `micros` after the epoch, `n` for its order.
fn at(micros: u64, n: u64) -> u64 {
    Timestamp::from_parts(micros + n, 0).as_u64()
}

/// Bytes no codec makes smaller.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut byte = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    };
    (0..n).map(|_| byte()).collect()
}

fn puts(db: u64, rows: std::ops::Range<u32>, bytes: usize, micros: u64) -> Vec<Commit> {
    let put = |k| (key(db, 0, k), noise(u64::from(k) + 1, bytes));
    let commit = |k| (at(micros, u64::from(k)), put(k));
    rows.map(commit)
        .map(|(ts, (k, v))| (ts, Op::Put(k, v)))
        .collect()
}

fn dels(db: u64, rows: std::ops::Range<u32>, micros: u64) -> Vec<Commit> {
    let del = |k: u32| (at(micros, u64::from(k)), Op::Del(key(db, 0, k)));
    rows.map(del).collect()
}

/// A bucket: its files and what is in them.
struct Bucket {
    keys: TestKeys,
    store: Store,
    set: SstSet,
    seq: u64,
}

impl Bucket {
    fn new() -> Self {
        Bucket {
            keys: TestKeys::new(),
            store: Store::default(),
            set: SstSet::default(),
            seq: 0,
        }
    }

    fn fold(&mut self, commits: &[Commit]) {
        self.seq += 1;
        self.store
            .fold(&mut self.set, commits, self.seq, &self.keys);
    }

    /// Merges everything into the run.
    fn merge(&mut self, horizon: u64) {
        self.merge_to(horizon, &Options::default());
    }

    fn merge_to(&mut self, horizon: u64, options: &Options) {
        let job = whole(&self.set, usize::MAX, horizon).unwrap();
        let out = self
            .store
            .run(&job, &self.set, &self.keys, options)
            .unwrap();
        out.edit(&job, &mut self.set).unwrap();
    }

    fn data(&self) -> u64 {
        self.set.ssts.iter().map(|e| e.meta.data_bytes).sum()
    }

    fn due(&self, rules: &DeadRows, horizon: u64) -> Option<u64> {
        Dead::of(&self.set, &rules.prices, &self.keys).due(rules, horizon)
    }
}

/// Only their age counts.
fn by_age() -> DeadRows {
    DeadRows {
        within: Duration::from_secs(100 * 3600),
        prices: Prices {
            gb_day: 0,
            ..Prices::default()
        },
    }
}

/// Only what they cost counts.
fn by_price(prices: Prices) -> DeadRows {
    DeadRows {
        within: Duration::MAX,
        prices,
    }
}

/// AC-475: dead rows are due when keeping them has cost what the merge does: here a PUT for the file and
/// one for the manifest.
#[test]
fn they_are_due_once_keeping_them_cost_a_merge() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 0..2_000, 500, 0));
    b.merge(ALL);
    b.fold(&dels(1, 0..500, 50 * HOUR));
    let before = b.data();
    let prices = Prices {
        get: 0,
        put: 1_000,
        gb_day: 1_000_000,
        merge_gib: 0,
    };
    let due = b.due(&by_price(prices), ALL).unwrap();
    b.merge(ALL);
    let freed = (before - b.data()) as f64;
    // 2,000 millionths, at 10⁶ millionths for 10⁹ bytes and a day.
    let hours = 0.002 * 1e9 / freed * 24.0;
    let got = (due - 50 * HOUR) as f64 / HOUR as f64;
    assert!((got / hours - 1.0).abs() < 0.02, "{got} for {hours}");
}

/// A merge costs its reads, its writes and its core time.
#[test]
fn each_price_counts() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 0..1_000, 500, 0));
    b.fold(&dels(1, 0..500, 0));
    b.fold(&dels(1, 500..1_000, 0));
    let age = |get, put, merge_gib, gb_day| {
        let p = Prices {
            get,
            put,
            merge_gib,
            gb_day,
        };
        b.due(&by_price(p), ALL).unwrap() as f64
    };
    let close = |a: f64, b: f64| assert!((a / b - 1.0).abs() < 5e-3, "{a} {b}");
    // Three files, each with two reads to find its blocks, and one read of blocks; two PUTs.
    let put = age(0, 1_000, 0, 1_000_000);
    close(age(1_000, 0, 0, 1_000_000), put / 2.0 * 7.0);
    let bytes: u64 = b.set.ssts.iter().map(|e| e.meta.object_len).sum();
    let cores = bytes as f64 / (1u64 << 30) as f64 * 1e6;
    close(age(0, 0, 1_000_000, 1_000), put * 1_000.0 * cores / 2_000.0);
    close(age(0, 1_000, 0, 2_000_000), put / 2.0);
}

/// Rows deleted in four files are as many as in one, whether the rows lie in L0 or in the run.
#[test]
fn deletes_in_several_files_add_up() {
    let prices = Prices {
        get: 0,
        merge_gib: 0,
        ..Prices::default()
    };
    let due = |merged: bool, files: u32| {
        let mut b = Bucket::new();
        b.fold(&puts(1, 0..2_000, 200, 0));
        if merged {
            b.merge(ALL);
        }
        let each = 1_600 / files;
        (0..files).for_each(|i| b.fold(&dels(1, i * each..(i + 1) * each, 0)));
        b.due(&by_price(prices), ALL).unwrap() as f64
    };
    for merged in [false, true] {
        let (one, four) = (due(merged, 1), due(merged, 4));
        assert!((four / one - 1.0).abs() < 0.02, "{one} {four}");
    }
}

/// AC-475: the bytes that count are the ones a merge frees, but for the deletes' own small rows, also where a file holds two versions of each
/// row and a later one deletes some of the rows. With no price and no limit nothing is due.
#[test]
fn what_counts_is_what_a_merge_frees() {
    let mut b = Bucket::new();
    // Of other bytes than the later ones, or they would compress.
    let mut twice = puts(1, 0..2_000, 200, 0);
    for (_, op) in &mut twice {
        if let Op::Put(_, v) = op {
            v.reverse();
        }
    }
    twice.extend(puts(1, 0..2_000, 200, 10_000));
    b.fold(&twice);
    b.fold(&dels(1, 0..1_000, 20_000));
    let mut prices = Prices {
        get: 0,
        put: 1_000_000,
        gb_day: 1_000_000,
        merge_gib: 0,
    };
    let due = b.due(&by_price(prices), ALL).unwrap() as f64;
    prices.gb_day = 0;
    assert_eq!(b.due(&by_price(prices), ALL), None);
    let before = b.data();
    b.merge(ALL);
    let freed = (before - b.data()) as f64;
    let counted = 2.0 * 1e9 * 24.0 * HOUR as f64 / due;
    assert!((counted / freed - 1.0).abs() < 0.05, "{counted} {freed}");
}

/// Rows deleted later bring the time nearer, and never move it back.
#[test]
fn more_dead_rows_are_due_sooner() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 0..2_000, 200, 0));
    let mut last = None;
    for i in 0..4 {
        b.fold(&dels(1, i * 500..(i + 1) * 500, u64::from(i) * HOUR));
        let due = b.due(&by_price(Prices::default()), ALL).unwrap();
        assert!(last.is_none_or(|l| due < l), "{due} after {last:?}");
        last = Some(due);
    }
    // One made when they are long due.
    let late = last.unwrap() + 1_000 * HOUR;
    b.fold(&dels(1, 0..100, late));
    // The merge has one file more to read, and that is all.
    let due = b.due(&by_price(Prices::default()), ALL).unwrap();
    assert!(due < last.unwrap() * 11 / 10);
}

/// AC-471: they are due in time however few they seem, and counted from the first.
#[test]
fn dead_rows_are_due_in_time_whatever_their_size() {
    // A tenth of a percent of the rows, and half of the bytes.
    let mut b = Bucket::new();
    let wide = puts(1, 0..20, 100_000, 0);
    b.fold(&[wide, puts(1, 20..20_020, 80, 0)].concat());
    b.merge(ALL);
    let before = b.data();
    b.fold(&dels(1, 0..20, 20 * HOUR));
    b.fold(&dels(1, 100..200, 30 * HOUR));
    let estimate = b.due(&by_price(Prices::default()), ALL).unwrap();
    assert!(estimate > 300 * 24 * HOUR, "too low to be of use");
    assert_eq!(b.due(&by_age(), ALL), Some(120 * HOUR));
    assert_eq!(b.due(&DeadRows::default(), ALL), Some((20 + 144) * HOUR));
    b.merge(ALL);
    assert!(b.data() < before * 2 / 3);
}

/// AC-476: rows that updates made smaller go as well.
#[test]
fn rows_made_smaller_are_due_in_time() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 0..1_000, 2_000, 0));
    b.merge(ALL);
    let before = b.data();
    b.fold(&puts(1, 0..900, 4, 20 * HOUR));
    assert!(b.data() < before * 11 / 10, "too few bytes for the ratio");
    assert_eq!(b.due(&by_age(), ALL), Some(120 * HOUR));
    b.merge(ALL);
    assert!(b.data() < before / 5);
    assert_eq!(b.due(&by_age(), ALL), None);
}

/// AC-476: where nothing is dead nothing is ever due: one file, a run of many files, rows of another
/// database in a file of their own.
#[test]
fn live_rows_are_never_due() {
    let rules = by_age();
    let mut b = Bucket::new();
    assert_eq!(b.due(&rules, ALL), None);
    b.fold(&puts(1, 0..3_000, 100, 0));
    assert_eq!(b.due(&rules, ALL), None);
    let small = Options {
        target_bytes: 1 << 14,
        max_bytes: 1 << 14,
        ..Options::default()
    };
    b.merge_to(ALL, &small);
    assert!(b.set.ssts.len() > 3, "{} files", b.set.ssts.len());
    assert_eq!(b.due(&rules, ALL), None);
    b.fold(&puts(2, 0..3_000, 100, HOUR));
    assert_eq!(b.due(&rules, ALL), None);
}

/// AC-472: what a snapshot below the newest commit of a file may need is not due.
#[test]
fn rows_a_snapshot_needs_are_not_due() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 0..1_000, 100, 0));
    b.fold(&dels(1, 0..1_000, HOUR));
    let last = at(HOUR, 999);
    assert_eq!(b.due(&by_age(), last - 1), None);
    assert_eq!(b.due(&by_age(), last), Some(101 * HOUR));
    // Taken into the run while it was open, they are due from then on.
    b.merge(last - 1);
    assert!(b.set.ssts.iter().all(|e| e.level == 1));
    assert_eq!(b.due(&by_age(), last - 1), None);
    let since = Timestamp::from_u64(last).micros();
    assert_eq!(b.due(&by_age(), last), Some(since + 100 * HOUR));
    b.merge(last);
    assert!(b.set.ssts.is_empty());
}

/// AC-474: a database whose key is revoked has no say.
#[test]
fn a_database_left_out_does_not_count() {
    let mut b = Bucket::new();
    b.fold(&[puts(1, 0..500, 100, 0), puts(2, 0..500, 100, 0)].concat());
    b.fold(&dels(1, 0..500, HOUR));
    let rules = by_age();
    assert!(b.due(&rules, ALL).is_some());
    b.keys.revoke(2);
    assert!(b.due(&rules, ALL).is_some());
    b.keys.revoke(1);
    b.keys.grant(2);
    assert_eq!(b.due(&rules, ALL), None);
}

/// Keys of which one version is revoked.
struct Rotated {
    keys: TestKeys,
    current: u32,
    revoked: u32,
}

impl Keyring for Rotated {
    fn current_version(&self, _: u64) -> Result<u32> {
        Ok(self.current)
    }

    fn sst_cipher(&self, db: u64, version: u32, id: u128) -> Result<Arc<dyn Cipher>> {
        if version == self.revoked {
            return Err(Error::Revoked(db));
        }
        self.keys.sst_cipher(db, version, id)
    }

    fn range_cipher(&self, db: u64, version: u32) -> Result<Arc<dyn Cipher>> {
        self.keys.range_cipher(db, version)
    }

    fn directory_mac(&self, id: u128, payload: &[u8]) -> Result<[u8; 16]> {
        self.keys.directory_mac(id, payload)
    }
}

/// AC-474: nor has one of which a single file can't be read, whichever it is: a merge leaves all of it.
#[test]
fn a_database_open_in_part_does_not_count() {
    let mut b = Bucket::new();
    let rotated = |current, revoked| Rotated {
        keys: TestKeys::new(),
        current,
        revoked,
    };
    let rows = [puts(1, 0..100, 100, 0), dels(1, 0..100, HOUR)];
    for (i, rows) in (1..).zip(&rows) {
        b.store.fold(&mut b.set, rows, i.into(), &rotated(i, 0));
    }
    let due = |revoked| {
        let dead = Dead::of(&b.set, &Prices::default(), &rotated(2, revoked));
        dead.due(&by_age(), ALL)
    };
    assert_eq!((due(1), due(2)), (None, None));
    assert_eq!(due(0), Some(101 * HOUR));
}

/// A job takes no more L0 files than one may hold.
#[test]
fn a_backlog_is_left_to_the_file_count() {
    let mut b = Bucket::new();
    assert!(whole(&b.set, 20, 0).is_none());
    (0..5).for_each(|i| b.fold(&dels(1, i..i + 1, u64::from(i))));
    assert!(whole(&b.set, 4, 0).is_none());
    let job = whole(&b.set, 5, 9).unwrap();
    assert_eq!((job.level, job.seq, job.horizon), (1, 0, 9));
    assert_eq!((job.inputs.len(), job.bottom), (5, true));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 300,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x5C55_7002),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// AC-477: after the merge, at whatever horizon, nothing is due at that horizon: a merge never
    /// calls for the next. And every snapshot from the horizon on reads as before.
    #[test]
    fn a_merge_leaves_nothing_due(
        ops in prop::collection::vec((1u64..4, 0u32..12, any::<bool>()), 1..120),
        cuts in prop::collection::btree_set(1usize..120, 0..6),
        merge_at in prop::option::of(1u64..120),
        horizon in 1u64..130,
        small in any::<bool>(),
        revoked in prop::option::of(1u64..4),
        planned in any::<bool>(),
    ) {
        let commits: Vec<Commit> = ops
            .iter()
            .enumerate()
            .map(|(i, &(db, k, put))| {
                let k = key(db, 0, k);
                let op = if put { Op::Put(k, noise(i as u64, 40)) } else { Op::Del(k) };
                (at(i as u64, 1), op)
            })
            .collect();
        let options = Options {
            target_bytes: if small { 200 } else { 1 << 20 },
            max_bytes: if small { 400 } else { 1 << 20 },
            ..Options::default()
        };
        let mut b = Bucket::new();
        let mut from = 0;
        for to in cuts.into_iter().chain([commits.len()]) {
            let to = to.min(commits.len());
            if to > from {
                b.fold(&commits[from..to]);
            }
            if let Some(h) = merge_at.filter(|_| from == 0) {
                // An earlier one, at an earlier horizon.
                b.merge_to(at(h.min(horizon).min(to as u64), 0), &options);
            }
            from = from.max(to);
        }
        if b.set.ssts.is_empty() {
            return Ok(());
        }
        let h = at(horizon, 0);
        if let Some(db) = revoked {
            b.keys.revoke(db);
        }
        if planned {
            // One that takes L0 files only leaves the run's reasons in place, and adds none.
            let few = Policy { l0_ratio_pct: 1 << 40, l0_files_max: 200, l0_merge_files: 2, l0_alike_pct: 300 };
            if let Some(job) = plan(&b.set, &few, h) {
                let out = b.store.run(&job, &b.set, &b.keys, &options).unwrap();
                out.edit(&job, &mut b.set).unwrap();
            }
        }
        if !b.set.ssts.is_empty() {
            b.merge_to(h, &options);
        }
        let dead = Dead::of(&b.set, &Prices::default(), &b.keys);
        prop_assert_eq!(dead.due(&DeadRows::default(), h), None);
        if let Some(db) = revoked {
            b.keys.grant(db);
        }
        let keys: &dyn Keyring = &b.keys;
        for s in [h, at(horizon + 3, 0), ALL] {
            prop_assert_eq!(b.store.read(&b.set, keys, s), model(&commits, &[], s));
        }
    }
}
