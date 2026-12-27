//! Sections and their pages.

use super::*;

pub(super) fn section() -> DbSection {
    let h = |o| Handle { offset: o, len: 10 };
    DbSection {
        entries: 7,
        sum: Sum::from_u64(70),
        min_key: b"a".to_vec(),
        max_key: b"z".to_vec(),
        index: vec![
            IndexPart {
                last_key: b"f".to_vec(),
                last_ts: 3,
                handle: h(100),
            },
            IndexPart {
                last_key: b"z".to_vec(),
                last_ts: 1,
                handle: h(110),
            },
        ],
        filters: vec![
            FilterPart {
                first_key: b"a".to_vec(),
                last_key: b"k".to_vec(),
                handle: h(120),
            },
            FilterPart {
                first_key: b"m".to_vec(),
                last_key: b"z".to_vec(),
                handle: h(130),
            },
        ],
        tombstones: vec![
            RangeTombstone {
                start: b"b".to_vec(),
                end: b"d".to_vec(),
                ts: 4,
            },
            RangeTombstone {
                start: b"c".to_vec(),
                end: b"e".to_vec(),
                ts: 6,
            },
        ],
    }
}

#[test]
fn a_page_answers_as_its_section() {
    let s = section();
    let mut plain = Vec::new();
    s.encode(&mut plain);
    let page = page(plain, 100, 140).unwrap();
    let v = SectionView::parse(&page).unwrap();
    assert_eq!(v.to_section().unwrap(), s);
    assert_eq!((v.entries(), v.sum().unwrap()), (7, s.sum));
    v.check().unwrap();
    assert_eq!(v.key_range().unwrap(), (&b"a"[..], &b"z"[..]));
    assert_eq!((v.index_len(), v.filter_len()), (2, 2));
    assert_eq!(v.find_index(b"a", 9).unwrap(), Some(0));
    assert_eq!(v.find_index(b"f", 2).unwrap(), Some(1));
    assert_eq!(v.find_index(b"zz", 9).unwrap(), None);
    assert_eq!(v.find_filter(b"c").unwrap().map(|h| h.offset), Some(120));
    assert_eq!(v.find_filter(b"l").unwrap(), None);
    assert_eq!(v.find_filter(b"q").unwrap().map(|h| h.offset), Some(130));
    assert_eq!(v.find_filter(b"zz").unwrap(), None);
    assert_eq!(v.newest_tombstone(b"c", 9).unwrap(), Some(6));
    assert_eq!(v.newest_tombstone(b"c", 5).unwrap(), Some(4));
    assert_eq!(v.newest_tombstone(b"d", 5).unwrap(), None);
    assert_eq!(v.newest_tombstone(b"a", 9).unwrap(), None);
    assert_eq!(
        v.tombstones_meeting(&KeyRange::new(b"d", b"q"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn damaged_pages_and_sections_are_refused() {
    let mut plain = Vec::new();
    section().encode(&mut plain);
    assert!(page(plain.clone(), 100, 125).is_err(), "a handle past hi");
    let mut long = plain.clone();
    long.push(0);
    assert!(page(long, 100, 140).is_err());
    let good = page(plain, 100, 140).unwrap();
    assert!(SectionView::parse(&good[..good.len() - 1]).is_err());
    assert!(SectionView::parse(&good[..3]).is_err());
    let mut lie = good.clone();
    let n = lie.len();
    lie[n - 4] = 200;
    assert!(SectionView::parse(&lie).is_err());
}

#[test]
fn a_table_of_the_wrong_size_is_refused_and_partitions_are_listed() {
    let mut plain = Vec::new();
    section().encode(&mut plain);
    let n = plain.len();
    let extra = table_len(&plain, 100, 140).unwrap();
    for size in [n + extra - 1, n + extra + 1, n + 3] {
        let mut p = plain.clone();
        p.resize(size, 0);
        assert!(write_table(&mut p, n, 100, 140).is_err(), "{size}");
    }
    assert!(write_table(&mut plain.clone(), n + 1, 100, 140).is_err());
    let mut got = Vec::new();
    partitions(&plain, 100, 140, &mut |h, f| got.push((h.offset, f))).unwrap();
    assert_eq!(got, [(100, false), (110, false), (120, true), (130, true)]);
}

#[test]
fn sections_round_trip_and_bound_their_handles() {
    let s = DbSection {
        entries: 3,
        sum: Sum::from_u64(30),
        min_key: b"a".to_vec(),
        max_key: b"z".to_vec(),
        index: vec![IndexPart {
            last_key: b"z".to_vec(),
            last_ts: 3,
            handle: Handle {
                offset: 516,
                len: 40,
            },
        }],
        filters: vec![FilterPart {
            first_key: b"a".to_vec(),
            last_key: b"z".to_vec(),
            handle: Handle {
                offset: 556,
                len: 80,
            },
        }],
        tombstones: vec![RangeTombstone {
            start: b"c".to_vec(),
            end: b"d".to_vec(),
            ts: 7,
        }],
    };
    let mut out = Vec::new();
    s.encode(&mut out);
    assert_eq!(DbSection::decode(&out, 516, 636).unwrap(), s);
    assert!(s.has_entries());
    assert!(DbSection::decode(&out, 520, 636).is_err());
    assert!(DbSection::decode(&out, 516, 600).is_err());
    for cut in 0..out.len() {
        assert!(
            DbSection::decode(&out[..cut], 516, 636).is_err(),
            "cut at {cut}"
        );
    }
    let mut long = out.clone();
    long.push(0);
    assert!(DbSection::decode(&long, 516, 636).is_err());
}
