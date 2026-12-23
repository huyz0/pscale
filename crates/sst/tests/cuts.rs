//! Where a scan of a file may be cut, and how much of the file it reads.

mod common;

use common::*;
use futures_util::FutureExt;
use pscale_sst::codec::Codec;
use pscale_sst::{KeyRange, Kind, Sst, SstMeta, WriterOptions};

/// `n` rows of a database, each a block of its own, between two of other databases.
fn file(n: u32) -> (SstMeta, bytes::Bytes) {
    let row = |db, i| (at(db, i), 1, Kind::Put, vec![i as u8; 300]);
    let mut rows = vec![row(DB - 1, 0)];
    rows.extend((0..n).map(|i| row(DB, i)));
    rows.push(row(DB + 1, 0));
    let opts = WriterOptions {
        index_partition: 1024,
        ..small_opts(Codec::None)
    };
    build(&rows, &[], opts)
}

fn at(db: u64, i: u32) -> Vec<u8> {
    key(db, &i.to_be_bytes())
}

#[test]
fn a_file_is_cut_at_blocks_and_then_at_partitions() {
    // One read holds all of the small one's index.
    for n in [100, 3_000] {
        let (m, bytes) = file(n);
        let (src, sst) = (object(&bytes), Sst::new(&m, keys()));
        assert_eq!(m.row(DB).unwrap().is_small(), n == 100);
        let last: Vec<_> = section_of(&m, &bytes, keys(), DB).index;
        let last: Vec<Vec<u8>> = last.into_iter().map(|p| p.last_key).collect();
        assert!(last.len() > 4);
        let fences = |from: u32, to: u32, fine| {
            let range = KeyRange::new(&at(DB, from), &at(DB, to));
            let got = sst.fences(&src, &range, 7, fine).now_or_never();
            got.unwrap().unwrap()
        };
        let every = |from: u32, to: u32| (from..to).skip(6).step_by(7).map(|i| at(DB, i));
        for (from, to) in [(0, n), (20, n - 9), (41, 42), (0, 7), (0, 6)] {
            let want: Vec<_> = every(from, to).collect();
            assert_eq!(fences(from, to, usize::MAX), want, "{from}..{to}");
        }
        if n > 100 {
            let got = fences(20, n - 9, 2);
            let first = last.iter().position(|k| *k >= at(DB, 20)).unwrap();
            // Two partitions by blocks, the rest where each ends, the range's last not at all.
            let mut want: Vec<_> = last[first + 2..last.len() - 1].to_vec();
            want.extend(every(20, n).take_while(|k| *k <= last[first + 1]));
            let sorted = |mut v: Vec<Vec<u8>>| {
                v.sort_unstable();
                v
            };
            assert_eq!(sorted(got), sorted(want));
        }
        // Nothing past its last key, nor of a database it does not hold.
        assert!(fences(n, n + 9, 9).is_empty());
        let other = KeyRange::new(&at(DB + 7, 0), &at(DB + 7, 9));
        let got = sst.fences(&src, &other, 7, 9).now_or_never();
        assert!(got.unwrap().unwrap().is_empty());
    }
}

#[test]
fn a_file_weighs_the_partitions_a_range_meets() {
    let (m, bytes) = file(3_000);
    let (src, sst) = (object(&bytes), Sst::new(&m, keys()));
    let row = m.row(DB).unwrap();
    let all = row.data_end - row.data_start;
    assert!(all > 3_000 * 300 && all < m.data_bytes);
    let last = section_of(&m, &bytes, keys(), DB).index;
    let parts = last.len() as u64;
    let weigh = |from: &[u8], to: Option<&[u8]>| {
        let to = to.map(<[u8]>::to_vec);
        let range = KeyRange {
            start: from.to_vec(),
            end: to,
        };
        assert_eq!(sst.holds(&range), all);
        sst.weigh(&src, &range).now_or_never().unwrap().unwrap()
    };
    let (none, end) = (at(DB, 0), at(DB + 1, 0));
    assert_eq!(weigh(&none, None), all);
    assert_eq!(weigh(&none, Some(&end)), all);
    // The range ends within the sixth partition; begins within the third; both.
    let (third, sixth) = (&last[2].last_key, &last[5].last_key);
    let halves = |n: u64| all * n / (2 * parts);
    assert_eq!(weigh(&none, Some(sixth)), halves(11));
    assert_eq!(
        weigh(third, None),
        all * (2 * (parts - 2) - 1) / (2 * parts)
    );
    assert_eq!(weigh(third, Some(sixth)), halves(6));
    assert_eq!(weigh(third, Some(third)), halves(1));
    assert_eq!(weigh(&none, Some(&none)), halves(1));
    assert_eq!(weigh(&at(DB, 9_999), None), 0);
    let other = KeyRange::new(&at(DB + 7, 0), &at(DB + 7, 9));
    assert_eq!(sst.holds(&other), 0);
    assert_eq!(sst.weigh(&src, &other).now_or_never().unwrap().unwrap(), 0);
}
