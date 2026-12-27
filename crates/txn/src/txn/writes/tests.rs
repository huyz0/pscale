use std::ops::Bound::{Excluded, Included, Unbounded};

use pscale_sim::Entropy;

use super::*;
use crate::keys::Keys;

/// A write set with the table that knows its keys, as the engine has them.
struct Own {
    keys: Keys,
    w: WriteSet,
}

impl Own {
    fn new() -> Self {
        Own {
            keys: Keys::new(1),
            w: WriteSet::default(),
        }
    }

    fn put(&mut self, key: &[u8], value: Option<&[u8]>) {
        let id = self.keys.enter(key);
        let prev = self.keys[id].write(1, self.w.next());
        let prev = prev.or_else(|| self.w.fresh(key));
        self.w.put(id, prev, key, value);
    }

    /// Writes a key that was never written.
    fn put_fresh(&mut self, key: &[u8], value: &[u8]) -> bool {
        assert_eq!((self.keys.find(key), self.w.fresh(key)), (None, None));
        let did = self.w.put_fresh(key, value);
        if !did {
            self.put(key, Some(value));
        }
        did
    }

    /// Writes keys that were never written, which rise.
    fn put_sheet(&mut self, rows: &[(Vec<u8>, Option<Vec<u8>>)]) {
        let mut w = pscale_bucket::SheetWriter::default();
        for (key, value) in rows {
            assert_eq!((self.keys.find(key), self.w.fresh(key)), (None, None));
            w.push(key, value.as_ref().unwrap());
        }
        let sheet = w.take().unwrap();
        assert_eq!(sheet.len(), rows.len());
        if self.w.has_room(sheet.first()) {
            self.w.put_sheet(&Arc::new(sheet));
        }
    }

    fn get_at(&self, key: &[u8], mark: usize) -> Option<Option<&[u8]>> {
        let known = self.keys.find(key).and_then(|at| self.keys[at].write_of(1));
        self.w.get_at(known.or_else(|| self.w.fresh(key))?, mark)
    }

    fn truncate(&mut self, len: usize) {
        let keys = &mut self.keys;
        self.w.truncate(len, |id, prev| {
            match prev {
                Some(at) => _ = keys[id].write(1, at),
                None => keys[id].unwrite(1, &mut Vec::new()),
            }
            keys.tidy(id);
        });
    }
}

#[test]
fn truncate_restores_earlier_writes() {
    let mut o = Own::new();
    o.put(b"a", Some(b"1"));
    let mark = o.w.len();
    o.put(b"a", Some(b"2"));
    o.put(b"b", None);
    assert_eq!(o.get_at(b"a", usize::MAX), Some(Some(&b"2"[..])));
    assert_eq!(o.get_at(b"b", usize::MAX), Some(None));
    o.truncate(mark);
    assert_eq!(o.keys.len(), 1, "nobody writes b any more");
    assert_eq!(o.get_at(b"a", usize::MAX), Some(Some(&b"1"[..])));
    assert_eq!(o.get_at(b"b", usize::MAX), None);
    assert_eq!(o.w.bytes(), WRITE_OVERHEAD + 2);
    o.w.put_in_order();
    assert_eq!(o.w.range(Unbounded, Unbounded, usize::MAX).count(), 1);
}

#[test]
fn a_mark_hides_later_writes() {
    let mut o = Own::new();
    o.put(b"a", Some(b"1"));
    o.put(b"a", Some(b"2"));
    o.put(b"b", Some(b"3"));
    o.put(b"a", None);
    assert!(!o.w.is_ordered());
    o.w.put_in_order();
    let at = |m: usize| {
        (
            o.get_at(b"a", m).map(|v| v.map(<[u8]>::to_vec)),
            o.w.range(Unbounded, Unbounded, m).count(),
        )
    };
    assert_eq!(at(0), (None, 0));
    assert_eq!(at(1), (Some(Some(b"1".to_vec())), 1));
    assert_eq!(at(2), (Some(Some(b"2".to_vec())), 1));
    assert_eq!(at(3), (Some(Some(b"2".to_vec())), 2));
    assert_eq!(at(4), (Some(None), 2));
}

#[test]
fn into_writes_keeps_the_last_write_per_key_in_key_order() {
    let mut o = Own::new();
    o.put(b"b", Some(b"1"));
    o.put(b"a", Some(b"1"));
    o.put(b"b", None);
    assert!(!o.w.is_empty());
    let (out, filled) = o.w.into_writes();
    assert!(filled.is_empty());
    assert_eq!(
        out,
        vec![
            (Box::from(&b"a"[..]), Some(Box::from(&b"1"[..]))),
            (Box::from(&b"b"[..]), None)
        ]
    );
}

/// Random writes, savepoints undone and ranges, in rising key order, or not, or first not and then, against
/// a list of every write that is gone through whole.
#[test]
fn reads_find_what_a_list_of_the_writes_holds() {
    let (mut rose, mut fell, mut both, mut fresh, mut sheets) = (0, 0, 0, 0, [0; 3]);
    for seed in 0..1_000 {
        let mut r = Entropy::new(seed);
        let (mut o, mut all) = (Own::new(), Vec::<(Vec<u8>, Option<Vec<u8>>)>::new());
        let rising_from = [0, 15, 60][r.below(3) as usize];
        for step in 0..60u8 {
            let key = if step >= rising_from {
                step
            } else {
                r.below(20) as u8
            };
            let value = (r.below(4) > 0).then(|| vec![step]);
            match r.below(13) {
                12 => {
                    let rows = r.below(6) as u8 + 1;
                    let free = |k: &u8| all.iter().all(|(key, _)| key[0] != *k);
                    let rows = (key..60).filter(free).take(rows.into());
                    let rows: Vec<_> = rows.map(|k| (vec![k], Some(vec![step]))).collect();
                    if !rows.is_empty() {
                        o.put_sheet(&rows);
                        sheets[0] += 1;
                        all.extend(rows);
                    }
                }
                0 => {
                    let len = r.below(all.len() as u64 + 1) as usize;
                    all.truncate(len);
                    o.truncate(len);
                }
                1 => o.w.put_in_order(),
                2..5 if all.iter().all(|(k, _)| k[0] != key) => {
                    fresh += usize::from(o.put_fresh(&[key], &[step]));
                    all.push((vec![key], Some(vec![step])));
                }
                _ => {
                    o.put(&[key], value.as_deref());
                    all.push((vec![key], value));
                }
            }
            let mark = r.below(all.len() as u64 + 2) as usize;
            let seen = &all[..mark.min(all.len())];
            let newest = |k: &[u8]| seen.iter().rev().find(|(key, _)| key == k);
            for k in 0..60 {
                let want = newest(&[k]).map(|(_, v)| v.as_deref());
                assert_eq!(o.get_at(&[k], mark), want, "seed {seed}: key {k}");
            }
            assert_eq!(o.w.len(), all.len());
            assert_eq!(o.w.filled().row(all.len() as u32), None);
            let content =
                |w: &(Vec<u8>, Option<Vec<u8>>)| w.0.len() + w.1.as_ref().map_or(0, Vec::len);
            let bytes = all
                .iter()
                .map(|w| WRITE_OVERHEAD + content(w))
                .sum::<usize>();
            assert_eq!(o.w.bytes(), bytes);
            assert_eq!(o.w.first_key(), all.iter().map(|(k, _)| &**k).min());
            if o.w.is_ordered() {
                let (a, b) = ([r.below(60) as u8], [r.below(60) as u8]);
                let bounds = [
                    (Included(&a[..]), Excluded(&b[..])),
                    (Excluded(&a[..]), Included(&b[..])),
                    (Unbounded, Included(&b[..])),
                    (Included(&a[..]), Unbounded),
                ];
                let (from, to) = bounds[r.below(4) as usize];
                let want = (0..60u8).filter_map(|k| {
                    let within = !is_before(&[k], from) && !is_after(&[k], to);
                    let (k, v) = newest(&[k]).filter(|_| within)?;
                    Some((&**k, v.as_deref()))
                });
                let got: Vec<_> = o.w.range(from, to, mark).collect();
                assert_eq!(got, want.collect::<Vec<_>>(), "seed {seed}");
                // All rows of a strip at once, and one by one.
                for strip in o.w.filled().strips((from, to), mark) {
                    let (mut left, mut each) = (strip.clone(), vec![strip.first()]);
                    while left.advance() {
                        each.push(left.first());
                    }
                    assert_eq!(each.last().unwrap().0, strip.last());
                    assert!(strip.rows().eq(each), "seed {seed}");
                }
                let keys = r.below(4) as usize + 1;
                let end = o.w.tail(from, to, keys).map(<[u8]>::to_vec);
                let all: Vec<_> = o.w.range(from, to, usize::MAX).map(|w| w.0).collect();
                let want = all.len().checked_sub(keys).map(|at| all[at].to_vec());
                assert_eq!(end, want, "seed {seed}");
                rose += usize::from(o.w.order.is_none() && !got.is_empty());
                fell += usize::from(o.w.order.is_some() && !got.is_empty());
                both += usize::from(o.w.order.is_some() && o.w.log.len() > o.w.tail + 1);
            }
        }
        let mut last = BTreeMap::new();
        all.iter().for_each(|(k, v)| _ = last.insert(k, v));
        let had = o.w.filled().sheets().count();
        let (writes, filled) = o.w.into_writes();
        assert!(writes.is_sorted_by(|a, b| a.0 < b.0));
        sheets[1] += filled.sheets().count();
        sheets[2] += had - filled.sheets().count();
        assert_eq!(filled.rows(), filled.rows_of().count());
        let mut writes: Vec<_> = writes.into_iter().chain(filled.rows_of()).collect();
        writes.sort();
        let writes = writes.iter().map(|(k, v)| (k.to_vec(), v.as_deref()));
        assert!(writes.eq(last.into_iter().map(|(k, v)| (k.clone(), v.as_deref()))));
    }
    assert!(rose > 1_000 && fell > 1_000, "{rose} and {fell}");
    assert!(both > 1_000 && fresh > 1_000, "{both} and {fresh}");
    assert!(sheets.iter().all(|n| *n > 500), "{sheets:?}");
}

/// Tables that are filled and indexes that are built are parts in order by themselves, however they are
/// read, written again and undone.
#[test]
fn long_parts_in_order_stay_as_they_are() {
    let mut o = Own::new();
    let key = |table: u8, i: u16| [&[table][..], &i.to_be_bytes()].concat();
    o.put(b"z", None);
    o.put(b"a", None);
    for table in [5, 4, 3] {
        for i in 0..500 {
            match table {
                4 => o.put(&key(table, i), Some(b"v")),
                _ => assert!(o.put_fresh(&key(table, i), b"v")),
            }
        }
        o.w.put_in_order();
    }
    o.put(b"b", None);
    assert_eq!(o.keys.len(), 503, "only the writes know the others");
    let runs: Vec<_> = o.w.runs.iter().collect();
    assert_eq!((runs, o.w.tail), (vec![(2, 502), (502, 1_002)], 1_002));
    assert_eq!(o.w.order.as_ref().map(BTreeMap::len), Some(2));
    o.put(&key(3, 7), None);
    o.put(&key(5, 499), Some(b"w"));
    o.w.put_in_order();
    let all = |o: &Own, mark| {
        let all = o.w.range(Unbounded, Unbounded, mark);
        let all: Vec<_> = all
            .map(|(k, v)| (k.to_vec(), v.map(<[u8]>::to_vec)))
            .collect();
        assert!(all.is_sorted_by(|a, b| a.0 < b.0));
        all
    };
    assert_eq!(all(&o, usize::MAX).len(), 1_503);
    let found = |key: Vec<u8>, mark| all(&o, mark).into_iter().find(|(k, _)| *k == key);
    assert_eq!(found(key(3, 7), usize::MAX), Some((key(3, 7), None)));
    assert_eq!(
        found(key(3, 7), 1_503),
        Some((key(3, 7), Some(b"v".to_vec())))
    );
    assert_eq!(
        o.w.tail(Unbounded, Excluded(&key(5, 499)), 2),
        Some(&key(5, 497)[..])
    );
    assert_eq!(
        o.w.tail(Unbounded, Included(&key(5, 499)), 2),
        Some(&key(5, 498)[..])
    );
    let is = |v: &'static [u8]| move |found: Option<&[u8]>| found == Some(v);
    let within = |i| (Included(key(5, i)), Included(key(5, i)));
    let kept = |i, marks: &[usize], v| {
        let (a, b) = within(i);
        let range = (a.as_ref().map(|k| &k[..]), b.as_ref().map(|k| &k[..]));
        o.w.any_kept(range, marks, is(v))
    };
    assert!(kept(499, &[usize::MAX], b"w") && !kept(499, &[usize::MAX], b"v"));
    assert!(kept(499, &[1_503, usize::MAX], b"v") && kept(498, &[usize::MAX], b"v"));
    o.truncate(700);
    assert_eq!(o.w.runs.iter().collect::<Vec<_>>(), [(2, 502), (502, 700)]);
    assert_eq!(
        (o.get_at(&key(4, 197), 700), o.get_at(&key(4, 198), 700)),
        (Some(Some(&b"v"[..])), None)
    );
    o.w.put_in_order();
    assert_eq!(all(&o, usize::MAX).len(), 700);
    assert_eq!(o.w.into_writes().0.len(), 700);
}

/// Nobody makes a range look into many parts: from some number on they are ordinary writes.
#[test]
fn a_write_set_has_few_parts() {
    let mut o = Own::new();
    let mut did = 0;
    for i in (0..200u8).rev().filter(|i| *i != b'a') {
        did += usize::from(o.put_fresh(&[i], b""));
        o.put(b"a", None);
    }
    assert_eq!((did, o.w.runs.iter().count()), (64, 64));
    o.w.put_in_order();
    assert_eq!(o.w.range(Unbounded, Unbounded, usize::MAX).count(), 200);
}

#[test]
fn a_part_goes_on_when_there_is_no_room_for_another() {
    let mut o = Own::new();
    // Each begins a part.
    for i in (100..=164u8).rev() {
        assert!(o.put_fresh(&[i], b""));
    }
    for more in 0..100 {
        assert!(o.put_fresh(&[100, more], b""));
    }
    assert_eq!(o.w.runs.iter().count(), 64);
    assert!(!o.put_fresh(&[100, 5, 5], b""));
}
