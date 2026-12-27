//! AC-10: over random appends, overwrites, hard states, commits and purges of many groups in
//! one file set, a reopen returns exactly what the model holds; files are deleted once purged,
//! and a reopen never needs a deleted one.

mod common;

use common::{Model, Op, first_diff, same};
use pscale_logstore::{LogStore, Options};
use pscale_sim::{Entropy, SimDisk};

const SEEDS: u64 = 300;

fn small() -> Options {
    Options {
        file_bytes: 32 << 10,
        ..Options::default()
    }
}

fn run(seed: u64) {
    let mut rng = Entropy::new(seed);
    let (mut store, found) = LogStore::open(SimDisk::new(), small()).unwrap();
    assert!(found.is_empty());
    let mut model = Model::default();
    let mut max_files = 0;
    for step in 0..400 {
        let op = model.random_op(&mut rng, 6);
        model.apply(&op, &mut store).unwrap();
        max_files = max_files.max(store.files().len());
        if rng.chance(0.03) || step == 399 {
            store.flush().unwrap();
            let flushed = model.clone();
            let disk = store.into_disk();
            let (s, found) = LogStore::open(disk, small()).unwrap();
            assert!(
                same(&found, &flushed),
                "seed {seed} step {step}: reopen differs\n{}",
                first_diff(&found, &flushed)
            );
            store = s;
        }
    }
    // Purged files went: the live set stays bounded although the history kept growing.
    assert!(max_files < 40, "seed {seed}: {max_files} live files");
}

#[test]
fn reopen_returns_exactly_the_model() {
    for seed in 0..SEEDS {
        run(seed);
    }
}

#[test]
fn files_are_deleted_once_every_group_purged_past_them() {
    let mut rng = Entropy::new(7);
    let (mut store, _) = LogStore::open(SimDisk::new(), small()).unwrap();
    let mut model = Model::default();
    for _ in 0..2_000 {
        let g = rng.below(3);
        let from = model.last(g) + 1;
        let op = Op::Append {
            group: g,
            from,
            n: 4,
            term: 1,
        };
        model.apply(&op, &mut store).unwrap();
        store.flush().unwrap();
        if model.last(g) > model.base(g) + 8 {
            let index = model.last(g) - 4;
            model
                .apply(&Op::Purge { group: g, index }, &mut store)
                .unwrap();
        }
    }
    store.flush().unwrap();
    let files = store.files();
    assert!(files.len() <= 4, "live files {files:?}");
    assert!(files[0] > 10, "old files deleted: {files:?}");
    let disk = store.into_disk();
    let (_, found) = LogStore::open(disk, small()).unwrap();
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
}

#[test]
fn a_forgotten_group_keeps_no_file_alive_and_does_not_come_back() {
    let (mut store, _) = LogStore::open(SimDisk::new(), small()).unwrap();
    let mut model = Model::default();
    model
        .apply(
            &Op::Append {
                group: 9,
                from: 1,
                n: 3,
                term: 1,
            },
            &mut store,
        )
        .unwrap();
    model
        .apply(&Op::HardState { group: 9, term: 4 }, &mut store)
        .unwrap();
    store.flush().unwrap();
    let first = store.files()[0];
    // Group 9 leaves; group 0 keeps writing and purging.
    store.forget(9);
    model.groups.remove(&9);
    for _ in 0..400 {
        let from = model.last(0) + 1;
        model
            .apply(
                &Op::Append {
                    group: 0,
                    from,
                    n: 4,
                    term: 1,
                },
                &mut store,
            )
            .unwrap();
        store.flush().unwrap();
        let index = model.last(0) - 2;
        model
            .apply(&Op::Purge { group: 0, index }, &mut store)
            .unwrap();
    }
    store.flush().unwrap();
    assert!(!store.files().contains(&first), "group 9's file went");
    let disk = store.into_disk();
    let (_, found) = LogStore::open(disk, small()).unwrap();
    assert!(!found.contains_key(&9));
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
}

#[test]
fn a_group_forgotten_since_the_last_flush_is_gone_on_reopen() {
    let (mut store, _) = LogStore::open(SimDisk::new(), small()).unwrap();
    let mut model = Model::default();
    for group in [4, 9] {
        model
            .apply(
                &Op::Append {
                    group,
                    from: 1,
                    n: 3,
                    term: 1,
                },
                &mut store,
            )
            .unwrap();
    }
    store.flush().unwrap();
    // The forget record is replayed after the entries it drops.
    store.forget(9);
    model.groups.remove(&9);
    store.flush().unwrap();
    let (_, found) = LogStore::open(store.into_disk(), small()).unwrap();
    assert!(!found.contains_key(&9));
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
}
