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
        self.w.put(id, prev, key, value);
    }

    fn get_at(&self, key: &[u8], mark: usize) -> Option<Option<&[u8]>> {
        let at = self.keys[self.keys.find(key)?].write_of(1)?;
        self.w.get_at(at, mark)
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
    let out = o.w.into_writes();
    assert_eq!(
        out,
        vec![
            (Box::from(&b"a"[..]), Some(Box::from(&b"1"[..]))),
            (Box::from(&b"b"[..]), None)
        ]
    );
}

/// Random writes, savepoints undone and ranges, in rising key order or not, against a list of
/// every write that is gone through whole.
#[test]
fn reads_find_what_a_list_of_the_writes_holds() {
    let (mut rose, mut fell) = (0, 0);
    for seed in 0..500 {
        let mut r = Entropy::new(seed);
        let (mut o, mut all) = (Own::new(), Vec::<(Vec<u8>, Option<Vec<u8>>)>::new());
        let rising = r.below(2) == 0;
        for step in 0..60u8 {
            let key = if rising { step } else { r.below(20) as u8 };
            let value = (r.below(4) > 0).then(|| vec![step]);
            match r.below(12) {
                0 => {
                    let len = r.below(all.len() as u64 + 1) as usize;
                    all.truncate(len);
                    o.truncate(len);
                }
                1 => o.w.put_in_order(),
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
                let keys = r.below(4) as usize + 1;
                let end = o.w.tail(from, to, keys).map(<[u8]>::to_vec);
                let all: Vec<_> = o.w.range(from, to, usize::MAX).map(|w| w.0).collect();
                let want = all.len().checked_sub(keys).map(|at| all[at].to_vec());
                assert_eq!(end, want, "seed {seed}");
                rose += usize::from(o.w.order.is_none() && !got.is_empty());
                fell += usize::from(o.w.order.is_some() && !got.is_empty());
            }
        }
        let mut last = BTreeMap::new();
        all.iter().for_each(|(k, v)| _ = last.insert(k, v));
        let writes = o.w.into_writes();
        let writes = writes.iter().map(|(k, v)| (k.to_vec(), v.as_deref()));
        assert!(writes.eq(last.into_iter().map(|(k, v)| (k.clone(), v.as_deref()))));
    }
    assert!(rose > 1_000 && fell > 1_000, "{rose} and {fell}");
}
