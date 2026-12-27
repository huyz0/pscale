//! Scans over memory and files, with folds and drops between chunks (AC-125).

mod common;

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

use common::*;
use proptest::prelude::*;
use pscale_bucket::{
    At, CHUNK_BYTES, CHUNK_PASSED, CHUNK_ROWS, Chunk, FewRows, Gone, MergeScan, Parts, View,
};
use pscale_sst::KeyRange;

type Own = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// A bucket whose history is spread over files, frozen parts and the active one.
struct Bucket {
    world: World,
    parts: Parts,
    history: Vec<Row>,
    /// Rows of each frozen part, by its index.
    frozen: Vec<(u64, Vec<Row>)>,
    active: Vec<Row>,
    view: Option<Arc<View>>,
}

impl Bucket {
    fn new() -> Self {
        Bucket {
            world: World::new(96),
            parts: Parts::new(),
            history: vec![],
            frozen: vec![],
            active: vec![],
            view: None,
        }
    }
    fn commit(&mut self, rows: Vec<Row>) {
        for (k, t, v) in &rows {
            self.parts.apply(k, ts(*t), v.as_deref()).unwrap();
        }
        self.history.extend(rows.iter().cloned());
        self.active.extend(rows);
    }
    fn freeze(&mut self, index: u64) {
        self.parts.freeze(index);
        if !self.active.is_empty() {
            self.frozen.push((index, std::mem::take(&mut self.active)));
        }
    }
    /// Folds the oldest frozen part into a file and drops it from memory.
    fn fold(&mut self, drop: bool) {
        if self.frozen.is_empty() {
            return;
        }
        let (index, rows) = self.frozen.remove(0);
        self.world.file(0, &rows, &KeyRange::all());
        self.view = Some(self.world.view());
        if drop {
            assert!(!self.parts.take_covered(index, None).is_empty());
        }
    }
    /// The engine's part of a chunk: `own` writes over the memory's versions at `s`.
    fn memory(&self, range: &KeyRange, s: u64, own: &Own, out: &mut Chunk) {
        let end = match &range.end {
            Some(e) => Bound::Excluded(&e[..]),
            None => Bound::Unbounded,
        };
        let mut rows: Own = self
            .parts
            .scan_versions(Bound::Included(&range.start), end, ts(s))
            .filter_map(|e| Some((e.key.to_vec(), e.visible?.value.map(<[u8]>::to_vec))))
            .collect();
        let mine = own.iter().filter(|(k, _)| range.contains(k));
        rows.extend(mine.map(|(k, v)| (k.clone(), v.clone())));
        for (k, v) in rows {
            if !out.push(&k, v.as_deref()) {
                break;
            }
        }
    }
}

fn commits() -> impl Strategy<Value = Vec<Vec<(u32, Option<usize>)>>> {
    // One value in four is large enough to cut a chunk by itself.
    let size = prop_oneof![3 => 0usize..20, 1 => Just(CHUNK_BYTES)];
    let row = (0u32..12, proptest::option::weighted(0.75, size));
    proptest::collection::vec(proptest::collection::vec(row, 1..4), 1..16)
}

#[derive(Clone, Copy, Debug)]
enum Between {
    Nothing,
    Fold,
    FoldAndDrop,
    Retake,
}

fn between() -> impl Strategy<Value = Between> {
    prop_oneof![
        Just(Between::Nothing),
        Just(Between::Fold),
        Just(Between::FoldAndDrop),
        Just(Between::Retake),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn scans_equal_the_history_whatever_moves_between_chunks(
        commits in commits(), freezes in proptest::collection::vec(any::<bool>(), 16),
        folded in 0usize..4, s in 0u64..20,
        own in proptest::collection::btree_map(0u32..12, proptest::option::weighted(0.6, 0usize..9), 0..5),
        a in 0u32..12, b in 0u32..13, moves in proptest::collection::vec(between(), 24),
        block in prop_oneof![Just(96usize), Just(4096)],
        runs in proptest::collection::vec(0usize..5, 1..6),
        pauses in proptest::collection::vec(any::<bool>(), 1..6), least in 0u32..4,
    ) {
        let mut bucket = Bucket::new();
        bucket.world.writer.block_size = block;
        let mut runs = runs.into_iter().cycle();
        let mut pauses = pauses.into_iter().cycle();
        for (i, c) in commits.iter().enumerate() {
            let t = i as u64 + 1;
            let mut rows: Vec<Row> = vec![];
            for (k, v) in c {
                if !rows.iter().any(|r| r.0 == key(1, 1, *k)) {
                    rows.push((key(1, 1, *k), t, v.map(|n| vec![t as u8; n])));
                }
            }
            bucket.commit(rows);
            if freezes[i] {
                bucket.freeze(t);
            }
        }
        (0..folded).for_each(|_| bucket.fold(true));
        let own: Own = own.into_iter().map(|(k, v)| (key(1, 1, k), v.map(|n| vec![0xEE; n]))).collect();
        let range = KeyRange::new(&key(1, 1, a), &key(1, 1, b));
        let want: Vec<_> = (0..12u32)
            .map(|k| key(1, 1, k))
            .filter(|k| range.contains(k))
            .filter_map(|k| {
                let v = match own.get(&k) {
                    Some(v) => v.clone(),
                    None => at(&bucket.history, &k, s).and_then(|v| v.1),
                };
                Some((k, v?))
            })
            .collect();
        // Twice: the second scan goes around where the first found no row.
        let mut moves = moves.into_iter();
        let mut gone = Gone::default();
        for _ in 0..2 {
            let mut scan = MergeScan::new(range.clone(), ts(s));
            let mut got = vec![];
            let mut filled = false;
            while scan.rest().is_some() {
                scan.chunk(|range, out| {
                    let around = gone.first_in(range, ts(s), |_| true);
                    let before = around.as_ref().map_or(range.end.clone(), |g| Some(g.start.clone()));
                    out.go_around(around);
                    out.note_from(least);
                    prop_assert_eq!(out.ends_before(), before.as_deref().filter(|e| range.end.as_deref() != Some(e)));
                    bucket.memory(&KeyRange { start: range.start.clone(), end: before }, s, &own, out);
                    Ok(bucket.view.clone())
                })?;
                loop {
                    // Not straight after a fill, or it would get nowhere.
                    if !std::mem::take(&mut filled) && pauses.next().unwrap() {
                        scan.pause();
                    }
                    let step = scan.advance().unwrap();
                    if let Some((range, passed)) = scan.take_gone() {
                        prop_assert!(passed >= u64::from(least.div_ceil(2)));
                        prop_assert!(!want.iter().any(|(k, _)| range.contains(k)), "{:?}", range);
                        gone.note(range, ts(s), passed);
                    }
                    match step {
                        At::Row => {
                            let (k, v) = scan.row();
                            if let Some((key, page, at)) = scan.lent() {
                                prop_assert_eq!((key, &page[at]), (k, v));
                            }
                            got.push((k.to_vec(), v.to_vec()));
                            let mut left = runs.next().unwrap();
                            if left > 0 {
                                scan.run(|k, page, at| {
                                    got.push((k.to_vec(), page[at].to_vec()));
                                    left -= 1;
                                    left > 0
                                }).unwrap();
                            }
                        }
                        At::Fill => match moves.next() {
                            // As after a fetch that failed: take everything again.
                            Some(Between::Retake) => {
                                scan.retake();
                                break;
                            }
                            _ => {
                                bucket.world.run(scan.fill()).unwrap();
                                filled = true;
                            }
                        },
                        At::End => break,
                    }
                }
                match moves.next() {
                    Some(Between::Fold) => bucket.fold(false),
                    Some(Between::FoldAndDrop) => bucket.fold(true),
                    _ => {}
                }
            }
            prop_assert_eq!(scan.advance().unwrap(), At::End);
            prop_assert_eq!(got.len(), want.len());
            prop_assert!(got == want);
        }

        // Some keys on their own, read together.
        let mut memory = Chunk::default();
        let ranges: Vec<_> = (a.min(b)..12).step_by(2).map(|k| KeyRange::new(&key(1, 1, k), &key(1, 1, k + 1))).collect();
        let mut known = 0;
        for r in &ranges {
            bucket.memory(r, s, &own, &mut memory);
            if memory.is_cut() {
                break;
            }
            known += 1;
        }
        let few = match &bucket.view {
            Some(v) => bucket.world.run(v.few(&ranges[..known], ts(s))).unwrap(),
            None => FewRows::none(known),
        };
        let whole = few.whole();
        prop_assert!(whole <= known);
        let mut got = vec![];
        let until = ranges.get(whole).map(|r| &r.start[..]);
        few.merge(bucket.view.as_deref(), &memory, until, |k, v| got.push((k.to_vec(), v.to_vec())));
        let want: Vec<_> = ranges[..whole].iter().filter_map(|r| {
            let v = match own.get(&r.start) {
                Some(v) => v.clone(),
                None => at(&bucket.history, &r.start, s).and_then(|v| v.1),
            };
            Some((r.start.clone(), v?))
        }).collect();
        prop_assert!(got == want);
    }
}

#[test]
fn a_chunk_is_cut_at_its_rows_and_bytes() {
    let mut c = Chunk::default();
    for i in 1..CHUNK_ROWS {
        assert!(c.push(&[0], None), "row {i}");
    }
    assert!(!c.push(&[0], None));
    let mut c = Chunk::default();
    assert!(c.push(&[0], Some(&vec![0; CHUNK_BYTES - 2])));
    assert!(!c.push(&[0], None));
    let mut c = Chunk::default();
    for i in 1..CHUNK_PASSED {
        assert!(c.pass(&[0]), "key {i}");
    }
    assert!(!c.pass(&[0]));
}

#[test]
fn memory_alone_makes_no_request_and_an_empty_range_no_chunk() {
    let mut scan = MergeScan::new(KeyRange::new(b"b", b"b"), ts(1));
    assert!(scan.rest().is_none());
    scan.chunk(|_, _| -> Result<_, ()> { panic!("nothing to scan") })
        .unwrap();
    assert_eq!(scan.advance().unwrap(), At::End);
    let mut scan = MergeScan::new(KeyRange::all(), ts(1));
    assert_eq!(scan.ts(), ts(1));
    scan.chunk(|_, c| {
        assert!(c.push(b"a", None) && c.push(b"b", Some(b"1")));
        Ok::<_, ()>(None)
    })
    .unwrap();
    assert_eq!(scan.advance().unwrap(), At::Row);
    assert_eq!(scan.row(), (&b"b"[..], &b"1"[..]));
    assert!(scan.lent().is_none());
    assert_eq!(scan.advance().unwrap(), At::End);
    assert!(scan.rest().is_none());
}

/// The key a chunk is cut at for the keys it passed is read from the files, and no row of the
/// chunk comes twice.
#[test]
fn a_chunk_cut_at_a_key_it_passed_goes_on_in_the_files() {
    let mut b = Bucket::new();
    let last = CHUNK_PASSED as u32;
    let old = |k| (key(1, 1, k), 1, Some(b"old".to_vec()));
    b.commit(vec![old(last), old(last + 1)]);
    b.freeze(1);
    b.fold(true);
    let mut scan = MergeScan::new(KeyRange::all(), ts(5));
    let mut got = vec![];
    let mut first = true;
    while scan.rest().is_some() {
        scan.chunk(|_, out| {
            if std::mem::take(&mut first) {
                assert!(out.push(&key(1, 1, 0), Some(b"new")));
                assert!((1..last).all(|k| out.pass(&key(1, 1, k))));
                assert!(!out.pass(&key(1, 1, last)));
            }
            Ok::<_, ()>(b.view.clone())
        })
        .unwrap();
        loop {
            match scan.advance().unwrap() {
                At::Row => got.push((scan.row().0.to_vec(), scan.row().1.to_vec())),
                At::Fill => b.world.run(scan.fill()).unwrap(),
                At::End => break,
            }
        }
    }
    let row = |k, v: &[u8]| (key(1, 1, k), v.to_vec());
    let want = [row(0, b"new"), row(last, b"old"), row(last + 1, b"old")];
    assert_eq!(got, want);
}

/// Taken again after a run whose last entries the snapshot does not see, a scan goes on after the
/// last row, and gives none twice.
#[test]
fn a_scan_retaken_after_a_run_repeats_no_row() {
    let mut b = Bucket::new();
    b.world.writer.block_size = 4096;
    let row = |k, t| (key(1, 1, k), t, Some(vec![t as u8; 3]));
    b.commit((0..5).map(|k| row(k, 1)).collect());
    b.commit(vec![row(5, 9), row(6, 9)]);
    b.freeze(1);
    b.fold(true);
    let mut scan = MergeScan::new(KeyRange::all(), ts(5));
    let mut got = vec![];
    for retakes in 0..2 {
        scan.chunk(|_, _| Ok::<_, ()>(b.view.clone())).unwrap();
        b.world.run(scan.fill()).unwrap();
        while scan.advance().unwrap() == At::Row {
            got.push(scan.row().0.to_vec());
            scan.run(|k, _, _| {
                got.push(k.to_vec());
                true
            })
            .unwrap();
        }
        if retakes == 0 {
            scan.retake();
        }
    }
    assert_eq!(got, (0..5).map(|k| key(1, 1, k)).collect::<Vec<_>>());
}
