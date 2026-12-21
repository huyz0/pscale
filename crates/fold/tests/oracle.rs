//! AC-104: Postgres 17 is the oracle. `tests/oracle/seed-*.txt` are transactions recorded from
//! Postgres by `scripts/compaction-oracle.sh` with a hash of every table it read after each
//! one. The same writes are folded into L0 every 40 transactions, compacted L0 into the run, L0
//! into L0 and L0 into the run again, then with the drops added as manifest drops, a bottom
//! job; reads at every timestamp the horizon keeps equal Postgres's rows.

mod common;

use common::{Commit, Op, Store, TestKeys, key, table_range};
use pscale_crypto::Sha256;
use pscale_fold::compact::{Job, Options, Policy, plan};
use pscale_sst::entry::KeyRange;
use pscale_sst::manifest::SstSet;
use std::collections::BTreeMap;

/// A table: (database, table).
type Table = (u64, u32);

const FOLD_EVERY: u64 = 40;
const HORIZON: u64 = 200;

/// One transcript: its writes, its table drops, and what Postgres read after each
/// transaction, by table: (ts, rows, sha256 hex).
struct Transcript {
    commits: Vec<Commit>,
    drops: BTreeMap<Table, u64>,
    reads: BTreeMap<Table, Vec<(u64, usize, String)>>,
    last: u64,
}

fn parse(text: &str) -> Transcript {
    let mut t = Transcript {
        commits: Vec::new(),
        drops: BTreeMap::new(),
        reads: BTreeMap::new(),
        last: 0,
    };
    let mut ts = 0;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.splitn(5, ' ').collect();
        let n = |i: usize| f[i].parse::<u64>().unwrap();
        let table = || (n(1), n(2) as u32);
        match f[0] {
            "T" => ts = n(1),
            "P" => t.commits.push((
                ts,
                Op::Put(
                    key(n(1), n(2) as u32, n(3) as u32),
                    f[4].as_bytes().to_vec(),
                ),
            )),
            "D" => t
                .commits
                .push((ts, Op::Del(key(n(1), n(2) as u32, n(3) as u32)))),
            "R" => t
                .commits
                .push((ts, Op::Range(table_range(n(1), n(2) as u32)))),
            "X" => {
                t.drops.insert(table(), ts);
            }
            "H" => t
                .reads
                .entry(table())
                .or_default()
                .push((ts, n(3) as usize, f[4].to_string())),
            other => panic!("transcript line {other}"),
        }
    }
    t.last = ts;
    t
}

/// Postgres's (rows, sha) for `table` at `ts`: its last read at or before `ts`.
fn postgres(t: &Transcript, table: Table, ts: u64) -> (usize, String) {
    let empty = (0, hex(&Sha256::new().finish()));
    if t.drops.get(&table).is_some_and(|&d| d <= ts) {
        return empty;
    }
    t.reads
        .get(&table)
        .and_then(|r| r.iter().rev().find(|(at, _, _)| *at <= ts))
        .map_or(empty, |(_, n, h)| (*n, h.clone()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// pscale's (rows, sha) for every table at `ts`, hashed as the transcript hashes.
fn pscale(
    store: &Store,
    set: &SstSet,
    keys: &TestKeys,
    ts: u64,
) -> BTreeMap<Table, (usize, String)> {
    let mut rows: BTreeMap<Table, Vec<(u32, String)>> = BTreeMap::new();
    for (k, v) in store.read(set, keys, ts) {
        let db = u64::from_be_bytes(k[..8].try_into().unwrap());
        let table = u32::from_be_bytes(k[8..12].try_into().unwrap());
        let row = u32::from_be_bytes(k[12..16].try_into().unwrap());
        rows.entry((db, table))
            .or_default()
            .push((row, String::from_utf8(v.to_vec()).unwrap()));
    }
    rows.into_iter()
        .map(|(table, rs)| {
            let mut h = Sha256::new();
            for (k, v) in &rs {
                h.update(format!("{k}={v}\n").as_bytes());
            }
            (table, (rs.len(), hex(&h.finish())))
        })
        .collect()
}

/// Compares every table at every snapshot in `from..=to`; `skip` leaves a table out.
fn compare(
    t: &Transcript,
    store: &Store,
    set: &SstSet,
    keys: &TestKeys,
    (from, to): (u64, u64),
    stage: &str,
    skip: impl Fn(Table, u64) -> bool,
) -> usize {
    let empty = (0, hex(&Sha256::new().finish()));
    let mut compared = 0;
    for ts in from..=to {
        let got = pscale(store, set, keys, ts);
        for db in 1..=3u64 {
            for table in 0..2u32 {
                if skip((db, table), ts) {
                    continue;
                }
                let ours = got
                    .get(&(db, table))
                    .cloned()
                    .unwrap_or_else(|| empty.clone());
                assert_eq!(
                    ours,
                    postgres(t, (db, table), ts),
                    "{stage}: table {table} of database {db} at {ts}"
                );
                compared += 1;
            }
        }
    }
    compared
}

/// Folds the transactions after `done` through `upto`, one L0 SST per 40, seq = its number.
fn fold_through(
    t: &Transcript,
    store: &mut Store,
    set: &mut SstSet,
    keys: &TestKeys,
    (done, upto): (u64, u64),
) {
    for lo in (done..upto).step_by(FOLD_EVERY as usize) {
        let batch: Vec<Commit> = t
            .commits
            .iter()
            .filter(|(ts, _)| *ts > lo && *ts <= lo + FOLD_EVERY)
            .cloned()
            .collect();
        store.fold(set, &batch, lo / FOLD_EVERY + 1, keys);
    }
}

fn run(store: &mut Store, set: &mut SstSet, keys: &TestKeys, job: &Job) -> u64 {
    let out = store.run(job, set, keys, &Options::default()).unwrap();
    out.edit(job, set).unwrap();
    out.stats.dropped
}

fn check_seed(text: &str) {
    let t = parse(text);
    let keys = TestKeys::new();
    let mut store = Store::default();
    let mut set = SstSet::default();
    // Before the drops are in the manifest a dropped table still shows its rows.
    let undropped = |table: Table, ts: u64| t.drops.get(&table).is_some_and(|&d| d <= ts);

    // Folds alone: every snapshot.
    fold_through(&t, &mut store, &mut set, &keys, (0, 160));
    let mut n = compare(&t, &store, &set, &keys, (1, 160), "folds", undropped);

    // L0 into the run (none yet) at 120.
    let policy = Policy {
        l0_merge_files: 4,
        ..Policy::default()
    };
    let job = plan(&set, &policy, 120).unwrap();
    assert_eq!(job.level, 1);
    run(&mut store, &mut set, &keys, &job);
    n += compare(
        &t,
        &store,
        &set,
        &keys,
        (120, 160),
        "into the run",
        undropped,
    );

    // L0 into L0 above the run at the horizon.
    fold_through(&t, &mut store, &mut set, &keys, (160, 240));
    let policy = Policy {
        l0_merge_files: 2,
        l0_ratio_pct: 100_000,
        ..Policy::default()
    };
    let job = plan(&set, &policy, HORIZON).unwrap();
    assert_eq!((job.level, job.inputs.len()), (0, 2));
    run(&mut store, &mut set, &keys, &job);
    n += compare(
        &t,
        &store,
        &set,
        &keys,
        (HORIZON, 240),
        "L0 into L0",
        undropped,
    );

    // The rest, and L0 into the run at the horizon: a bottom job.
    fold_through(&t, &mut store, &mut set, &keys, (240, t.last));
    // Every L0 file into the run: a ratio of 0 sends L0 there whatever its bytes.
    let policy = Policy {
        l0_ratio_pct: 0,
        l0_merge_files: 1,
        ..Policy::default()
    };
    let job = plan(&set, &policy, HORIZON).unwrap();
    assert!(job.level == 1 && job.bottom);
    run(&mut store, &mut set, &keys, &job);
    n += compare(
        &t,
        &store,
        &set,
        &keys,
        (HORIZON, t.last),
        "into the run again",
        undropped,
    );

    // The drops as manifest drops: a table dropped at d reads as empty from d on, and is
    // hidden at every snapshot, so below d it is not compared. A bottom job drops its rows.
    for (&(db, table), &d) in &t.drops {
        set.add_drop(&table_range(db, table), d, &keys).unwrap();
    }
    let hidden = |table: Table, ts: u64| t.drops.get(&table).is_some_and(|&d| d > ts);
    n += compare(&t, &store, &set, &keys, (HORIZON, t.last), "drops", hidden);
    let job = Job {
        inputs: set.ssts.clone(),
        range: KeyRange::all(),
        horizon: HORIZON,
        bottom: true,
        level: 1,
        seq: 0,
    };
    let dropped = run(&mut store, &mut set, &keys, &job);
    assert!(t.drops.is_empty() || dropped > 0, "the drops' rows went");
    n += compare(
        &t,
        &store,
        &set,
        &keys,
        (HORIZON, t.last),
        "drops compacted",
        hidden,
    );
    assert!(n > 3_000, "{n} table reads compared");
}

#[test]
fn seed_1_matches_postgres() {
    check_seed(include_str!("oracle/seed-1.txt"));
}

#[test]
fn seed_2_matches_postgres() {
    check_seed(include_str!("oracle/seed-2.txt"));
}

#[test]
fn seed_3_matches_postgres() {
    check_seed(include_str!("oracle/seed-3.txt"));
}
