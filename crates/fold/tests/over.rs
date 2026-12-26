//! AC-510 to AC-512: marks that a table's or an index's rows are over, in merges and in when one is due.

mod common;

use common::{Commit, Op, Store, TestKeys, model};
use proptest::prelude::*;
use pscale_fold::compact::dead::{Dead, whole};
use pscale_fold::compact::{DeadRows, Options, Policy, Prices, plan};
use pscale_sst::manifest::SstSet;
use pscale_sst::over;
use std::time::Duration;

/// What the keys of index `i` of table `t` begin with.
fn prefix(db: u64, t: u32, i: u32) -> Vec<u8> {
    let mut k = db.to_be_bytes().to_vec();
    k.extend_from_slice(&t.to_be_bytes());
    k.extend_from_slice(&i.to_be_bytes());
    k
}

fn row(db: u64, t: u32, i: u32, k: u32) -> Vec<u8> {
    let mut key = prefix(db, t, i);
    key.push(1);
    key.extend_from_slice(&k.to_be_bytes());
    key
}

fn end(db: u64, t: u32, i: u32, rows: u32) -> Op {
    Op::Put(prefix(db, t, i), over::value(rows, false).to_vec())
}

fn puts(ts: u64, db: u64, t: u32, i: u32, rows: std::ops::Range<u32>) -> Vec<Commit> {
    let put = |k| (ts, Op::Put(row(db, t, i, k), vec![k as u8; 100]));
    rows.map(put).collect()
}

struct Bucket {
    keys: TestKeys,
    store: Store,
    set: SstSet,
    seq: u64,
    options: Options,
}

impl Bucket {
    fn new() -> Self {
        Bucket {
            keys: TestKeys::new(),
            store: Store::default(),
            set: SstSet::default(),
            seq: 0,
            options: Options::default(),
        }
    }

    fn fold(&mut self, commits: &[Commit]) {
        self.seq += 1;
        self.store
            .fold(&mut self.set, commits, self.seq, &self.keys);
    }

    fn merge(&mut self, horizon: u64) {
        // None if there are no files.
        if let Some(job) = whole(&self.set, usize::MAX, horizon) {
            self.run(&job);
        }
    }

    fn run(&mut self, job: &pscale_fold::compact::Job) {
        let out = self.store.run(job, &self.set, &self.keys, &self.options);
        out.unwrap().edit(job, &mut self.set).unwrap();
    }

    fn entries(&self) -> u64 {
        self.set.ssts.iter().map(|e| e.meta.entries).sum()
    }

    fn due(&self, rules: &DeadRows, horizon: u64) -> Option<u64> {
        Dead::of(&self.set, &rules.prices, &self.keys).due(rules, horizon)
    }
}

/// AC-510: rows below the horizon go with their mark, those beside them stay.
#[test]
fn a_merge_drops_what_is_over_and_the_mark() {
    let mut b = Bucket::new();
    for t in 1..=3 {
        b.fold(&puts(1, 7, t, 0, 0..50));
        b.fold(&puts(2, 7, t, 9, 0..50));
    }
    // The last index of the bucket too, whose rows end it.
    let mut both = vec![(5, end(7, 2, 0, 50)), (5, end(7, 3, 9, 50))];
    // Of the same commit, and nobody's either.
    both.push((5, Op::Put(row(7, 2, 0, 99), vec![1])));
    b.fold(&both);
    b.merge(4);
    assert_eq!(b.entries(), 303, "a snapshot before may read them");
    b.merge(5);
    assert_eq!(b.entries(), 200);
    let left = b.store.read(&b.set, &b.keys, 9);
    let is_over = |k: &[u8]| k.starts_with(&prefix(7, 2, 0)) || k.starts_with(&prefix(7, 3, 9));
    assert_eq!(left.len(), 200);
    assert!(!left.keys().any(|k| is_over(k)));
}

/// AC-510: a merge of new files alone takes their rows but leaves the mark for the older ones.
#[test]
fn a_mark_stays_until_the_run_is_merged() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 7, 1, 0, 0..1_000));
    b.merge(1);
    b.fold(&puts(2, 7, 1, 0, 0..10));
    b.fold(&[(3, end(7, 1, 0, 1_000))]);
    let policy = Policy {
        l0_merge_files: 2,
        l0_alike_pct: u64::MAX,
        l0_ratio_pct: 1_000,
        ..Policy::default()
    };
    let job = plan(&b.set, &policy, 3).unwrap();
    assert!(!job.bottom);
    b.run(&job);
    assert_eq!(b.entries(), 1_001);
    b.merge(3);
    assert_eq!(b.entries(), 0);
}

/// AC-511: the mark says how many rows are over, so that a large table is due sooner than a small one.
#[test]
fn a_dropped_table_is_due_by_its_size() {
    let day = 24 * 3_600_000_000_u64;
    let due = |rows: u32, of: u32| {
        let mut b = Bucket::new();
        b.fold(&puts(1, 7, 1, 0, 0..rows));
        b.fold(&puts(1, 7, 2, 0, rows..of));
        b.merge(1);
        b.fold(&[(2, end(7, 1, 0, rows))]);
        let rules = DeadRows {
            within: Duration::from_secs(1_000 * 24 * 3600),
            prices: Prices {
                gb_day: 1_000_000_000,
                ..Prices::default()
            },
        };
        assert_eq!(b.due(&rules, 1), None, "a snapshot before may read them");
        let at = b.due(&rules, 2).unwrap();
        b.merge(2);
        assert_eq!(b.due(&rules, u64::MAX - 1), None);
        assert_eq!(b.entries(), u64::from(of - rows));
        at
    };
    let (few, many) = (due(1_000, 10_000), due(9_000, 10_000));
    assert!(many < few / 8 && few < 1_000 * day, "{many} and {few}");
}

/// AC-511: as soon as if each row had been deleted.
#[test]
fn a_mark_counts_as_deletes_of_the_rows_do() {
    let rules = DeadRows {
        within: Duration::from_secs(1_000 * 24 * 3600),
        prices: Prices {
            gb_day: 1_000_000_000,
            ..Prices::default()
        },
    };
    let due = |ends: Vec<Commit>| {
        // Of rows that don't compress, beside which a delete is small.
        let row = |t, k: u32| {
            let mut x = u64::from(k + 5_000 * t) * 2 + 1;
            let mut byte = || {
                x = x.wrapping_mul(6_364_136_223_846_793_005).rotate_left(23);
                x as u8
            };
            let value = (0..1_000).map(|_| byte()).collect();
            (1, Op::Put(self::row(7, t, 0, k), value))
        };
        let mut b = Bucket::new();
        for t in 1..=2 {
            b.fold(&(0..1_000).map(|k| row(t, k)).collect::<Vec<_>>());
        }
        b.merge(1);
        b.fold(&ends);
        b.due(&rules, 2).unwrap()
    };
    let marked = due(vec![(2, end(7, 1, 0, 1_000))]);
    let each = (0..1_000).map(|k| (2, Op::Del(row(7, 1, 0, k)))).collect();
    let deleted = due(each);
    // The deletes take some room of their own.
    assert!(
        marked.abs_diff(deleted) < marked / 10,
        "{marked} and {deleted}"
    );
}

/// AC-511: however small, it goes in time.
#[test]
fn a_dropped_table_goes_in_time() {
    let mut b = Bucket::new();
    b.fold(&puts(1, 7, 1, 0, 0..1));
    b.merge(1);
    b.fold(&[(2, end(7, 1, 0, 0))]);
    let rules = DeadRows {
        within: Duration::from_micros(77),
        prices: Prices {
            gb_day: 0,
            ..Prices::default()
        },
    };
    assert_eq!(b.due(&rules, 2), Some(77));
    // One that nothing older had a row for.
    let mut b = Bucket::new();
    b.fold(&[(2, end(7, 1, 0, 0))]);
    assert_eq!(b.due(&rules, 2), Some(77));
    b.merge(2);
    assert_eq!((b.entries(), b.due(&rules, 9)), (0, None));
}

/// What a random history does at one timestamp: rows of a table's index, or its end.
#[derive(Clone, Debug)]
enum Step {
    Rows(u32, u32, Vec<(u32, bool)>),
    End(u32, u32),
}

fn step() -> impl Strategy<Value = Step> {
    let rows = proptest::collection::vec((0u32..6, any::<bool>()), 1..6);
    prop_oneof![
        4 => (1u32..4, 0u32..2, rows).prop_map(|(t, i, r)| Step::Rows(t, i, r)),
        1 => (1u32..4, 0u32..2).prop_map(|(t, i)| Step::End(t, i)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    /// AC-512: after any folds, in any order of the log, and merges of any files, every snapshot at or above the horizon
    /// reads what it did, but for rows that are over by then; and once all are merged nothing is left of those.
    #[test]
    fn who_does_not_see_the_drop_reads_on(
        steps in proptest::collection::vec(step(), 1..25),
        order in any::<u64>(),
        small in any::<bool>(),
        merges in proptest::collection::vec((1usize..4, 1u64..30, any::<bool>()), 1..12),
    ) {
        // A number is not used again once it is over.
        let mut ended: Vec<(Vec<u8>, u64)> = Vec::new();
        let mut groups: Vec<Vec<Commit>> = Vec::new();
        for (n, s) in steps.iter().enumerate() {
            let ts = n as u64 + 1;
            let (Step::Rows(t, i, _) | Step::End(t, i)) = s;
            // Of two databases.
            let db = 7 + u64::from(*t == 3);
            let p = prefix(db, *t, *i);
            if ended.iter().any(|(e, _)| *e == p) {
                continue;
            }
            groups.push(match s {
                Step::Rows(_, _, rows) => {
                    let mut seen = std::collections::BTreeMap::new();
                    for (k, put) in rows {
                        let key = row(db, *t, *i, *k);
                        seen.insert(*k, if *put { Op::Put(key, vec![ts as u8; 9]) } else { Op::Del(key) });
                    }
                    seen.into_values().map(|op| (ts, op)).collect()
                }
                Step::End(..) => {
                    ended.push((p, ts));
                    vec![(ts, end(db, *t, *i, 3)), (ts, Op::Put(row(db, *t, *i, 90), vec![9]))]
                }
            });
        }
        // Neighbours in the log change places.
        for n in 1..groups.len() {
            if order >> (n % 64) & 1 == 1 {
                groups.swap(n - 1, n);
            }
        }
        let last = steps.len() as u64 + 1;
        let mut b = Bucket::new();
        if small {
            // Files end between a mark and its rows.
            (b.options.target_bytes, b.options.max_bytes) = (1, 1);
        }
        let (mut horizon, mut at) = (0, 0);
        let mut merges = merges.into_iter().cycle();
        while at < groups.len() {
            let (take, up, all) = merges.next().unwrap();
            let to = (at + take).min(groups.len());
            b.fold(&groups[at..to].concat());
            at = to;
            let left = groups[at..].iter().flatten().map(|c| c.0 - 1).min().unwrap_or(last);
            horizon = left.min(horizon + up);
            let policy = Policy { l0_merge_files: 2, l0_alike_pct: u64::MAX, ..Policy::default() };
            let job = match all {
                true => whole(&b.set, usize::MAX, horizon),
                false => plan(&b.set, &policy, horizon),
            };
            if let Some(job) = job {
                b.run(&job);
            }
            let done = groups[..at].concat();
            for s in horizon..=last {
                let seen = |rows: std::collections::BTreeMap<Vec<u8>, bytes::Bytes>| {
                    let over = |k: &Vec<u8>| ended.iter().any(|(p, t)| k.starts_with(p) && *t <= s);
                    rows.into_iter().filter(|(k, _)| !over(k)).collect::<Vec<_>>()
                };
                prop_assert_eq!(seen(b.store.read(&b.set, &b.keys, s)), seen(model(&done, &[], s)), "at {}", s);
            }
        }
        b.merge(last);
        let left = b.store.read(&b.set, &b.keys, last);
        prop_assert!(!left.keys().any(|k| ended.iter().any(|(p, _)| k.starts_with(p))));
        prop_assert_eq!(b.entries(), left.len() as u64);
        prop_assert_eq!(b.due(&DeadRows::default(), last), None);
    }
}
