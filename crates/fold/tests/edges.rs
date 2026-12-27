//! The cases a plain history does not reach: replayed commits, clipped inputs, a full
//! tombstone section, and a job given the wrong sources.

mod common;

use common::{Commit, Op, Store, TestKeys, key, model};
use pscale_fold::compact::{self, Options, Policy, plan};
use pscale_sst::Uncached;
use pscale_sst::entry::KeyRange;
use pscale_sst::error::Error;
use pscale_sst::manifest::SstSet;
use pscale_sst::meta::MAX_TOMBSTONES;
use pscale_sst::read::MemObject;
use pscale_sst::zone::NoZones;

fn merge2() -> Policy {
    Policy {
        l0_merge_files: 2,
        ..Policy::default()
    }
}

fn rows(dbs: std::ops::RangeInclusive<u64>, n: u32) -> Vec<Commit> {
    let mut c = Vec::new();
    let mut ts = 0;
    for db in dbs {
        for k in 0..n {
            ts += 1;
            c.push((ts, Op::Put(key(db, 0, k), vec![(ts % 251) as u8; 24])));
        }
    }
    c
}

/// A commit folded twice (a fold replayed after a crash) is written once.
#[test]
fn a_replayed_fold_is_written_once() {
    let keys = TestKeys::new();
    let commits = rows(1..=2, 300);
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, &commits, 1, &keys);
    store.fold(&mut set, &commits, 2, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    assert_eq!(out.stats.duplicates, commits.len() as u64);
    assert_eq!(out.stats.written, commits.len() as u64);
    out.edit(&job, &mut set).unwrap();
    let n = commits.len() as u64;
    assert_eq!(store.read(&set, &keys, n), model(&commits, &[], n));
}

/// Inputs listed with key-granular clips in two databases: the job's range is their hull,
/// keys outside a clip are not written, and the outputs' clip widens to database ids because
/// a key-granular range across two databases cannot be sealed.
#[test]
fn clipped_inputs_keep_their_clips_and_widen_the_outputs() {
    let keys = TestKeys::new();
    let commits = rows(1..=2, 100);
    let (a, b): (Vec<Commit>, Vec<Commit>) =
        commits.iter().cloned().partition(|(ts, _)| ts % 2 == 0);
    // Bounds longer than a database and table id are key-granular.
    let long = |db, k| [key(db, 0, k), vec![0]].concat();
    // Input a's clip starts at one of its own row keys: that row is inside.
    let clip1 = KeyRange::new(&key(1, 0, 5), &long(1, 50));
    let clip2 = KeyRange::new(&long(2, 10), &long(2, 60));
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold_clipped(&mut set, &a, 1, &clip1, &keys);
    store.fold_clipped(&mut set, &b, 2, &clip2, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    assert_eq!(job.range, KeyRange::new(&key(1, 0, 5), &long(2, 60)));
    assert!(
        a.iter()
            .any(|(_, op)| matches!(op, Op::Put(k, _) if *k == key(1, 0, 5)))
    );
    let before = store.read(&set, &keys, u64::MAX);
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    // Each input is read only inside its own clip, though the hull holds more of its rows.
    let inside = |c: &[Commit], clip: &KeyRange| {
        c.iter()
            .filter(|(_, op)| matches!(op, Op::Put(k, _) if clip.contains(k)))
            .count() as u64
    };
    assert_eq!(out.stats.read, inside(&a, &clip1) + inside(&b, &clip2));
    assert!(inside(&a, &job.range) > inside(&a, &clip1));
    for e in &out.entries {
        let b = e.clip.bounds();
        assert_eq!(b.start, 1u64.to_be_bytes());
        assert_eq!(b.end.as_deref(), Some(&3u64.to_be_bytes()[..]));
    }
    out.edit(&job, &mut set).unwrap();
    assert_eq!(store.read(&set, &keys, u64::MAX), before);
}

/// Of a file cut in two each half has one end of its keys. Neither is held against the sum of all of them.
#[test]
fn a_part_of_a_file_is_not_the_whole_of_it() {
    let keys = TestKeys::new();
    let commits = rows(1..=1, 100);
    let cut = [key(1, 0, 50), vec![0]].concat();
    let end = [key(1, 0, 99), vec![0]].concat();
    for clip in [
        KeyRange::new(&key(1, 0, 0), &cut),
        KeyRange::new(&cut, &end),
    ] {
        let mut set = SstSet::default();
        let mut store = Store::default();
        store.fold_clipped(&mut set, &commits, 1, &clip, &keys);
        store.fold(&mut set, &commits, 2, &keys);
        // Alone, so that the job is no wider than the clip.
        set.ssts.retain(|e| e.seq == 1);
        let policy = Policy {
            l0_merge_files: 1,
            l0_ratio_pct: 0,
            ..merge2()
        };
        let job = plan(&set, &policy, 0).unwrap();
        let options = Options::default();
        assert!(options.read_back);
        let out = store.run(&job, &set, &keys, &options).unwrap();
        assert!(
            (49..=51).contains(&out.stats.written),
            "{}",
            out.stats.written
        );
    }
}

/// More range tombstones than one SST holds: the output is cut and the next takes the rest.
#[test]
fn a_full_tombstone_section_cuts_the_output() {
    let keys = TestKeys::new();
    let mut commits = rows(1..=1, 10);
    let n = MAX_TOMBSTONES as u32 + 100;
    for i in 0..n {
        let ts = 100 + u64::from(i);
        let r = KeyRange::new(&key(1, 1, 2 * i), &key(1, 1, 2 * i + 1));
        commits.push((ts, Op::Range(r)));
    }
    let half = |r: usize| -> Vec<Commit> { commits.iter().skip(r).step_by(2).cloned().collect() };
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, &half(0), 1, &keys);
    store.fold(&mut set, &half(1), 2, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    assert_eq!(out.stats.tombstones, u64::from(n));
    assert_eq!(out.outputs.len(), 2);
    out.edit(&job, &mut set).unwrap();
    let s = u64::MAX;
    assert_eq!(store.read(&set, &keys, s), model(&commits, &[], s));
}

/// One source per input, or the job is refused before it reads anything.
#[test]
fn a_source_short_is_refused() {
    let keys = TestKeys::new();
    let commits = rows(1..=1, 10);
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, &commits, 1, &keys);
    store.fold(&mut set, &commits, 2, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let one = Uncached(MemObject(store.objects[&job.inputs[0].id].clone()));
    let mut outs = Store::default();
    let r = pollster::block_on(compact::run(
        &job,
        &set.drops,
        &[&one],
        &keys,
        NoZones,
        &Options::default(),
        &mut outs,
    ));
    assert!(matches!(r, Err(Error::Corrupt(_))));
}

/// AC-103's counts: at a bottom job above every commit each older version is shadowed, each
/// delete goes with every version below it, and one put per live key is written.
#[test]
fn a_bottom_job_counts_what_it_drops() {
    let keys = TestKeys::new();
    let (n, mut ts) = (400u32, 0u64);
    let mut commits = Vec::new();
    for round in 0..2u8 {
        for k in 0..n {
            ts += 1;
            commits.push((ts, Op::Put(key(1, 0, k), vec![round; 20])));
        }
    }
    for k in (0..n).step_by(4) {
        ts += 1;
        commits.push((ts, Op::Del(key(1, 0, k))));
    }
    let half = |r: usize| -> Vec<Commit> { commits.iter().skip(r).step_by(2).cloned().collect() };
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, &half(0), 1, &keys);
    store.fold(&mut set, &half(1), 2, &keys);
    let job = plan(&set, &merge2(), ts).unwrap();
    assert!(job.bottom);
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    let (dead, live) = (u64::from(n / 4), u64::from(n - n / 4));
    let s = &out.stats;
    assert_eq!(s.read, commits.len() as u64);
    assert_eq!(
        (s.written, s.shadowed, s.deletes),
        (live, live + 2 * dead, dead)
    );
    assert_eq!((s.duplicates, s.dropped, s.tombstones), (0, 0, 0));
    assert!(s.peak_writer_bytes > 0 && s.peak_input_bytes > 0);
    out.edit(&job, &mut set).unwrap();
    assert_eq!(store.read(&set, &keys, ts), model(&commits, &[], ts));
}

/// Range tombstones go into the output that holds their database: with outputs cut at each
/// database, each output's directory names one database, its tombstones' included.
#[test]
fn tombstones_go_with_their_database() {
    let keys = TestKeys::new();
    let mut commits = Vec::new();
    let mut ts = 0;
    for db in 1..=3u64 {
        for k in 0..200u32 {
            ts += 1;
            commits.push((ts, Op::Put(key(db, 0, k), vec![db as u8; 64])));
        }
        ts += 1;
        commits.push((
            ts,
            Op::Range(KeyRange::new(&key(db, 0, 50), &key(db, 0, 60))),
        ));
    }
    let half = |r: usize| -> Vec<Commit> { commits.iter().skip(r).step_by(2).cloned().collect() };
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, &half(0), 1, &keys);
    store.fold(&mut set, &half(1), 2, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let opts = Options {
        target_bytes: 1,
        ..Options::default()
    };
    let out = store.run(&job, &set, &keys, &opts).unwrap();
    assert_eq!(out.stats.tombstones, 3);
    let dbs: Vec<Vec<u64>> = out
        .outputs
        .iter()
        .map(|o| o.meta.dbs.iter().map(|r| r.db_id).collect())
        .collect();
    assert_eq!(dbs, vec![vec![1], vec![2], vec![3]]);
    out.edit(&job, &mut set).unwrap();
    assert_eq!(store.read(&set, &keys, ts), model(&commits, &[], ts));
}
