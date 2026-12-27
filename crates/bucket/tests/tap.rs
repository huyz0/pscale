//! Taps against a list of all commits (AC-50, AC-51): each version of the range after the freeze
//! once and in its place, or a refusal.

use std::collections::BTreeMap;
use std::sync::Arc;

use proptest::prelude::*;
use pscale_bucket::{
    COPIED_AT_ONCE, COPIED_BYTES, Parts, SheetWriter, Tap, Tapped, Untapped, Write,
};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

/// The `k`-th key: some are alike in more than their first 16 bytes.
fn key(k: u8) -> Vec<u8> {
    match k {
        0..5 => vec![k],
        _ => [&[4; 17], &[k][..]].concat(),
    }
}

fn range(from: u8, to: u8) -> KeyRange {
    KeyRange {
        start: key(from),
        end: Some(key(to)),
    }
}

fn write(key: u8, value: u64) -> Write {
    let value = (!value.is_multiple_of(5)).then(|| Box::from(value.to_be_bytes()));
    (self::key(key).into(), value)
}

/// A [`Tapped`] of its own.
#[derive(Clone, Debug)]
enum Event {
    Row(Timestamp, Write),
    Freeze(u64),
}

fn take(tap: &mut Tap) -> Result<Vec<Event>, Untapped> {
    let taken = tap.take()?;
    let own = |e: Tapped<'_>| match e {
        Tapped::Row { ts, key, value } => Event::Row(ts, (key.into(), value.map(Box::from))),
        Tapped::Freeze(i) => Event::Freeze(i),
    };
    let all: Vec<Event> = taken.iter().map(own).collect();
    assert_eq!(all.is_empty(), taken.is_empty());
    Ok(all)
}

/// All that `tap` has, taken until nothing is left.
fn drain(tap: &mut Tap) -> Result<Vec<Event>, Untapped> {
    let mut all = Vec::new();
    loop {
        let some = take(tap)?;
        if some.is_empty() {
            return Ok(all);
        }
        all.extend(some);
    }
}

/// The versions by the window they are in: the index of the freeze after them, the last one's 0.
type Windows = BTreeMap<(u64, Box<[u8]>), Vec<(Timestamp, Option<Box<[u8]>>)>>;

fn windows(events: &[Event]) -> Windows {
    let mut all = Windows::new();
    let mut open: Vec<(Timestamp, Write)> = Vec::new();
    let mut close = |open: &mut Vec<(Timestamp, Write)>, index| {
        for (ts, (k, v)) in open.drain(..) {
            all.entry((index, k)).or_default().push((ts, v));
        }
    };
    for e in events {
        match e {
            Event::Row(ts, row) => open.push((*ts, row.clone())),
            Event::Freeze(index) => close(&mut open, *index),
        }
    }
    close(&mut open, 0);
    all
}

#[derive(Clone, Copy, Debug)]
enum How {
    /// Row by row, as in a replay.
    Rows,
    Sorted,
    /// In one piece, if nothing is deleted.
    Sheet,
}

#[derive(Clone, Debug)]
enum Op {
    /// Keys, how far below the log index the timestamp is, and how it comes.
    Commit(Vec<u8>, u64, How),
    Freeze,
    /// Lets go of the oldest parts, so many.
    LetGo(usize),
    /// The last key's newest version again, as a replay may bring it.
    Again,
    /// A tap from the freeze so many before the last, on these keys.
    Tap(usize, u8, u8),
    /// Copies once, for the tap of this number.
    Copy(usize),
    Take(usize),
}

fn op() -> impl Strategy<Value = Op> {
    let keys = proptest::collection::btree_set(0u8..12, 1..5);
    let how = prop_oneof![Just(How::Rows), Just(How::Sorted), Just(How::Sheet)];
    prop_oneof![
        6 => (keys, prop_oneof![Just(0), 0u64..20], how)
            .prop_map(|(k, back, how)| Op::Commit(k.into_iter().collect(), back, how)),
        2 => Just(Op::Freeze),
        1 => (1usize..3).prop_map(Op::LetGo),
        1 => Just(Op::Again),
        3 => (0usize..4, 0u8..12, 0u8..14).prop_map(|(b, from, to)| Op::Tap(b, from, to)),
        2 => (0usize..5).prop_map(Op::Copy),
        2 => (0usize..5).prop_map(Op::Take),
    ]
}

struct Held {
    tap: Tap,
    after: u64,
    keys: std::ops::Range<u8>,
    whole: bool,
    got: Vec<Event>,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn a_tap_gives_each_version_after_its_freeze_once(ops in proptest::collection::vec(op(), 1..60)) {
        let mut parts = Parts::new();
        // Every version, with the freeze after it.
        let mut log: Vec<(u64, u8, Write, u64)> = Vec::new();
        let (mut freezes, mut let_go) = (vec![0], 0);
        let mut taps: Vec<Held> = Vec::new();
        for (i, op) in ops.into_iter().enumerate() {
            let index = i as u64 + 1;
            match op {
                Op::Commit(keys, back, how) => {
                    let newest = log.iter().filter(|l| keys.contains(&l.1)).map(|l| l.0).max();
                    let t = (100 + index).saturating_sub(back).max(newest.unwrap_or(0) + 1);
                    let writes: Vec<Write> = keys.iter().map(|&k| write(k, index)).collect();
                    log.extend(keys.iter().zip(&writes).map(|(&k, w)| (t, k, w.clone(), 0)));
                    match how {
                        How::Rows => {
                            for (k, v) in writes {
                                parts.apply_owned(k, ts(t), v).unwrap();
                            }
                        }
                        How::Sheet if writes.iter().all(|w| w.1.is_some()) => {
                            let mut sheet = SheetWriter::default();
                            for (k, v) in &writes {
                                sheet.push(k, v.as_deref().unwrap());
                            }
                            let sheet = Arc::new(sheet.take().unwrap());
                            prop_assert_eq!(sheet.len(), writes.len());
                            parts.apply_sheet(ts(t), &sheet).unwrap();
                        }
                        _ => parts.apply_sorted(ts(t), writes).unwrap(),
                    }
                }
                Op::Freeze => {
                    parts.freeze(index);
                    let mut cut = log.iter_mut().filter(|l| l.3 == 0).peekable();
                    if cut.peek().is_some() {
                        cut.for_each(|l| l.3 = index);
                        freezes.push(index);
                    }
                }
                Op::LetGo(n) => {
                    let through = parts.frozen().iter().take(n).next_back().map_or(0, |f| f.index());
                    let_go = let_go.max(through);
                    drop(parts.take_covered(through, None));
                }
                Op::Again => {
                    // Of a part that memory has yet.
                    let last = log.last().filter(|l| l.3 == 0 || l.3 > let_go);
                    if let Some((t, k, ..)) = last.cloned() {
                        let all = log.iter().filter(|l| l.1 == k).map(|l| l.0);
                        prop_assert_eq!(all.max(), Some(t));
                        prop_assert!(parts.apply(&key(k), ts(t), None).is_err());
                    }
                }
                Op::Tap(back, from, to) => {
                    let after = freezes[freezes.len().saturating_sub(back + 1)];
                    match parts.tap(range(from, to), after, usize::MAX) {
                        Ok(tap) => {
                            prop_assert!(after >= let_go);
                            taps.push(Held { tap, after, keys: from..to, whole: false, got: Vec::new() });
                        }
                        Err(why) => prop_assert_eq!((why, after < let_go), (Untapped::TooLate, true)),
                    }
                }
                Op::Copy(n) => {
                    if let Some(held) = taps.get_mut(n) {
                        held.whole = parts.copy(&mut held.tap);
                    }
                }
                Op::Take(n) => {
                    if let Some(held) = taps.get_mut(n).filter(|h| h.whole) {
                        held.got.extend(take(&mut held.tap).unwrap());
                    }
                }
            }
        }
        for mut held in taps {
            while !parts.copy(&mut held.tap) {}
            held.got.extend(drain(&mut held.tap).unwrap());
            let mut want = Windows::new();
            for (t, k, (key, value), window) in &log {
                if held.keys.contains(k) && (*window == 0 || *window > held.after) {
                    let of = want.entry((*window, key.clone())).or_default();
                    of.push((ts(*t), value.clone()));
                }
            }
            prop_assert_eq!(windows(&held.got), want);
            let freezes = held.got.iter().filter_map(|e| match e {
                Event::Row(..) => None,
                Event::Freeze(i) => Some(*i),
            });
            let freezes: Vec<_> = freezes.collect();
            prop_assert!(freezes.windows(2).all(|w| w[0] < w[1]));
        }
    }
}

fn fill(parts: &mut Parts, keys: Range16, t: u64) {
    let writes = keys.map(|k| (Box::from(k.to_be_bytes()), Some(Box::from([0; 8]))));
    parts.apply_sorted(ts(t), writes.collect()).unwrap();
}

type Range16 = std::ops::Range<u16>;

/// Commits and a freeze between two copies: each version still comes once.
#[test]
fn a_large_part_is_copied_in_pieces() {
    let n = 3 * COPIED_AT_ONCE as u16;
    for (freeze, filled) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut parts = Parts::new();
        if filled {
            let mut sheet = SheetWriter::default();
            for key in 0..n {
                sheet.push(&key.to_be_bytes(), &[0; 8]);
            }
            let sheet = Arc::new(sheet.take().unwrap());
            assert_eq!(sheet.len(), usize::from(n));
            parts.apply_sheet(ts(1), &sheet).unwrap();
        } else {
            fill(&mut parts, 0..n, 1);
        }
        let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
        assert!(!parts.copy(&mut tap));
        // Keys that were copied, and keys that were not.
        fill(&mut parts, 0..10, 2);
        fill(&mut parts, n - 10..n, 3);
        let mut copies = 1;
        if freeze {
            parts.freeze(9);
            fill(&mut parts, 5..15, 4);
        }
        while !parts.copy(&mut tap) {
            copies += 1;
        }
        assert_eq!(copies, if freeze { 1 } else { 3 }, "in pieces");
        let got = drain(&mut tap).unwrap();
        let rows = |t: u64| {
            let of = |e: &&Event| matches!(e, Event::Row(at, _) if *at == ts(t));
            // One after another.
            let first = got.iter().skip_while(|e| !of(e));
            assert_eq!(first.take_while(of).count(), got.iter().filter(of).count());
            got.iter().filter(of).count()
        };
        assert_eq!([1, 2, 3].map(rows), [usize::from(n), 10, 10]);
        assert_eq!(rows(4), if freeze { 10 } else { 0 });
        let freezes = got.iter().filter(|e| matches!(e, Event::Freeze(9))).count();
        assert_eq!(freezes, usize::from(freeze));
    }
}

#[test]
fn a_full_tap_ends_and_commits_go_on() {
    let mut parts = Parts::new();
    let mut tap = parts.tap(KeyRange::all(), 0, 519).unwrap();
    let mut other = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
    assert!(parts.copy(&mut tap) && parts.copy(&mut other));
    fill(&mut parts, 0..10, 1);
    // Two bytes of key, eight of value and sixteen before them.
    assert_eq!((tap.bytes(), tap.ended()), (260, None));
    fill(&mut parts, 0..10, 2);
    assert_eq!((tap.bytes(), tap.ended()), (0, Some(Untapped::Full)));
    assert_eq!(tap.take().err(), Some(Untapped::Full));
    fill(&mut parts, 0..10, 3);
    assert_eq!(parts.versions(), 30);
    assert_eq!(drain(&mut other).unwrap().len(), 30);
    assert_eq!(other.bytes(), 0);
}

#[test]
fn a_tap_ends_with_its_memory_or_when_told() {
    let mut parts = Parts::new();
    let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
    parts.end_taps(Untapped::Skipped);
    parts.end_taps(Untapped::Gone);
    assert_eq!(tap.take().err(), Some(Untapped::Skipped));
    let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
    assert!(parts.copy(&mut tap));
    drop(parts);
    assert_eq!(tap.take().err(), Some(Untapped::Gone));
}

/// Rows of many sizes over many pieces of memory, some larger than one.
#[test]
fn rows_of_any_size_come_back_as_they_were() {
    let mut parts = Parts::new();
    let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
    assert!(parts.copy(&mut tap));
    let lens = [0, 1, 100, 65_518, 65_519, 65_520, 200_000, 0, 30_000];
    let mut want = Vec::new();
    for i in 0..60u8 {
        let len = lens[usize::from(i) % lens.len()] + usize::from(i) / 9;
        let value = (i % 7 != 0).then(|| vec![i; len].into_boxed_slice());
        let key = Box::from([i]);
        want.push((ts(1), (key, value)));
        if i % 20 == 19 {
            let rows = want[want.len() - 20..].iter().map(|(_, w)| w.clone());
            parts.apply_sorted(ts(1), rows.collect()).unwrap();
        }
    }
    let got = drain(&mut tap).unwrap().into_iter().map(|e| match e {
        Event::Row(ts, w) => (ts, w),
        Event::Freeze(_) => unreachable!("none was made"),
    });
    assert!(got.eq(want));
}

/// Parts and copied rows are held until the tap has given them, or has ended and been looked at.
#[test]
fn a_tap_says_what_it_holds_and_frees_it_when_it_ends() {
    let held = |full: bool| {
        let mut parts = Parts::new();
        fill(&mut parts, 0..100, 1);
        parts.freeze(5);
        fill(&mut parts, 0..100, 2);
        let mut tap = parts.tap(KeyRange::all(), 0, 1_000).unwrap();
        let part = std::sync::Arc::downgrade(&parts.frozen()[0]);
        let of_part = parts.frozen()[0].table().bytes();
        assert_eq!(tap.bytes(), of_part);
        assert!(parts.copy(&mut tap));
        let copied = tap.bytes() - of_part;
        assert!((100 * 26..100 * 50).contains(&copied), "{copied}");
        drop(parts.take_covered(5, None));
        assert!(part.upgrade().is_some());
        if full {
            fill(&mut parts, 0..100, 3);
            assert_eq!(tap.take().err(), Some(Untapped::Full));
        } else {
            assert_eq!(drain(&mut tap).unwrap().len(), 201);
        }
        assert!(part.upgrade().is_none());
        tap.bytes()
    };
    assert_eq!([true, false].map(held), [0, 0]);
}

/// A copy lets go of the memory's lock after so many versions or bytes, amid one key's too.
#[test]
fn long_rows_and_long_histories_are_copied_in_pieces() {
    let long = COPIED_BYTES / 4;
    let copies = |rows: u16, versions: u64, len: usize| {
        let mut parts = Parts::new();
        for v in 1..=versions {
            let writes = (0..rows).map(|k| {
                let value = vec![v as u8; len].into_boxed_slice();
                (Box::from(k.to_be_bytes()), Some(value))
            });
            parts.apply_sorted(ts(v), writes.collect()).unwrap();
        }
        let mut tap = parts.tap(KeyRange::all(), 0, usize::MAX).unwrap();
        let mut n = 1;
        while !parts.copy(&mut tap) {
            // One that comes meanwhile is given once.
            if n == 1 {
                parts.apply(&[0, 0], ts(versions + 1), None).unwrap();
            }
            n += 1;
        }
        let got = drain(&mut tap).unwrap();
        assert_eq!(
            got.len() as u64,
            u64::from(rows) * versions + u64::from(n > 1)
        );
        n
    };
    assert_eq!(copies(10, 1, long), 3);
    assert_eq!(copies(1, 10, long), 3);
    assert_eq!(copies(1, 3 * COPIED_AT_ONCE as u64 - 2, 8), 3);
    assert_eq!(copies(10, 1, 8), 1);
}

/// What its holder has yet to apply counts towards the limit until it says that less is left.
#[test]
fn what_was_taken_and_not_applied_counts_towards_the_limit() {
    let ends = |kept: usize, then: Option<usize>| {
        let mut parts = Parts::new();
        let mut tap = parts.tap(KeyRange::all(), 0, 1_000).unwrap();
        assert!(parts.copy(&mut tap));
        fill(&mut parts, 0..10, 1);
        let taken = tap.take().unwrap();
        assert!((10 * 9..1_000).contains(&taken.bytes()), "{taken:?}");
        tap.keep(kept);
        if let Some(less) = then {
            tap.keep(less);
        }
        fill(&mut parts, 0..10, 2);
        tap.ended()
    };
    assert_eq!(ends(0, None), None);
    assert_eq!(ends(1_000, None), Some(Untapped::Full));
    assert_eq!(ends(1_000, Some(0)), None);
}
