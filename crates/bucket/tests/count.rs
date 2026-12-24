//! About how many entries the files have in a range: near the truth, from the index alone.

mod common;

use common::*;
use pscale_sst::KeyRange;

/// Keys `from..to` of `table`, each `step`, with values of `len` bytes.
fn rows(table: u32, (from, to): (u32, u32), step: usize, len: usize, t: u64) -> Vec<Row> {
    let keys = (from..to).step_by(step);
    keys.map(|k| (key(1, table, k), t, Some(vec![k as u8; len])))
        .collect()
}

fn of(table: u32, from: u32, to: u32) -> KeyRange {
    KeyRange {
        start: key(1, table, from),
        end: Some(key(1, table, to)),
    }
}

/// Two tables whose rows are of very different lengths, in a run of four files and two newer ones.
fn world() -> World {
    world_of(1024)
}

/// The same with index partitions of `partition` bytes.
fn world_of(partition: usize) -> World {
    let mut w = World::new(1024);
    w.writer.index_partition = partition;
    for i in 0..3 {
        let part = (i * 20_000, (i + 1) * 20_000);
        w.file(1, &rows(1, part, 1, 20, 1), &KeyRange::all());
    }
    let both = [
        rows(1, (60_000, 80_000), 1, 20, 1),
        rows(2, (0, 5_000), 1, 400, 1),
    ];
    w.file(1, &both.concat(), &KeyRange::all());
    w.file(0, &rows(1, (0, 80_000), 8, 20, 2), &KeyRange::all());
    w.file(0, &rows(2, (0, 5_000), 5, 400, 3), &KeyRange::all());
    w
}

#[test]
fn a_count_is_near_the_truth() {
    near_the_truth(&world());
}

/// So many blocks in a partition that only some are looked at.
#[test]
fn a_count_from_some_of_the_blocks_is_near_the_truth() {
    near_the_truth(&world_of(64 * 1024));
    // Rows that grow threefold half way.
    let mut w = World::new(1024);
    w.writer.index_partition = 64 * 1024;
    let uneven = [
        rows(1, (0, 20_000), 1, 20, 1),
        rows(1, (20_000, 40_000), 1, 60, 1),
    ];
    w.file(1, &uneven.concat(), &KeyRange::all());
    let v = w.view();
    for (from, to) in [
        (0, 40_000),
        (5_000, 35_000),
        (1_000, 15_000),
        (25_000, 39_000),
    ] {
        let (got, real) = (
            w.run(v.count(&of(1, from, to))).unwrap(),
            f64::from(to - from),
        );
        assert!((got - real).abs() <= real * 0.5, "{got} in {from}..{to}");
    }
}

fn near_the_truth(w: &World) {
    let v = w.view();
    // Each range, and how many entries it has with those of the newer files.
    for (table, from, to, real) in [
        (1, 0, 80_000, 90_000.0),
        (1, 10_000, 70_000, 67_500.0),
        (1, 25_000, 35_000, 11_250.0),
        (1, 500, 1_500, 1_125.0),
        (2, 0, 5_000, 6_000.0),
        (2, 1_000, 2_000, 1_200.0),
    ] {
        let got = w.run(v.count(&of(table, from, to))).unwrap();
        // The blocks of a kibibyte at its two ends, of each file.
        let (off, blocks) = ((got - real).abs(), 4.0 * 50.0);
        assert!(
            off <= real * 0.3 + blocks,
            "{got} of {real} in {table} {from}..{to}"
        );
    }
}

#[test]
fn a_range_with_nothing_counts_little() {
    let w = world();
    let v = w.view();
    let count = |r: &KeyRange| w.run(v.count(r)).unwrap();
    assert!(count(&of(1, 90_000, 95_000)) < 100.0);
    assert_eq!(
        count(&KeyRange {
            start: key(7, 1, 0),
            end: None
        }),
        0.0
    );
    assert_eq!(
        w.run(World::new(1024).view().count(&KeyRange::all()))
            .unwrap(),
        0.0
    );
}

#[test]
fn a_cold_count_reads_the_ends_of_each_chain_and_a_warm_one_nothing() {
    let w = world();
    let v = w.view();
    let all = of(1, 0, 80_000);
    let g0 = w.gets();
    let first = w.run(v.count(&all)).unwrap();
    // A section and two partitions, of two files of the run and of one newer file.
    assert!(w.gets() - g0 <= 3 * 3, "{} requests", w.gets() - g0);
    let g0 = w.gets();
    assert_eq!(w.run(v.count(&all)).unwrap(), first);
    assert_eq!(w.gets(), g0);
}
