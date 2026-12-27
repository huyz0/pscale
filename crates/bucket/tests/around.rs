//! Scans that go around stretches without a row: what they find beside them, and what they ask the store
//! for (AC-600, AC-605).

mod common;

use std::sync::Arc;

use common::*;
use proptest::prelude::*;
use pscale_bucket::{At, Gone, MergeScan, View};
use pscale_sst::KeyRange;

struct Files {
    world: World,
    view: Arc<View>,
}

fn k(i: u32) -> Vec<u8> {
    key(1, 1, i)
}

fn range(a: u32, b: u32) -> KeyRange {
    KeyRange::new(&k(a), &k(b))
}

fn keys(of: impl IntoIterator<Item = u32>) -> Vec<Vec<u8>> {
    of.into_iter().map(k).collect()
}

/// Rows and deletes in memory.
type Memory<'a> = &'a [(u32, Option<&'a [u8]>)];

/// Whether `key` lies in one of the stretches.
fn is_in(gone: &Gone, key: &[u8]) -> bool {
    let one = KeyRange::new(key, &[key, &[0]].concat());
    gone.first_in(&one, ts(5), |_| true).is_some()
}

/// What happens to a scan while it runs.
struct Fate<K, P, R> {
    /// Whether the next chunk knows of the stretches.
    known: K,
    /// Whether the next step comes after a pause.
    pause: P,
    /// Whether the next fetch fails and all is taken anew.
    fail: R,
}

/// The rows of a scan of `all` that goes around `gone`, in chunks of `chunk` rows of memory. A chunk
/// that knows of the stretches has none of their rows.
fn around(
    f: &Files,
    memory: Memory<'_>,
    all: KeyRange,
    gone: &Gone,
    chunk: usize,
    mut fate: Fate<impl FnMut() -> bool, impl FnMut() -> bool, impl FnMut() -> bool>,
) -> Vec<Vec<u8>> {
    let mut scan = MergeScan::new(all, ts(5)).with_chunk_rows(chunk);
    let mut rows = vec![];
    let mut filled = false;
    while scan.rest().is_some() {
        let known = (fate.known)();
        let before = rows.len();
        scan.chunk(|r, out| {
            let next = gone.first_in(r, ts(5), |_| true).filter(|_| known);
            let end = next
                .as_ref()
                .map_or(r.end.clone(), |g| Some(g.start.clone()));
            let here = KeyRange {
                start: r.start.clone(),
                end,
            };
            out.go_around(next);
            for (i, v) in memory.iter().filter(|(i, _)| here.contains(&k(*i))) {
                if !out.push(&k(*i), *v) {
                    break;
                }
            }
            Ok::<_, ()>(Some(f.view.clone()))
        })
        .unwrap();
        loop {
            if !std::mem::take(&mut filled) && (fate.pause)() {
                scan.pause();
            }
            match scan.advance().unwrap() {
                At::Row => {
                    rows.push(scan.row().0.to_vec());
                    scan.run(|k, _, _| {
                        rows.push(k.to_vec());
                        rows.len() % 7 != 0
                    })
                    .unwrap();
                }
                At::Fill if (fate.fail)() => {
                    scan.retake();
                    break;
                }
                At::Fill => {
                    f.world.run(scan.fill()).unwrap();
                    filled = true;
                }
                At::End => break,
            }
        }
        assert!(!known || !rows[before..].iter().any(|k| is_in(gone, k)));
    }
    rows
}

/// It knows of the stretches from the start, and nothing disturbs it.
fn at_once() -> Fate<impl FnMut() -> bool, impl FnMut() -> bool, impl FnMut() -> bool> {
    Fate {
        known: || true,
        pause: || false,
        fail: || false,
    }
}

/// The files' side is past a stretch that another scan noted meanwhile, and past a row of memory
/// behind it. Then its files are gone, and it goes on from what the memory was taken for.
#[test]
fn a_scan_taken_anew_at_a_new_stretch_loses_no_row() {
    let mut world = World::new(96);
    world.writer.block_size = 4096;
    let rows: Vec<Row> = (0..120).map(|i| (k(i), 1, Some(vec![7; 100]))).collect();
    world.file(1, &rows, &KeyRange::all());
    let dead: Vec<Row> = (1..100).map(|i| (k(i), 2, None)).collect();
    world.file(0, &dead, &KeyRange::all());
    let view = world.view();
    let f = Files { world, view };
    let memory = [2, 4, 60].map(|i| (i, &b"m"[..]));
    let mut scan = MergeScan::new(KeyRange::all(), ts(5)).with_chunk_rows(1);
    let (mut rows, mut n) = (vec![], 0);
    let mut anew = false;
    while scan.rest().is_some() {
        n += 1;
        let mut gone = Gone::default();
        gone.note(range(80, 100), ts(2), 40);
        if n > 2 {
            gone.note(range(10, 50), ts(2), 80);
        }
        scan.chunk(|r, out| {
            let next = gone.first_in(r, ts(5), |_| true);
            let end = next
                .as_ref()
                .map_or(r.end.clone(), |g| Some(g.start.clone()));
            let here = KeyRange {
                start: r.start.clone(),
                end,
            };
            out.go_around(next);
            if let Some((i, v)) = memory.iter().find(|(i, _)| here.contains(&k(*i))) {
                let _ = out.push(&k(*i), Some(v));
            }
            Ok::<_, ()>(Some(f.view.clone()))
        })
        .unwrap();
        if n == 3 {
            scan.pause();
        }
        loop {
            match scan.advance().unwrap() {
                At::Row => rows.push(scan.row().0.to_vec()),
                At::Fill if n == 3 => {
                    anew = true;
                    scan.retake();
                    break;
                }
                At::Fill => f.world.run(scan.fill()).unwrap(),
                At::End => break,
            }
        }
    }
    assert!(anew);
    assert_eq!(rows, keys([0, 2, 4, 60].into_iter().chain(100..120)));
}

/// Going around many short stretches asks the store for no more than walking through them.
#[test]
fn many_stretches_cost_no_request() {
    let mut world = World::new(96);
    world.writer.block_size = 4096;
    let n = 60 * 240;
    let rows: Vec<Row> = (0..n).map(|i| (k(i), 1, Some(vec![7; 100]))).collect();
    world.file(1, &rows, &KeyRange::all());
    let dead = |i: &u32| i % 240 < 40;
    let deleted: Vec<Row> = (0..n).filter(dead).map(|i| (k(i), 2, None)).collect();
    world.file(0, &deleted, &KeyRange::all());
    let live = keys((0..n).filter(|i| !dead(i)));
    let mut gone = Gone::default();
    let mut gets = vec![];
    for noted in [false, true] {
        if noted {
            (0..60).for_each(|i| gone.note(range(i * 240, i * 240 + 40), ts(2), 80));
        }
        let before = world.gets();
        // Its cache is cold.
        let view = world.view();
        let f = Files { world, view };
        assert_eq!(
            around(&f, &[], KeyRange::all(), &gone, 2048, at_once()),
            live
        );
        world = f.world;
        gets.push(world.gets() - before);
    }
    assert!(gets[1] <= gets[0], "{gets:?}");
    // One long stretch is not read at all.
    gone.clear();
    gone.note(range(500, n - 500), ts(2), 80);
    let before = world.gets();
    let view = world.view();
    let f = Files { world, view };
    let some = keys((0..n).filter(|i| !dead(i) && !(500..n - 500).contains(i)));
    assert_eq!(
        around(&f, &[], KeyRange::all(), &gone, 2048, at_once()),
        some
    );
    let few = f.world.gets() - before;
    assert!(few < gets[0], "{few} of {gets:?}");
}

/// A scan that begins in a stretch, as that for a queue's first row does, asks for what one from its
/// end does.
#[test]
fn a_stretch_at_the_start_costs_no_request() {
    let mut world = World::new(96);
    world.writer.block_size = 4096;
    let rows: Vec<Row> = (0..6000).map(|i| (k(i), 1, Some(vec![7; 100]))).collect();
    world.file(1, &rows, &KeyRange::all());
    let dead: Vec<Row> = (0..5000).map(|i| (k(i), 2, None)).collect();
    world.file(0, &dead, &KeyRange::all());
    let mut gone = Gone::default();
    gone.note(range(0, 5000), ts(2), 10_000);
    let mut gets = vec![];
    for start in [0, 5000] {
        let before = world.gets();
        let view = world.view();
        let f = Files { world, view };
        let got = around(&f, &[], range(start, 6000), &gone, 2048, at_once());
        assert_eq!(got, keys(5000..6000));
        world = f.world;
        gets.push(world.gets() - before);
    }
    assert_eq!(gets[0], gets[1]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// It finds each row outside of the stretches and none in them, whatever lies there, wherever
    /// blocks, files and chunks end: also between two versions of a row.
    #[test]
    fn a_scan_finds_what_lies_beside_the_stretches(
        files in proptest::collection::vec(proptest::collection::vec(proptest::collection::btree_map(0u32..200, any::<bool>(), 0..150), 1..4), 1..4),
        memory in proptest::collection::btree_map(0u32..200, any::<bool>(), 0..30),
        gaps in proptest::collection::vec((0u32..40, 1u32..60), 0..8),
        block in prop_oneof![Just(96usize), Just(1024)], chunk in 1usize..12,
        pauses in proptest::collection::vec(any::<bool>(), 1..6), split in proptest::option::of(0u32..200),
        known in proptest::collection::vec(any::<bool>(), 1..6), fails in proptest::collection::vec(proptest::bool::weighted(0.2), 1..12),
    ) {
        let mut world = World::new(block);
        let mut state = std::collections::BTreeMap::new();
        let mut t = 0;
        for (n, writes) in files.iter().enumerate() {
            let mut rows: Vec<Row> = vec![];
            for write in writes {
                t += 1;
                rows.extend(write.iter().map(|(i, put)| (k(*i), t, put.then(|| vec![t as u8; 20]))));
                // The scans are at 5.
                if t <= 5 {
                    state.extend(write);
                }
            }
            // The oldest rows in two files of a level, maybe.
            let parts = match split.filter(|_| n == 0) {
                Some(at) => vec![range(0, at), range(at, 200)],
                None => vec![KeyRange::all()],
            };
            for part in parts {
                let rows: Vec<Row> = rows.iter().filter(|r| part.contains(&r.0)).cloned().collect();
                world.file(u8::from(n == 0), &rows, &part);
            }
        }
        state.extend(&memory);
        let view = world.view();
        let f = Files { world, view };
        let (mut gone, mut at) = (Gone::default(), 0);
        for (gap, long) in gaps {
            gone.note(range(at + gap, at + gap + long), ts(1), 100);
            at += gap + long + 1;
        }
        let live = state.iter().filter(|(_, put)| **put).map(|(i, _)| *i);
        let mut want = keys(live);
        let value: &[u8] = b"m";
        let memory: Vec<_> = memory.iter().map(|(i, put)| (*i, put.then_some(value))).collect();
        let always = known.iter().all(|k| *k);
        let (mut known, mut pauses) = (known.into_iter().cycle(), pauses.into_iter().cycle());
        let mut fails = fails.into_iter();
        let fate = Fate {
            known: || known.next().unwrap(),
            pause: || pauses.next().unwrap(),
            fail: || fails.next().unwrap_or(false),
        };
        let mut got = around(&f, &memory, KeyRange::all(), &gone, chunk, fate);
        if !always {
            // Of the rows in stretches it may have some.
            prop_assert!(got.iter().all(|k| want.binary_search(k).is_ok()));
            got.retain(|k| !is_in(&gone, k));
        }
        want.retain(|k| !is_in(&gone, k));
        prop_assert_eq!(got, want);
    }
}
