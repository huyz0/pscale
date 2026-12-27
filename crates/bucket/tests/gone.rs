//! What a scan says it passed, for later ones to go around, and that they do (AC-600, AC-601).

mod common;

use std::sync::Arc;

use common::*;
use proptest::prelude::*;
use pscale_bucket::{At, Gone, MergeScan, Passed, View};
use pscale_sst::KeyRange;

/// Files with rows 0 to 299, of which 50 to 249 are deleted since.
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

/// The keys behind the first of the range.
fn behind(a: u32, b: u32) -> KeyRange {
    KeyRange::new(&[&k(a)[..], &[0]].concat(), &k(b))
}

fn files() -> Files {
    let mut world = World::new(96);
    world.writer.block_size = 4096;
    let rows: Vec<Row> = (0..300).map(|i| (k(i), 1, Some(vec![7; 100]))).collect();
    world.file(0, &rows, &KeyRange::all());
    let gone: Vec<Row> = (50..250).map(|i| (k(i), 2, None)).collect();
    world.file(0, &gone, &KeyRange::all());
    let view = world.view();
    Files { world, view }
}

/// Rows and deletes in memory.
type Memory<'a> = &'a [(u32, Option<&'a [u8]>)];

/// The keys of the rows of a scan at 5, and what it passed, `least` being worth it. It is told of `around`.
fn scan(
    files: Option<&Files>,
    memory: Memory<'_>,
    range: KeyRange,
    least: u32,
    around: Option<KeyRange>,
) -> (Vec<Vec<u8>>, Vec<Passed>) {
    scan_by(2048, files, memory, range, least, around)
}

/// The same with so many rows of memory in a chunk.
fn scan_by(
    chunk: usize,
    files: Option<&Files>,
    memory: Memory<'_>,
    range: KeyRange,
    least: u32,
    around: Option<KeyRange>,
) -> (Vec<Vec<u8>>, Vec<Passed>) {
    let mut scan = MergeScan::new(range, ts(5)).with_chunk_rows(chunk);
    let (mut rows, mut passed) = (vec![], vec![]);
    let mut around = around;
    while scan.rest().is_some() {
        scan.chunk(|r, out| {
            let inside = |i: u32| r.contains(&k(i));
            let before = around.as_ref().map(|g| g.start.clone());
            out.go_around(around.take());
            out.note_from(least);
            let here = memory.iter().filter(|(i, _)| inside(*i));
            for (i, v) in here.filter(|(i, _)| before.as_ref().is_none_or(|b| k(*i) < *b)) {
                if !out.push(&k(*i), *v) {
                    break;
                }
            }
            Ok::<_, ()>(files.map(|f| f.view.clone()))
        })
        .unwrap();
        loop {
            let at = scan.advance().unwrap();
            passed.extend(scan.take_gone());
            assert_eq!(scan.take_gone(), None, "given once");
            match at {
                At::Row => rows.push(scan.row().0.to_vec()),
                At::Fill => files.unwrap().world.run(scan.fill()).unwrap(),
                At::End => break,
            }
        }
    }
    (rows, passed)
}

fn keys(of: impl IntoIterator<Item = u32>) -> Vec<Vec<u8>> {
    of.into_iter().map(k).collect()
}

#[test]
fn deleted_rows_in_files_are_told() {
    let f = files();
    let (rows, passed) = scan(Some(&f), &[], KeyRange::all(), 64, None);
    assert_eq!(rows, keys((0..50).chain(250..300)));
    // A delete and what it hides for each; where it was is known from the eighth on.
    assert_eq!(passed, [(behind(53, 250), 400)]);
    // Up to an end without a row, and from the beginning if none came before.
    let (rows, passed) = scan(Some(&f), &[], range(60, 200), 64, None);
    assert_eq!((rows, passed), (vec![], vec![(range(60, 200), 280)]));
    for least in [0, 401] {
        assert_eq!(scan(Some(&f), &[], KeyRange::all(), least, None).1, []);
    }
}

#[test]
fn deleted_rows_in_memory_are_told() {
    let taken = |from: u32| (from..30).map(|i| (i, None)).collect::<Vec<_>>();
    let row: Option<&[u8]> = Some(b"m");
    let mut memory = taken(3);
    memory.push((30, row));
    let (rows, passed) = scan(None, &memory, KeyRange::all(), 27, None);
    let first = KeyRange::new(&[], &k(30));
    assert_eq!((rows, passed), (keys([30]), vec![(first, 27)]));
    assert_eq!(scan(None, &memory, KeyRange::all(), 28, None).1, []);
    let (rows, passed) = scan(None, &memory, range(0, 20), 17, None);
    assert_eq!((rows, passed), (vec![], vec![(range(0, 20), 17)]));
    // Behind a row it begins at the eighth.
    memory.insert(0, (1, row));
    let (rows, passed) = scan(None, &memory, KeyRange::all(), 27, None);
    assert_eq!((rows, passed), (keys([1, 30]), vec![(behind(10, 30), 27)]));
    // Files and memory together.
    let f = files();
    let more: Vec<_> = (250..260).map(|i| (i, None)).collect();
    let (rows, passed) = scan(Some(&f), &more, KeyRange::all(), 64, None);
    assert_eq!(rows, keys((0..50).chain(260..300)));
    assert_eq!(passed, [(behind(53, 260), 410)]);
}

#[test]
fn a_scan_goes_around_and_tells_what_lies_beside() {
    let f = files();
    let around = Some(range(60, 230));
    let (rows, passed) = scan(Some(&f), &[], KeyRange::all(), 64, around);
    assert_eq!(rows, keys((0..50).chain(250..300)));
    // Ten rows before and twenty behind, though fewer than make one of their own.
    assert_eq!(passed, [(behind(53, 250), 60)]);
    // It is taken at its word: rows in it are not looked at.
    let (rows, passed) = scan(Some(&f), &[], KeyRange::all(), 64, Some(range(10, 250)));
    assert_eq!((rows, passed), (keys((0..10).chain(250..300)), vec![]));
}

#[test]
fn deleted_rows_among_others_are_not_added_up() {
    // Four or five in a row, of two entries each.
    for (every, entries) in [(5, 8), (6, 10)] {
        let mut world = World::new(96);
        let all = 0..34 * every;
        let rows: Vec<Row> = all.clone().map(|i| (k(i), 1, Some(vec![7]))).collect();
        world.file(0, &rows, &KeyRange::all());
        let gone = all.clone().filter(|i| i % every != 0);
        let gone: Vec<Row> = gone.map(|i| (k(i), 2, None)).collect();
        world.file(0, &gone, &KeyRange::all());
        let view = world.view();
        let f = Files { world, view };
        let (rows, passed) = scan(Some(&f), &[], KeyRange::all(), entries + 1, None);
        assert_eq!((rows, passed), (keys(all.step_by(every as usize)), vec![]));
        let (_, passed) = scan(Some(&f), &[], KeyRange::all(), entries, None);
        // All but the last, which has no end.
        assert_eq!(passed.len(), 33);
    }
}

/// A row in memory among deleted ones in files: the files' side is past all of them before it comes.
#[test]
fn a_row_of_memory_among_deleted_ones_parts_them() {
    let f = files();
    let row: Option<&[u8]> = Some(b"m");
    let all = |new: &[u32]| {
        let mut all: Vec<u32> = (0..50).chain(250..300).chain(new.iter().copied()).collect();
        all.sort_unstable();
        keys(all)
    };
    let of = |new: &[u32]| {
        let memory: Vec<_> = new.iter().map(|&i| (i, row)).collect();
        let (rows, passed) = scan(Some(&f), &memory, KeyRange::all(), 64, None);
        assert_eq!(rows, all(new));
        passed
    };
    // Each side has half of what was passed, wherever the row is.
    assert_eq!(
        of(&[150]),
        [(behind(53, 150), 200), (behind(150, 250), 200)]
    );
    let parts = [
        (behind(53, 100), 200),
        (behind(100, 200), 100),
        (behind(200, 250), 100),
    ];
    assert_eq!(of(&[100, 200]), parts);
    // Before the first of them, or in its place, it is none among them.
    for i in [50, 53] {
        assert_eq!(of(&[i]), [(behind(53, 250), 400)]);
    }
    // The files' side comes past them at the end of a chunk of memory already.
    let memory = [(49, row), (150, row)];
    let (rows, passed) = scan_by(1, Some(&f), &memory, KeyRange::all(), 64, None);
    assert_eq!(rows, all(&[150]));
    assert_eq!(passed, [(behind(53, 150), 200), (behind(150, 250), 200)]);
    // The last chunk ends with some that no row follows.
    let (rows, passed) = scan(Some(&f), &[(100, row)], range(60, 200), 64, None);
    assert_eq!(rows, keys([100]));
    assert_eq!(passed, [(range(60, 100), 140), (behind(100, 200), 140)]);
    // A delete in memory of a row that the files have is told with the others.
    let (_, passed) = scan(Some(&f), &[(250, None)], KeyRange::all(), 64, None);
    assert_eq!(passed, [(behind(53, 251), 401)]);
    // Those of memory alone come after the first of the files.
    let memory: Vec<_> = (200..260).map(|i| (i, None)).collect();
    let (_, passed) = scan(Some(&f), &memory, KeyRange::all(), 64, None);
    assert_eq!(passed, [(behind(53, 260), 460)]);
}

/// Whether `key` lies in one of the stretches.
fn is_in(gone: &Gone, key: &[u8]) -> bool {
    let one = KeyRange::new(key, &[key, &[0]].concat());
    gone.first_in(&one, ts(5), |_| true).is_some()
}

/// The rows of a scan of all that goes around `gone`, in chunks of `chunk` rows of memory. It knows
/// of the stretches from its chunk `from` on, and has none of their rows then.
fn around(
    f: &Files,
    memory: Memory<'_>,
    (gone, from): (&Gone, usize),
    chunk: usize,
    mut pause: impl FnMut() -> bool,
) -> Vec<Vec<u8>> {
    let mut scan = MergeScan::new(KeyRange::all(), ts(5)).with_chunk_rows(chunk);
    let mut rows = vec![];
    let (mut filled, mut n) = (false, 0);
    while scan.rest().is_some() {
        n += 1;
        let known = n > from;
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
            if !std::mem::take(&mut filled) && pause() {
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
        assert_eq!(around(&f, &[], (&gone, 0), 2048, || false), live);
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
    assert_eq!(around(&f, &[], (&gone, 0), 2048, || false), some);
    let few = f.world.gets() - before;
    assert!(few < gets[0], "{few} of {gets:?}");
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
        from in 0usize..3,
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
        let mut pauses = pauses.into_iter().cycle();
        let mut got = around(&f, &memory, (&gone, from), chunk, || pauses.next().unwrap());
        if from > 0 {
            // Of the rows in stretches it may have some.
            prop_assert!(got.iter().all(|k| want.binary_search(k).is_ok()));
            got.retain(|k| !is_in(&gone, k));
        }
        want.retain(|k| !is_in(&gone, k));
        prop_assert_eq!(got, want);
    }
}
