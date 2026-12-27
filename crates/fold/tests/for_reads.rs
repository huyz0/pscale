//! AC-608 to AC-611: merges that reads pay for by what they do in vain.

mod group;

use std::sync::Arc;

use group::{Group, HOUR, Rows, key};
use pscale_blob::Op;
use pscale_bucket::{At, Cursor, View};
use pscale_clock::Timestamp;
use pscale_fold::compact::{Policy, Prices, l0_files};
use pscale_fold::{Folder, Settings};
use pscale_sst::KeyRange;
use pscale_sst::zone::NoZones;

/// Rows of the run.
const ROWS: u32 = 2_000;

/// Merges for no other reason, at 200 millionths of a core-second for the PUTs of the smallest.
fn settings() -> Settings {
    let mut s = Settings::default();
    s.policy = Policy {
        l0_ratio_pct: 1_000_000,
        l0_merge_files: 19,
        ..s.policy
    };
    s.dead.within = std::time::Duration::MAX;
    s.dead.prices = Prices {
        get: 0,
        put: 100,
        gb_day: 0,
        merge_gib: 0,
    };
    s
}

fn rows(from: u32, to: u32, v: u8) -> Rows {
    // Bytes that no codec makes much smaller.
    let word = |i: u32, n: u32| (i ^ n << 20 ^ u32::from(v) << 27).wrapping_mul(2_654_435_761);
    let value = |i| (0..25).flat_map(move |n| (word(i, n) ^ word(i, n) >> 15).to_le_bytes());
    let row = |i| (key(2, i), Some(value(i).collect()));
    (from..to).map(row).collect()
}

/// A run of `ROWS` rows.
fn with_run(s: Settings) -> (Group, Folder<NoZones>) {
    // The first files make the run, then nothing does.
    let g = Group::new(s);
    g.elect(0);
    g.due(0, true);
    let mut f = g.folder(0);
    for i in 0..19 {
        g.commit(0, &rows(i * ROWS / 19, (i + 1) * ROWS / 19, 1));
        g.maintain(0, &mut f).unwrap();
    }
    assert!(set(&f).0 == 0 && set(&f).1 > 0, "{:?}", set(&f));
    (g, f)
}

/// New files, and the entries of all.
fn set(f: &Folder<NoZones>) -> (usize, u32) {
    let set = &f.manifest().unwrap().set;
    let entries = |e: &pscale_sst::manifest::SstEntry| -> u32 {
        e.meta.dbs.iter().map(|d| d.counts.entries).sum()
    };
    (l0_files(set), set.ssts.iter().map(entries).sum())
}

fn commit(g: &Group, f: &mut Folder<NoZones>, rows: &[(Vec<u8>, Option<Vec<u8>>)]) {
    g.commit(0, rows);
    g.maintain(0, f).unwrap();
}

fn view(g: &Group) -> Arc<View> {
    g.nodes[0].view().unwrap()
}

/// `n` lookups of rows that only the run has.
fn look(g: &Group, n: u32) {
    let v = view(g);
    g.run(async {
        for i in 0..n {
            let got = v.get(&key(2, 501 + i % 400), Timestamp::MAX).await;
            assert!(got.unwrap().is_some());
        }
    });
}

/// Scans all, `n` times.
fn scan(g: &Group, n: u32) -> u32 {
    let mut rows = 0;
    for _ in 0..n {
        let mut c = Cursor::new(view(g), KeyRange::all(), Timestamp::MAX);
        rows = 0;
        loop {
            match c.advance().unwrap() {
                At::Row => rows += 1,
                At::Fill => g.run(c.fill()).unwrap(),
                At::End => break,
            }
            // Most rows and deletes are passed by runs.
            c.run(None, |_, _, _| {
                rows += 1;
                true
            })
            .unwrap();
        }
    }
    rows
}

/// AC-608: three new files, each asked for keys that it may have, become one once that cost more than two PUTs.
#[test]
fn new_files_become_one_once_lookups_paid_for_it() {
    for on in [true, false] {
        let mut s = settings();
        s.for_reads = on;
        // The merge of all costs more than one of the new ones.
        s.dead.prices.merge_gib = 10_000_000;
        let (g, mut f) = with_run(s);
        for v in 2..5 {
            commit(
                &g,
                &mut f,
                &[rows(500, 501, v), rows(1_000, 1_001, v)].concat(),
            );
        }
        assert_eq!(set(&f).0, 3);
        let before = g.served(Op::Put);
        // Two looks more than one new file takes, at 160 ns: 192 µs of 200 for the PUTs and some for the bytes.
        look(&g, 600);
        g.maintain(0, &mut f).unwrap();
        assert_eq!((set(&f).0, g.served(Op::Put) - before), (3, 0), "too early");
        look(&g, 150);
        g.maintain(0, &mut f).unwrap();
        assert_eq!(set(&f).0, if on { 1 } else { 3 });
        g.assert_reads(0, g.now());
        if !on {
            continue;
        }
        // One new file is none too many, and to put it into the run costs far more.
        let puts = g.served(Op::Put);
        look(&g, 1_000);
        g.maintain(0, &mut f).unwrap();
        assert_eq!((set(&f).0, g.served(Op::Put)), (1, puts));
    }
}

/// AC-609: deleted rows go once scans have paid for that, and count for nothing while a snapshot needs them.
#[test]
fn dead_rows_go_once_scans_paid_for_it() {
    for held in [false, true] {
        let (g, mut f) = with_run(settings());
        let open = g.now();
        if held {
            g.nodes[0].hold(open);
        }
        // Every other row.
        let gone: Rows = (0..ROWS / 2).map(|i| (key(2, 2 * i), None)).collect();
        commit(&g, &mut f, &gone);
        assert_eq!(set(&f), (1, ROWS + ROWS / 2));
        assert_eq!(scan(&g, 1), ROWS / 2);
        g.maintain(0, &mut f).unwrap();
        assert_eq!(set(&f).0, 1, "too early");
        // 2,000 dead entries each.
        assert_eq!(scan(&g, 30), ROWS / 2);
        g.maintain(0, &mut f).unwrap();
        if held {
            assert_eq!(set(&f), (1, ROWS + ROWS / 2));
            g.assert_reads(0, open);
            g.nodes[0].release();
            g.maintain(0, &mut f).unwrap();
        }
        assert_eq!(set(&f), (0, ROWS / 2));
        g.assert_reads(0, g.now());
        // What it saved is not counted again, and nothing is left to do.
        let puts = g.served(Op::Put);
        scan(&g, 100);
        g.maintain(0, &mut f).unwrap();
        g.advance(2 * HOUR);
        g.maintain(0, &mut f).unwrap();
        assert_eq!(g.served(Op::Put), puts);
    }
}

/// What was read under one leadership pays for no merge of the next, which may find other files.
#[test]
fn a_new_leadership_counts_anew() {
    let mut s = settings();
    s.dead.prices.merge_gib = 10_000_000;
    let (g, mut f) = with_run(s);
    for v in 2..5 {
        let rows = [rows(500, 501, v), rows(1_000, 1_001, v)].concat();
        commit(&g, &mut f, &rows);
    }
    let files = g.files(0);
    let round = || {
        g.run(files.maintain(&g.tenure(0), &g.nodes[0])).unwrap();
        l0_files(&view(&g).manifest().set)
    };
    // The folder's own term is over.
    g.elect(0);
    assert_eq!(round(), 3);
    look(&g, 400);
    g.elect(0);
    assert_eq!(round(), 3);
    look(&g, 400);
    assert_eq!(round(), 3, "256 µs, of which 128 count");
    look(&g, 400);
    assert_eq!(round(), 1);
}

/// AC-611: files without reads, and reads that find all in one file, start no merge.
#[test]
fn reads_that_waste_nothing_pay_for_nothing() {
    let (g, mut f) = with_run(settings());
    let puts = g.served(Op::Put);
    look(&g, 5_000);
    assert_eq!(scan(&g, 50), ROWS);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(g.served(Op::Put), puts);
    // One more file that nobody reads.
    commit(&g, &mut f, &rows(ROWS, ROWS + 10, 2));
    let puts = g.served(Op::Put);
    g.maintain(0, &mut f).unwrap();
    assert_eq!((set(&f).0, g.served(Op::Put)), (1, puts));
}
