use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::ops::ControlFlow;
use std::sync::Arc;

use pscale_clock::Timestamp;
use pscale_sim::Entropy;

use crate::memtable::{ApplyError, KEYS_PER_MARK, Memtable, TOGETHER, VERSION_OVERHEAD};
use crate::sheet::{Added, Sheet, SheetWriter};

fn ts(n: u64) -> Timestamp {
    Timestamp::from_u64(n)
}

fn key(i: u64) -> [u8; 9] {
    let mut k = [b'k'; 9];
    k[1..].copy_from_slice(&i.to_be_bytes());
    k
}

fn sheet(keys: impl Iterator<Item = u64>, value: &str) -> Arc<Sheet> {
    let mut w = SheetWriter::default();
    keys.for_each(|k| assert_eq!(w.push(&key(k), value.as_bytes()), Added::Yes));
    Arc::new(w.take().unwrap())
}

fn compare(a: &Memtable, b: &Memtable, r: &mut Entropy, keys: u64, last: u64) {
    assert!(a.iter().eq(b.iter()));
    let sums = |m: &Memtable| (m.versions(), m.newest(), m.oldest());
    assert_eq!(sums(a), sums(b));
    let marks = |m: &Memtable| m.marks(Unbounded, Unbounded).count();
    assert!(marks(a).abs_diff(marks(b)) <= 3 + marks(b) / 4);
    for _ in 0..40 {
        let at = ts(r.below(last + 2));
        let mut asked: Vec<_> = (0..1 + r.below(64)).map(|_| key(r.below(keys))).collect();
        if r.below(2) == 0 {
            // Near each other and in order, as an index gives them, or nearly.
            let (from, step) = (r.below(keys), 1 + r.below(80));
            let near = |(i, k): (u64, &mut [u8; 9])| *k = key(from + i * step - r.below(step));
            (0..).zip(&mut asked).skip(1).for_each(near);
            let n = asked.len() as u64;
            asked.swap(r.below(n) as usize, r.below(n) as usize);
        }
        let asked: Vec<&[u8]> = asked.iter().map(|k| &k[..]).collect();
        let mut seen = [[None; TOGETHER]; 2];
        a.get_many(&asked, at, &mut seen[0]);
        b.get_many(&asked, at, &mut seen[1]);
        assert_eq!(seen[0], seen[1]);
        for (k, seen) in asked.iter().zip(seen[0]) {
            assert_eq!(a.get(k, at), seen);
            assert_eq!(b.get(k, at), seen);
            assert_eq!(a.latest(k), b.latest(k));
            assert_eq!(a.first_after(k, at), b.first_after(k, at));
            assert_eq!(a.first_delete_from(k, at), b.first_delete_from(k, at));
            assert!(a.after(k, at).eq(b.after(k, at)));
        }
        let (from, to) = (key(r.below(keys)), key(r.below(keys)));
        let ends: [Edges<'_>; 5] = [
            (Included(&from), Excluded(&to)),
            (Excluded(&from), Included(&to)),
            (Included(&from), Unbounded),
            (Unbounded, Excluded(&to)),
            (Included(&from), Included(&from)),
        ];
        let (start, end) = ends[r.below(5) as usize];
        assert!(a.scan(start, end, at).eq(b.scan(start, end, at)));
        assert!(
            a.scan_versions(start, end, at)
                .eq(b.scan_versions(start, end, at))
        );
        assert_eq!(a.changed(start, end, at), b.changed(start, end, at));
        let chains = |m: &Memtable| -> Vec<_> {
            let all = m.chains(start, end);
            all.map(|(k, v)| (k.to_vec(), v.map(|v| v.ts).collect::<Vec<_>>()))
                .collect()
        };
        assert_eq!(chains(a), chains(b));
        // Broken off, and gone on with.
        let stop = 1 + r.below(300) as usize;
        let visited = |m: &Memtable| {
            let (mut scan, mut seen) = (m.scan_versions(start, end, at), Vec::new());
            for stop in [stop, usize::MAX] {
                let _ = scan.visit(|k, v, any| {
                    seen.push((k.to_vec(), v.map(<[u8]>::to_vec), any));
                    match seen.len() == stop {
                        true => ControlFlow::Break(()),
                        false => ControlFlow::Continue(()),
                    }
                });
            }
            seen
        };
        assert_eq!(visited(a), visited(b));
        // It may say one with more keys behind it, and never one with fewer.
        let n = 1 + r.below(100) as usize;
        let behind = |k: Option<&[u8]>| k.map(|k| b.scan_versions(Included(k), end, at).count());
        let (got, want) = (a.tail(start, end, n), b.tail(start, end, n));
        assert!(want.is_some() || got.is_none());
        assert!(behind(got).is_none_or(|got| got >= n && got <= 2 * n));
    }
}

type Edges<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

/// Commits in one piece and others, over and between each other, against a memtable that got each row
/// alone.
#[test]
fn they_are_as_rows_that_came_alone() {
    let (mut kept, mut apart) = (0, 0);
    for seed in 0..120 {
        let mut r = Entropy::new(seed);
        let keys = [400, 40_000, 400_000][r.below(3) as usize];
        let (mut a, mut b) = (Memtable::new(), Memtable::new());
        for t in 1..1 + r.below(12) {
            let value = format!("v{t}");
            if r.below(5) == 0 {
                a.watch();
                b.watch();
            }
            if r.below(2) == 0 {
                let (from, step) = (r.below(keys), 1 + r.below(3));
                let n = [3, 63, 64, 65, 500, 3_000][r.below(6) as usize];
                let s = sheet((0..n).map(|i| from + i * step), &value);
                let before = a.sheets.rows();
                a.apply_sheet(ts(t), &s).unwrap();
                kept += usize::from(a.sheets.rows() > before);
                apart += usize::from(a.sheets.rows() == before);
                for (k, v) in s.rows(0, s.len()) {
                    b.apply(k, ts(t), Some(v)).unwrap();
                }
            } else {
                let n = r.below(200);
                let mut all: Vec<_> = (0..n).map(|_| r.below(keys)).collect();
                all.sort_unstable();
                all.dedup();
                let value = |k: u64| (!k.is_multiple_of(3)).then(|| value.as_bytes().into());
                let write = |k: &u64| (Box::from(&key(*k)[..]), value(*k));
                a.apply_sorted(ts(t), all.iter().map(write)).unwrap();
                b.apply_sorted(ts(t), all.iter().map(write)).unwrap();
            }
        }
        compare(&a, &b, &mut r, keys + 100, 12);
    }
    assert!(kept > 90 && apart > 90, "{kept} {apart}");
}

/// A record that is replayed again, or too late, is refused, whatever form it has now or had then.
#[test]
fn versions_out_of_order_are_refused() {
    let mut m = Memtable::new();
    let s = sheet(10..200, "v");
    assert_eq!(
        m.apply_sheet(Timestamp::MAX, &s),
        Err(ApplyError::ReservedTimestamp)
    );
    m.apply_sheet(ts(5), &s).unwrap();
    assert_eq!(m.sheets.rows(), 190);
    let refused = |by| {
        Err(ApplyError::OutOfOrder {
            ts: ts(by),
            newest: ts(5),
        })
    };
    for t in [4, 5] {
        assert_eq!(m.apply_sheet(ts(t), &s), refused(t));
        assert_eq!(m.apply(&key(10), ts(t), None), refused(t));
        let writes = (199..201).map(|k| (Box::from(&key(k)[..]), None));
        assert_eq!(m.apply_sorted(ts(t), writes), refused(t));
    }
    assert_eq!(m.apply(&key(200), ts(4), None), Ok(()), "of no sheet");
    assert_eq!(m.apply(&key(10), ts(6), None), Ok(()));
    assert_eq!(m.versions(), 192);
    assert_eq!(m.oldest(), Some(ts(4)));
}

#[test]
fn they_are_charged_for_what_they_take() {
    let mut m = Memtable::new();
    let s = sheet(0..5_000, "value");
    m.apply_sheet(ts(1), &s).unwrap();
    let marks = 5_000 / KEYS_PER_MARK;
    assert_eq!(m.marks(Unbounded, Unbounded).count(), marks);
    let beside = (marks + 1) * (VERSION_OVERHEAD + 9);
    assert_eq!(m.bytes(), s.size() + beside);
}

/// Keys asked for at once of which a sheet, a sheet with others among its keys, and the tree have some each.
#[test]
fn many_keys_are_found_wherever_they_lie() {
    let mut m = Memtable::new();
    m.apply_sheet(ts(1), &sheet(0..100, "one")).unwrap();
    m.apply_sheet(ts(2), &sheet((200..500).step_by(2), "two"))
        .unwrap();
    for k in [150, 300, 301] {
        m.apply(&key(k), ts(3), Some(b"three")).unwrap();
    }
    let of = |k: u64| match k {
        150 | 300 | 301 => Some(&b"three"[..]),
        0..100 => Some(&b"one"[..]),
        200..500 if k.is_multiple_of(2) => Some(&b"two"[..]),
        _ => None,
    };
    let mut asked = [5, 300, 150, 600, 202, 301, 303, 99, 100, 498];
    for _ in 0..asked.len() {
        asked.rotate_left(1);
        let keys = asked.map(key);
        // One is shorter than what the keys of a sheet have in common.
        let mut keys: Vec<&[u8]> = keys.iter().map(|k| &k[..]).collect();
        keys.push(b"k");
        let mut seen = [None; TOGETHER];
        m.get_many(&keys, ts(3), &mut seen);
        let values = seen.map(|v| v.and_then(|v| v.value));
        assert_eq!(values[..10], asked.map(of));
        assert_eq!(values[10..], [None; TOGETHER - 10]);
    }
}

/// So many keys from the end of a range on, over more sheets than one leaf of their tree has.
#[test]
fn a_range_is_counted_from_its_end() {
    let mut m = Memtable::new();
    let sheets = 150;
    for i in 0..sheets {
        m.apply_sheet(ts(1), &sheet((0..64).map(|k| 100 * i + k), "v"))
            .unwrap();
    }
    let all: Vec<_> = m.iter().map(|(k, _)| k.to_vec()).collect();
    assert_eq!((all.len(), m.sheets.rows()), (9_600, 9_600));
    let mut r = Entropy::new(1);
    for i in 0..3_000 {
        let [a, b] = [(); 2].map(|()| r.below(100 * sheets + 50));
        let (from, to) = (key(a.min(b)), key(a.max(b)));
        let end = match i % 3 {
            0 => Unbounded,
            1 => Included(&to[..]),
            _ => Excluded(&to[..]),
        };
        let start = if i % 7 == 0 {
            Unbounded
        } else {
            Included(&from[..])
        };
        if a == b {
            continue;
        }
        let within = |k: &&Vec<u8>| std::ops::RangeBounds::<[u8]>::contains(&(start, end), &k[..]);
        let n = 1 + r.below([10, 200, 10_000][i % 3]) as usize;
        let want = all.iter().filter(within).nth_back(n - 1);
        let got = m.sheets.nth_back(start, end, n);
        assert_eq!(got, want.map(|k| &k[..]), "{n} of {start:?} to {end:?}");
    }
}

/// Marks lie where they would if each row had come alone.
#[test]
fn marks_go_on_from_the_keys_before() {
    let (mut a, mut b) = (Memtable::new(), Memtable::new());
    let mut next = 0;
    for (t, n) in (1..).zip([700, 5_000, 63, 400, 2_042, 1_021, 64]) {
        let s = sheet(next..next + n, "v");
        next += n;
        let before = a.sheets.rows();
        a.apply_sheet(ts(t), &s).unwrap();
        // The memory of a few rows is not worth a sheet.
        assert_eq!(a.sheets.rows() > before, n >= 64);
        for (k, v) in s.rows(0, s.len()) {
            b.apply(k, ts(t), Some(v)).unwrap();
        }
        let marks = |m: &Memtable| m.marks(Unbounded, Unbounded).map(<[u8]>::to_vec).collect();
        let [a, b]: [Vec<_>; 2] = [&a, &b].map(marks);
        assert_eq!(a, b);
    }
}
