use super::*;

fn meta(k: &str, ts: u64) -> BlockMeta {
    let mut z = Zone::new(1);
    z.observe(Some(b"v"));
    BlockMeta {
        last_key: k.as_bytes().to_vec(),
        last_ts: ts,
        handle: Handle {
            offset: 16,
            len: 100,
        },
        size: 200,
        entries: 3,
        min_ts: 1,
        max_ts: ts,
        flags: FLAG_CONTINUES,
        zones: vec![z],
    }
}

#[test]
fn partitions_round_trip_and_find_fences() {
    let blocks = vec![meta("b", 5), meta("b", 2), meta("d", 9)];
    let mut out = Vec::new();
    encode_partition(&blocks, &mut out);
    let back = decode_partition(&out, 16, 116).unwrap();
    assert_eq!(back, blocks);
    assert!(back[0].continues());
    let view = PartitionView::parse(&out).unwrap();
    assert_eq!((view.len(), view.is_empty()), (3, false));
    assert_eq!(view.find(b"a", 1).unwrap(), Some(0));
    assert_eq!(view.find(b"b", 9).unwrap(), Some(0));
    assert_eq!(
        view.find(b"b", 4).unwrap(),
        Some(1),
        "a version straddling the edge"
    );
    assert_eq!(view.find(b"b", 1).unwrap(), Some(2));
    assert_eq!(view.find(b"e", 1).unwrap(), None);
    assert_eq!(
        view.handle(2, 16, 116).unwrap(),
        Handle {
            offset: 16,
            len: 100
        }
    );
    fn f(b: &BlockMeta) -> (&[u8], u64) {
        (b.last_key.as_slice(), b.last_ts)
    }
    assert_eq!(find_fence(&back, b"b", 4, f), Some(1));
    assert_eq!(find_fence(&back, b"e", 1, f), None);
    assert_eq!(Handle { offset: 4, len: 6 }.end(), 10);
    let mut empty = Vec::new();
    encode_partition(&[], &mut empty);
    assert!(PartitionView::parse(&empty).unwrap().is_empty());
}

#[test]
fn bad_partitions_and_handles_are_refused() {
    let mut out = Vec::new();
    encode_partition(&[meta("d", 1), meta("b", 1)], &mut out);
    assert!(decode_partition(&out, 0, u64::MAX).is_err());
    let mut out = Vec::new();
    encode_partition(&[meta("b", 1)], &mut out);
    assert!(
        decode_partition(&out, 17, u64::MAX).is_err(),
        "a block before the data"
    );
    assert!(
        decode_partition(&out, 0, 115).is_err(),
        "a block past the data"
    );
    out.push(0);
    assert!(PartitionView::parse(&out).is_err());
    let mut m = meta("b", 1);
    m.flags = 4;
    let mut out = Vec::new();
    encode_partition(&[m], &mut out);
    assert!(decode_partition(&out, 0, u64::MAX).is_err());
    let mut m = meta("b", 1);
    m.size = MAX_BLOCK as u32 + 1;
    let mut out = Vec::new();
    encode_partition(&[m], &mut out);
    assert!(decode_partition(&out, 0, u64::MAX).is_err());
    // A lookup checks the offsets it follows: one into the count, one past the entries.
    for bad in [0u32, 1 << 20] {
        let mut out = Vec::new();
        encode_partition(&[meta("b", 1)], &mut out);
        let at = out.len() - 4;
        out[at..].copy_from_slice(&bad.to_le_bytes());
        let view = PartitionView::open(&out).unwrap();
        assert!(view.fence(0).is_err());
        assert!(view.handle(0, 0, u64::MAX).is_err());
        assert!(view.meta(0, 0, u64::MAX).is_err());
    }
    // A huge count in a small buffer is refused before anything is reserved.
    let mut huge = Vec::new();
    put_varint(&mut huge, 1 << 40);
    huge.extend_from_slice(&[0; 64]);
    assert!(PartitionView::parse(&huge).is_err());
    let wrap = Handle {
        offset: u64::MAX - 5,
        len: 100,
    };
    assert!(wrap.within(0, u64::MAX).is_err());
    assert_eq!(wrap.end(), u64::MAX);
    assert!(Handle { offset: 20, len: 0 }.within(0, 100).is_err());
}
/// The smallest entry there is, whose length every bound on offsets counts with.
fn smallest() -> BlockMeta {
    BlockMeta {
        zones: Vec::new(),
        ..meta("", 5)
    }
}

#[test]
fn an_offset_moved_by_one_byte_is_refused() {
    let mut good = Vec::new();
    encode_partition(&[smallest(), smallest(), smallest()], &mut good);
    assert_eq!(good.len(), 1 + 1 + 1 + 3 * (MIN_ENTRY + 4));
    let view = PartitionView::parse(&good).unwrap();
    assert!((0..3).all(|i| view.fence(i).unwrap() == (&b""[..], 5)));
    for (i, by) in [(0, 1), (1, -1), (2, -1), (2, 1)] {
        let mut bad = good.clone();
        let at = good.len() - 4 * (3 - i);
        let o = u32::from_le_bytes(bad[at..at + 4].try_into().unwrap());
        bad[at..at + 4].copy_from_slice(&o.checked_add_signed(by).unwrap().to_le_bytes());
        assert!(PartitionView::parse(&bad).is_err(), "offset {i} by {by}");
    }
    // The first entry may begin nowhere but behind the count, the last must fit.
    let mut one = Vec::new();
    encode_partition(&[smallest()], &mut one);
    let head = 1u32 + 1 + 1;
    for (o, whole) in [(head - 1, false), (head, true), (head + 1, false)] {
        let at = one.len() - 4;
        one[at..].copy_from_slice(&o.to_le_bytes());
        assert_eq!(PartitionView::parse(&one).is_ok(), whole);
        assert_eq!(PartitionView::open(&one).unwrap().fence(0).is_ok(), whole);
    }
}

#[test]
fn an_entry_at_its_bounds_is_read_and_one_past_them_refused() {
    let zones = |n| (0..n).map(|_| Zone::new(1)).collect();
    let largest = |zones, size| BlockMeta {
        zones,
        size,
        ..meta("b", 1)
    };
    const SIZE: u32 = MAX_BLOCK as u32;
    for (m, fits) in [
        (largest(zones(MAX_ZONE_COLUMNS), SIZE), true),
        (largest(zones(MAX_ZONE_COLUMNS + 1), SIZE), false),
        (largest(zones(0), SIZE + 1), false),
    ] {
        let mut out = Vec::new();
        encode_partition(std::slice::from_ref(&m), &mut out);
        assert_eq!(
            decode_partition(&out, 0, u64::MAX).ok(),
            fits.then(|| vec![m])
        );
    }
}

/// Every fence and its neighbours found as by a search over the decoded entries, where heads
/// are equal too: versions of a key, and keys told apart behind their heads.
#[test]
fn heads_find_what_a_search_over_fences_does() {
    fn f(b: &BlockMeta) -> (&[u8], u64) {
        (b.last_key.as_slice(), b.last_ts)
    }
    for common in ["", "ab", "12345678901"] {
        let mut blocks = Vec::new();
        for tail in [
            "",
            "\0",
            "a",
            "b",
            "bbbbbbbb",
            "bbbbbbbb\0",
            "bbbbbbbbc",
            "c",
        ] {
            for ts in [9, 5, 2] {
                blocks.push(meta(&format!("{common}{tail}"), ts));
            }
        }
        blocks.push(BlockMeta {
            last_key: [common.as_bytes(), &[0xFF; 9]].concat(),
            ..meta("", 7)
        });
        let mut out = Vec::new();
        encode_partition(&blocks, &mut out);
        let view = PartitionView::parse(&out).unwrap();
        assert_eq!(view.prefix, common.as_bytes());
        let mut keys: Vec<Vec<u8>> = blocks.iter().map(|b| b.last_key.clone()).collect();
        keys.extend(keys.clone().into_iter().map(|k| [&k[..], b"\0"].concat()));
        keys.extend(["", "1", "0", "zz", "12345678901bbbbbbbbb"].map(|k| k.into()));
        keys.extend([[0xFF; 8].to_vec(), [0xFF; 30].to_vec()]);
        for k in &keys {
            for ts in 1..=10 {
                let want = find_fence(&blocks, k, ts, f);
                assert_eq!(view.find(k, ts).unwrap(), want, "{k:?} at {ts}");
            }
        }
    }
}

#[test]
fn a_partition_is_the_same_wherever_it_is_put() {
    let blocks = [meta("b", 5), meta("c", 5)];
    let (mut alone, mut behind) = (Vec::new(), vec![9; 5]);
    encode_partition(&blocks, &mut alone);
    encode_partition(&blocks, &mut behind);
    assert_eq!(behind[5..], alone);
    // One that says its fences begin with "b", and has none.
    let none = PartitionView::parse(b"\0\x01b\0").unwrap();
    assert!([&b"a"[..], b"b", b"c"].map(|k| none.find(k, 1).unwrap()) == [None; 3]);
}

#[test]
fn heads_of_a_damaged_partition_are_refused() {
    let mut good = Vec::new();
    encode_partition(&[meta("b", 5), meta("c", 5)], &mut good);
    let stored = good.len();
    assert_eq!(room(&good), 2 * HEAD);
    let refused = |at: usize, byte: u8, room: usize| {
        let mut bad = good.clone();
        bad[at] = byte;
        bad.resize(stored + room, 0);
        fill(&mut bad, stored).is_err()
    };
    let made = 1 + 1;
    assert!(!refused(made, 0, 2 * HEAD));
    assert!(refused(made, 0, 2 * HEAD - 1) && refused(made, 0, 2 * HEAD + 1));
    assert!(refused(made, 2, 2 * HEAD) && refused(made, MADE, 2 * HEAD));
    // An entry said to begin before the entries, or behind them.
    assert!(refused(stored - 4, 0, 2 * HEAD) && refused(stored - 3, 0xFF, 2 * HEAD));
    assert!(fill(&mut good.clone(), stored + 1).is_err());
    assert_eq!(room(b"\x09"), 0);
}
