//! What a scan says it passed, for later ones to go around (AC-600, AC-601).

mod common;

use std::sync::Arc;

use common::*;
use pscale_bucket::{At, MergeScan, Passed, View};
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
