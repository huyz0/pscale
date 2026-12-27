use std::ops::Bound::{Excluded, Included};
use std::ops::ControlFlow;
use std::sync::Arc;

use pscale_bucket::{At, MergeScan, SheetWriter};

use super::super::Memory;
use super::super::storage::tests::{Nowhere, two_files_through};
use super::*;
use crate::{BeginOptions, Commit, CommitRecord, Isolation, Layout, Settings, Step, TxnError};

/// Keys of the database 1, by a number.
fn key(k: u32) -> Vec<u8> {
    [&1u64.to_be_bytes()[..], &k.to_be_bytes()].concat()
}

fn range(a: u32, b: u32) -> KeyRange {
    KeyRange::new(&key(a), &key(b))
}

/// The same without its first key.
fn after(a: u32, b: u32) -> KeyRange {
    KeyRange::new(&[&key(a)[..], &[0]].concat(), &key(b))
}

fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

/// An engine with data in memory only, where four dead rows in a row are noted.
fn engine() -> Engine {
    let settings = Settings {
        dead_rows_noted: 4,
        ..Settings::default()
    };
    Engine::new(settings, Timestamp::ZERO)
}

fn put(e: &mut Engine, t: u64, keys: impl IntoIterator<Item = u32>, live: bool) {
    let value = |_| live.then(|| Box::from(&b"v"[..]));
    let writes = keys.into_iter().map(|k| (key(k).into(), value(k)));
    let r = CommitRecord {
        txn: 0,
        commit_ts: ts(t),
        writes: writes.collect(),
        filled: Default::default(),
    };
    e.replay(&r).unwrap();
}

fn begin(e: &mut Engine) -> (TxnId, View) {
    let id = e.begin(BeginOptions::new(Isolation::RepeatableRead));
    let view = e.view(id).unwrap();
    (id, view)
}

/// The keys of the live rows of `[a, b)`.
fn scan(e: &mut Engine, id: TxnId, view: View, a: u32, b: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let (a, b) = (key(a), key(b));
    let r = e.scan_at(id, view, Included(&a), Excluded(&b), |k, _| {
        out.push(u32::from_be_bytes(k[8..].try_into().unwrap()));
        ControlFlow::Continue(())
    });
    assert_eq!(r, Ok(Step::Done(Memory::Has(()))));
    out
}

/// Where a view at `t` finds nothing, of all that is noted.
fn noted(e: &Engine, t: u64) -> Vec<KeyRange> {
    let (mut out, mut from) = (Vec::new(), KeyRange::all());
    while let Some(r) = e.data.of(&key(0)).gone.first_in(&from, ts(t), |_| true) {
        from.start = r.end.clone().unwrap();
        out.push(r);
    }
    out
}

/// Rows 0 to 19 of which 5 to 14 are deleted since.
fn deleted() -> Engine {
    let mut e = engine();
    put(&mut e, 10, 0..20, true);
    put(&mut e, 20, 5..15, false);
    e
}

const LIVE: [u32; 10] = [0, 1, 2, 3, 4, 15, 16, 17, 18, 19];

#[test]
fn a_scan_notes_what_it_passed_and_the_next_goes_around() {
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    // It knows where it was at the fourth.
    assert_eq!(noted(&e, 1 << 60), [after(8, 15)]);
    assert_eq!(noted(&e, view.ts.as_u64() - 1), []);
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    // One that begins there has nothing before it; what it adds is one with the other.
    assert_eq!(scan(&mut e, id, view, 5, 20), LIVE[5..]);
    assert_eq!(noted(&e, 1 << 60), [range(5, 15)]);
    assert_eq!(scan(&mut e, id, view, 3, 9), [3, 4]);
    assert_eq!(scan(&mut e, id, view, 9, 16), [15]);
    assert!(scan(&mut e, id, view, 6, 14).is_empty());
    // Two more: half as many as a new stretch would need.
    put(&mut e, 1 << 40, 15..17, false);
    let (id, view) = begin(&mut e);
    assert_eq!(scan(&mut e, id, view, 5, 20), [17, 18, 19]);
    assert_eq!(noted(&e, 1 << 60), [range(5, 17)]);
}

#[test]
fn a_range_without_a_row_at_its_end_is_noted_up_to_there() {
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    assert_eq!(scan(&mut e, id, view, 3, 12), [3, 4]);
    assert_eq!(noted(&e, 1 << 60), [after(8, 12)]);
    e.settings.dead_rows_noted = 0;
    let mut e = Engine::new(e.settings, Timestamp::ZERO);
    put(&mut e, 10, 0..99, false);
    let (id, view) = begin(&mut e);
    assert!(scan(&mut e, id, view, 0, 99).is_empty());
    assert_eq!(noted(&e, 1 << 60), [], "it is switched off");
}

#[test]
fn a_row_put_there_is_found() {
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    scan(&mut e, id, view, 0, 20);
    put(&mut e, 1 << 40, [9, 12], true);
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    let (id, view) = begin(&mut e);
    let mut want = LIVE.to_vec();
    want.splice(5..5, [9, 12]);
    assert_eq!(scan(&mut e, id, view, 0, 20), want);
    put(&mut e, 1 << 41, [9, 12], false);
    let (id, view) = begin(&mut e);
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
}

/// Rows that come in one piece end what is known of the stretches they meet, and of no other.
#[test]
fn rows_of_a_sheet_put_there_are_found() {
    for (from, to, left) in [
        (120, 190, 1),
        (50, 120, 1),
        (180, 250, 1),
        (50, 400, 0),
        (20, 99, 2),
        (200, 270, 2),
    ] {
        let mut e = engine();
        put(&mut e, 10, 100..350, true);
        put(&mut e, 20, (100..200).chain(300..350), false);
        let (id, view) = begin(&mut e);
        let before: Vec<u32> = (200..300).collect();
        assert_eq!(scan(&mut e, id, view, 100, 350), before);
        assert_eq!(noted(&e, 1 << 60), [range(100, 200), after(303, 350)]);

        let mut rows = SheetWriter::default();
        for k in from..to {
            rows.push(&key(k), b"v");
        }
        let sheet = Arc::new(rows.take().unwrap());
        e.data.apply_sheet(ts(1 << 40), &sheet).unwrap();
        let whole = noted(&e, 1 << 60);
        let as_before = [range(100, 200), after(303, 350)];
        let kept = as_before.iter().filter(|r| whole.contains(r)).count();
        assert_eq!(kept, left, "{from} to {to}: {whole:?}");

        // Later snapshots see it.
        put(&mut e, 1 << 41, [500], true);
        assert_eq!(scan(&mut e, id, view, 0, 500), before, "{from} to {to}");
        let (id, view) = begin(&mut e);
        let want: Vec<u32> = (0..500)
            .filter(|k| before.contains(k) || (from..to).contains(k))
            .collect();
        assert_eq!(scan(&mut e, id, view, 0, 500), want, "{from} to {to}");
    }
}

/// A scan of 0 to 19 by chunks, and what it says it passed.
fn by_chunks(e: &mut Engine, id: TxnId, view: View, shared: bool) -> (Vec<Vec<u8>>, Vec<Passed>) {
    let mut scan = MergeScan::new(range(0, 20), view.ts);
    let (mut got, mut passed) = (Vec::new(), Vec::new());
    while scan.rest().is_some() {
        scan.chunk(|r, chunk| {
            let step = match shared {
                true => Step::Done(e.shared_chunk(id, view, r, chunk).unwrap()),
                false => e.scan_chunk(id, view, r, chunk)?,
            };
            assert!(matches!(step, Step::Done(Memory::Has(None))));
            Ok::<_, TxnError>(None)
        })
        .unwrap();
        while scan.advance().unwrap() == At::Row {
            got.push(scan.row().0.to_vec());
            passed.extend(scan.take_gone());
        }
    }
    (got, passed)
}

/// What is known to be gone is not looked at: a row that nobody told of stays unseen.
#[test]
fn a_stretch_is_taken_at_its_word() {
    let mut e = deleted();
    put(&mut e, 40, [19], true);
    let (id, view) = begin(&mut e);
    let live = LIVE.map(key).to_vec();
    let passed = vec![(after(8, 15), 10)];
    for shared in [false, true] {
        let told = by_chunks(&mut e, id, view, shared);
        assert_eq!(told, (live.clone(), passed.clone()), "{shared}");
    }
    let mut told = Vec::new();
    let go_on = |_: &[u8], _: &[u8]| ControlFlow::Continue(());
    let (a, b) = (key(0), key(20));
    e.shared_scan(id, view, Included(&a), Excluded(&b), go_on, &mut told);
    assert_eq!(told, passed);
    told.into_iter().for_each(|g| e.note_gone(id, view, g));
    let bucket = e.data.of_mut(&key(0));
    bucket.parts.apply(&key(10), ts(30), Some(b"v")).unwrap();
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    for shared in [false, true] {
        assert_eq!(by_chunks(&mut e, id, view, shared).0, live, "{shared}");
    }
}

/// A row put by a transaction of this leader, whose rows go to memory together, is found too.
#[test]
fn a_row_that_a_transaction_put_there_is_found() {
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    scan(&mut e, id, view, 0, 20);
    let (writer, _) = begin(&mut e);
    let writes = [
        (2, None),
        (9, Some(&b"v"[..])),
        (12, Some(b"v")),
        (13, None),
    ];
    for (k, value) in writes {
        assert_eq!(e.write(writer, &key(k), value, false), Ok(Step::Done(())));
    }
    let step = e.commit(writer, &mut Nowhere);
    assert!(matches!(step, Ok(Commit::Pending(_))), "{step:?}");
    assert!(e.on_durable(writer));
    let (id, view) = begin(&mut e);
    let all = scan(&mut e, id, view, 0, 20);
    assert_eq!(all, [0, 1, 3, 4, 9, 12, 15, 16, 17, 18, 19]);
    // What follows the second row is so little that it was let go of.
    let left = [after(8, 9), after(9, 12)];
    assert_eq!(noted(&e, 1 << 60), left);
}

#[test]
fn an_older_snapshot_sees_what_was_there() {
    let mut e = engine();
    put(&mut e, 10, 0..20, true);
    let (old, before) = begin(&mut e);
    put(&mut e, 1 << 40, 5..15, false);
    let (id, view) = begin(&mut e);
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    assert_eq!(noted(&e, 1 << 60).len(), 1);
    let all: Vec<u32> = (0..20).collect();
    assert_eq!(scan(&mut e, old, before, 0, 20), all);
}

/// What a scan's own transaction deleted is there for others, and what it wrote is not in their way.
#[test]
fn own_writes_are_no_stretch_and_hide_none() {
    let mut e = engine();
    put(&mut e, 10, 0..20, true);
    let (id, _) = begin(&mut e);
    for k in 5..15 {
        assert_eq!(e.write(id, &key(k), None, false), Ok(Step::Done(())));
    }
    let view = e.view(id).unwrap();
    assert_eq!(scan(&mut e, id, view, 0, 20), LIVE);
    assert_eq!(noted(&e, 1 << 60), []);
    e.rollback(id).unwrap();
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    scan(&mut e, id, view, 0, 20);
    assert_eq!(
        e.write(id, &key(10), Some(b"own"), false),
        Ok(Step::Done(()))
    );
    assert_eq!(
        scan(&mut e, id, view, 0, 20),
        LIVE,
        "written after the view"
    );
    let view = e.view(id).unwrap();
    let mut want = LIVE.to_vec();
    want.insert(5, 10);
    assert_eq!(scan(&mut e, id, view, 0, 20), want);
    assert_eq!(scan(&mut e, id, view, 9, 11), [10]);
}

/// Commits after the snapshot count: a row put since ends the stretch, and one deleted since makes it one
/// for later snapshots only.
#[test]
fn what_was_committed_since_the_snapshot_is_looked_at() {
    let (row, dead) = (1 << 40, 1 << 41);
    for passed in [range(5, 15), range(11, 15), range(12, 15)] {
        let mut e = deleted();
        let (id, view) = begin(&mut e);
        put(&mut e, row, [12], true);
        put(&mut e, dead, [6], false);
        e.note_gone(id, view, (passed.clone(), 9));
        let from_there = match passed.start == key(12) {
            true => vec![],
            false => vec![KeyRange::new(&passed.start, &key(12))],
        };
        assert_eq!(noted(&e, 1 << 60), from_there);
        let since = if passed.start == key(5) {
            dead
        } else {
            view.ts.as_u64()
        };
        assert_eq!(noted(&e, since), from_there);
        assert_eq!(noted(&e, since - 1), []);
    }
}

/// Own writes are found in whatever order they came.
#[test]
fn a_range_the_transaction_wrote_to_is_not_noted() {
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    for k in [30, 7, 25, 3, 28] {
        assert_eq!(e.write(id, &key(k), None, false), Ok(Step::Done(())));
    }
    e.note_gone(id, view, (range(5, 15), 9));
    assert_eq!(noted(&e, 1 << 60), []);
    e.note_gone(id, view, (range(8, 15), 9));
    assert_eq!(noted(&e, 1 << 60), [range(8, 15)]);
}

#[test]
fn nothing_is_noted_that_this_leader_cannot_tell() {
    let try_it = |change: &dyn Fn(&mut Engine), ts_max: bool| {
        let mut e = deleted();
        let (id, mut view) = begin(&mut e);
        change(&mut e);
        if ts_max {
            view.ts = Timestamp::MAX;
        }
        e.note_gone(id, view, (range(5, 15), 9));
        !e.data.of(&key(0)).gone.is_empty()
    };
    assert!(try_it(&|_| (), false));
    assert!(!try_it(&|_| (), true));
    assert!(!try_it(&|e| e.park(1, 4), false));
    // Two buckets, of the databases 0 to 1 and of the others.
    let layout = Layout::new([(0, 1), (2, 2)]);
    let mut two = Engine::with_files(engine().settings, Timestamp::ZERO, &layout);
    let (id, view) = begin(&mut two);
    let both = KeyRange::new(&key(5), &2u64.to_be_bytes().map(|b| b | 1));
    two.note_gone(id, view, (both, 9));
    assert!(two.data.of(&key(0)).gone.is_empty());
    let mut e = deleted();
    let (id, view) = begin(&mut e);
    for forget in [
        &(|e: &mut Engine| e.park(1, 4)) as &dyn Fn(&mut Engine),
        &|e| e.forget_files(),
    ] {
        e.data.of_mut(&key(0)).parked = None;
        scan(&mut e, id, view, 0, 20);
        assert_eq!(noted(&e, 1 << 60).len(), 1);
        forget(&mut e);
        assert_eq!(noted(&e, 1 << 60), []);
    }
    e.note_gone(id + 1, view, (range(5, 15), 9));
}

/// However much was committed since, one note looks at so many entries, and ends there.
#[test]
fn a_note_looks_at_some_entries_only() {
    let mut e = engine();
    let n = LOOKED_AT as u32;
    put(&mut e, 10, 0..n + 9, false);
    let (id, view) = begin(&mut e);
    put(&mut e, 1 << 40, [n + 20], true);
    e.note_gone(id, view, (range(0, n + 9), 9));
    assert_eq!(noted(&e, 1 << 60), [range(0, n)]);
}

/// While others commit, each scan notes more than the one before.
#[test]
fn a_stretch_grows_whatever_else_is_committed() {
    let mut e = engine();
    let n = LOOKED_AT as u32;
    put(&mut e, 10, 0..3 * n, false);
    for (round, end) in [(1, n), (2, 2 * n), (3, 3 * n - 1)] {
        let (id, view) = begin(&mut e);
        put(&mut e, (1 << 40) * round, [3 * n + 20], true);
        e.note_gone(id, view, (range(0, 3 * n - 1), 9));
        assert_eq!(noted(&e, 1 << 60), [range(0, end)]);
    }
    // Those in a part that is known came later than others.
    assert_eq!(noted(&e, 9), []);
}

/// What is said of the keys behind the range is for a scan to find that read them: here nobody looked in
/// the files.
#[test]
fn a_note_ends_with_its_range_whatever_is_known_behind() {
    for known in [range(10, 30), range(25, 30)] {
        let mut e = engine();
        put(&mut e, 10, [5], false);
        put(&mut e, 1 << 40, [22, 35], true);
        let (id, view) = begin(&mut e);
        put(&mut e, 1 << 41, [6], false);
        let both = KeyRange::new(&key(0), &known.end.clone().unwrap());
        let want = match known.start == key(10) {
            true => vec![both],
            false => vec![range(0, 20), known.clone()],
        };
        e.data.of_mut(&key(0)).gone.note(known, ts(1 << 40), 9);
        e.note_gone(id, view, (range(0, 20), 9));
        assert_eq!(noted(&e, 1 << 60), want);
    }
}

/// What the files took over since the snapshot is not in memory to be looked at.
#[test]
fn nothing_is_noted_below_what_the_files_hold() {
    let mut e = Engine::with_files(engine().settings, Timestamp::ZERO, &Layout::one(1));
    let (id, mut view) = begin(&mut e);
    for (at, notes) in [(49, 0), (50, 1)] {
        view.ts = ts(at);
        for (files, noted_then) in [(false, 0), (true, notes)] {
            if files {
                let [through, _] = two_files_through([50, 0]);
                e.show(1, Some(through));
            }
            e.note_gone(id, view, (range(5, 15), 9));
            assert_eq!(noted(&e, 1 << 60).len(), noted_then, "{at}, {files}");
        }
        e.forget_files();
    }
}
