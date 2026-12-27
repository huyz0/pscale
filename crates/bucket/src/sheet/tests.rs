use std::ops::Bound::{Excluded, Included, Unbounded};

use pscale_sim::Entropy;

use super::*;

fn sheet(keys: &[Vec<u8>]) -> Sheet {
    let mut w = SheetWriter::default();
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(w.push(k, format!("v{i}").as_bytes()), Added::Yes);
    }
    w.take().unwrap()
}

/// Keys of few letters, so that many share their heads, and what a sorted list of them answers.
#[test]
fn it_answers_as_a_sorted_list() {
    let mut equal_heads = 0;
    for seed in 0..400 {
        let mut r = Entropy::new(seed);
        let start = vec![b'p'; r.below(4) as usize];
        let (len, letters) = (1 + r.below(14), 1 + r.below(4));
        let mut key = || {
            let mut k = start.clone();
            k.extend((0..r.below(len)).map(|_| r.below(letters) as u8));
            k
        };
        let mut keys: Vec<_> = (0..1 + seed * 2).map(|_| key()).collect();
        let asked: Vec<_> = (0..200).map(|_| key()).chain(keys.clone()).collect();
        keys.sort();
        keys.dedup();
        let s = sheet(&keys);
        assert_eq!((s.first(), s.last()), (&*keys[0], &**keys.last().unwrap()));
        assert_eq!(s.len(), keys.len());
        equal_heads += s.heads.windows(2).filter(|w| w[0] == w[1]).count();
        let others = [&b""[..], b"o", b"p", b"q", b"pppppppp"].map(<[u8]>::to_vec);
        for k in asked.iter().chain(&others) {
            assert_eq!(s.search(k), keys.binary_search(k), "{seed}: {k:?}");
        }
        for w in asked.windows(2) {
            let (a, b) = (&*w[0], &*w[1]);
            for (from, to) in [
                (Included(a), Excluded(b)),
                (Excluded(a), Included(b)),
                (Unbounded, Excluded(b)),
                (Included(a), Unbounded),
            ] {
                let (i, j) = s.within(from, to);
                let is_in = |k: &&Vec<u8>| {
                    std::ops::RangeBounds::<[u8]>::contains(&(from, to), k.as_slice())
                };
                let want: Vec<_> = keys.iter().filter(is_in).collect();
                let got: Vec<_> = s.rows(i, j).map(|r| r.0.to_vec()).collect();
                assert!(got.iter().eq(want), "{seed}: {from:?} {to:?}");
            }
        }
        let n = r.below(keys.len() as u64 + 2) as usize;
        let cut = s.cut(n);
        assert_eq!(cut.is_none(), n == 0);
        if let Some(cut) = cut {
            let n = n.min(keys.len());
            assert!(cut.rows(0, n).eq(s.rows(0, n)) && cut.len() == n);
            assert!((0..n).all(|i| cut.search(&keys[i]) == Ok(i)));
        }
    }
    assert!(equal_heads > 5_000, "{equal_heads}");
}

#[test]
fn it_takes_rows_in_rising_order_until_it_is_full() {
    let mut w = SheetWriter::default();
    assert!(w.is_empty() && w.take().is_none());
    assert_eq!(w.push(b"b", b"1"), Added::Yes);
    assert_eq!(w.push(b"b", b"2"), Added::NotAbove);
    assert_eq!(w.push(b"a", b"2"), Added::NotAbove);
    let left = SHEET_BYTES - 2 * 8 - 3;
    assert_eq!(w.push(b"c", &vec![0; left + 1]), Added::Full);
    assert_eq!(w.push(b"c", &vec![0; left]), Added::Yes);
    assert_eq!(w.push(b"d", b""), Added::Full);
    let s = w.take().unwrap();
    assert_eq!((s.len(), s.longest()), (2, (1, left)));
    assert_eq!(
        (s.bytes().len(), s.content()),
        (SHEET_BYTES, SHEET_BYTES - 16)
    );
    // The first one always goes in.
    assert_eq!(w.push(b"a", &vec![7; 2 * SHEET_BYTES]), Added::Yes);
    assert_eq!(w.len(), 1);
    assert_eq!(w.push(b"b", b""), Added::Full);
    assert_eq!(
        w.take().unwrap().row(0),
        (&b"a"[..], &vec![7; 2 * SHEET_BYTES][..])
    );
}

#[test]
fn its_size_is_the_memory_that_it_takes() {
    let keys: Vec<_> = (0..1_000u32).map(|i| i.to_be_bytes().to_vec()).collect();
    let s = sheet(&keys);
    // A part of what a full one takes is given back.
    assert_eq!(s.bytes.capacity(), s.bytes.len());
    let beside = s.size() - s.content();
    assert!((20_000..26_000).contains(&beside), "{beside}");
    assert_eq!(s.bytes()[..13], [0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 2, b'v']);
}

/// A write as a commit record has it.
fn write(to: &mut Vec<u8>, key: &[u8], value: Option<&[u8]>) {
    to.extend_from_slice(&(key.len() as u32).to_be_bytes());
    to.extend_from_slice(key);
    let len = value.map_or(u32::MAX, |v| v.len() as u32);
    to.extend_from_slice(&len.to_be_bytes());
    to.extend_from_slice(value.unwrap_or_default());
}

/// A record cut up into sheets and single writes is all its writes, in their order.
#[test]
fn a_record_is_cut_where_a_sheet_would_end() {
    let (mut sheets, mut full) = (0, 0);
    for seed in 0..300 {
        let mut r = Entropy::new(seed);
        let (size, breaks) = ([8, 900, 40_000][r.below(3) as usize], 2 + r.below(400));
        let (mut key, mut writes) = (0u64, Vec::new());
        for _ in 0..r.below(900) {
            let breaks = if r.below(breaks) == 0 { r.below(4) } else { 4 };
            key = match breaks {
                0 => r.below(1_000),
                1 => key,
                _ => key + 1 + r.below(3),
            };
            let large = if breaks == 2 { 300_000 } else { r.below(size) };
            let value = (breaks != 3).then(|| vec![key as u8; large as usize]);
            writes.push((key.to_be_bytes(), value));
        }
        let mut bytes = Vec::new();
        for (k, v) in &writes {
            write(&mut bytes, k, v.as_deref());
        }
        let (mut rest, mut done) = (&bytes[..], 0);
        while done < writes.len() {
            // Up to where the next sheet has to end.
            let follows = |i: usize| {
                let (k, v) = &writes[i];
                v.is_some() && (i == done || *k > writes[i - 1].0)
            };
            let run = (done..writes.len()).take_while(|i| follows(*i));
            let mut held = 0;
            let run = run.take_while(|i| {
                held += 16 + writes[*i].1.as_ref().unwrap().len();
                *i == done || held <= SHEET_BYTES
            });
            let run = run.count();
            match Sheet::of_record(rest, writes.len() - done) {
                Ok((s, behind)) => {
                    assert_eq!(s.len(), run, "{seed}");
                    let size = rest.len() - behind.len();
                    assert_eq!(s.bytes(), &rest[..size]);
                    let mut w = SheetWriter::default();
                    for (k, v) in &writes[done..done + run] {
                        assert_eq!(w.push(k, v.as_ref().unwrap()), Added::Yes);
                    }
                    assert_eq!(s, w.take().unwrap(), "{seed}");
                    (rest, sheets) = (behind, sheets + 1);
                    full += usize::from(held > SHEET_BYTES);
                    done += run;
                }
                Err(n) => {
                    assert_eq!(n, run.max(1), "{seed}");
                    assert!(run < SHEET_ROWS, "{seed}");
                    let of = &writes[done..done + n];
                    let size = |v: &Option<Vec<u8>>| 16 + v.as_ref().map_or(0, Vec::len);
                    rest = &rest[of.iter().map(|w| size(&w.1)).sum::<usize>()..];
                    done += n;
                }
            }
        }
        assert!(rest.is_empty(), "{seed}");
    }
    assert!(sheets > 300 && full > 50, "{sheets} {full}");
}
