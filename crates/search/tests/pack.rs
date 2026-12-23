//! Packs: what goes in comes out, and nothing else does.

mod common;

use common::{Files, TestKeys, borrowed, bytes, read};
use proptest::prelude::*;
use pscale_blob::{Blob, BlobSettings, MemStore, Op, VirtualTime, block_on};
use pscale_search::pack::{ALIGN, BLOCK, MAX_FILES, MAX_NAME, MAX_PACK, OVERHEAD, Opener, Placed};
use std::sync::Arc;

use pscale_search::{Error, Pack, PackRef, PackWriter, Region};

const NAME: PackRef = PackRef { bucket: 7, id: 99 };

fn build(segments: &[(u64, Files)], keys: &TestKeys) -> (Pack, Vec<Placed>) {
    let mut w = PackWriter::new(NAME, keys, Vec::new());
    let placed = segments
        .iter()
        .map(|(db, f)| w.add(*db, &borrowed(f)).unwrap());
    let placed = placed.collect();
    (w.finish().unwrap(), placed)
}

/// Sizes around the edges of blocks and of alignment, and a few of several blocks.
fn size() -> impl Strategy<Value = usize> {
    prop_oneof![
        0..200usize,
        (0..4usize, 0..130usize).prop_map(|(n, d)| (n * BLOCK + d).saturating_sub(65)),
    ]
}

fn files() -> impl Strategy<Value = Files> {
    prop::collection::btree_map("[_a-z0-9.]{1,12}", (any::<u64>(), size()), 1..6).prop_map(|m| {
        m.into_iter()
            .map(|(n, (s, len))| (n, bytes(s, len)))
            .collect()
    })
}

fn segments(most: usize) -> impl Strategy<Value = Vec<(u64, Files)>> {
    prop::collection::vec((1..6u64, files()), 1..=most)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn every_segment_reads_back(segments in segments(50)) {
        let keys = TestKeys::new();
        let (pack, placed) = build(&segments, &keys);
        let mut end = 0;
        for ((db, files), at) in segments.iter().zip(&placed) {
            at.region.check().unwrap();
            prop_assert_eq!(at.region.offset, end);
            end += at.region.stored();
            prop_assert_eq!(&read(&pack.object, *db, at, &keys).unwrap(), files);
        }
        prop_assert_eq!(end, pack.object.len() as u64);
    }

    /// One changed byte fails the segments that hold it, and a cut the ones it reaches.
    #[test]
    fn damage_is_seen_where_it_is(segments in segments(6), at in any::<prop::sample::Index>(), by in 1..=255u8) {
        let keys = TestKeys::new();
        let (pack, placed) = build(&segments, &keys);
        let at = at.index(pack.object.len());
        let mut changed = pack.object.to_vec();
        changed[at] ^= by;
        for ((db, files), p) in segments.iter().zip(&placed) {
            let held = p.region.offset..p.region.offset + p.region.stored();
            let got = read(&changed, *db, p, &keys);
            if held.contains(&(at as u64)) {
                prop_assert!(matches!(got, Err(Error::Checksum)), "{:?}", got);
            } else {
                prop_assert_eq!(&got.unwrap(), files);
            }
            let cut = read(&pack.object[..at], *db, p, &keys);
            prop_assert_eq!(cut.is_ok(), held.end <= at as u64);
        }
    }
}

/// A table by hand: of its entries only the ones a writer makes are taken.
#[test]
fn a_table_is_not_trusted() {
    let put = |entries: &[(&[u8], u64, u64)], body: usize| {
        let mut plain = vec![0; body];
        for (name, at, len) in entries {
            pscale_sst::codec::put_bytes(&mut plain, name);
            pscale_sst::codec::put_varint(&mut plain, *at);
            pscale_sst::codec::put_varint(&mut plain, *len);
        }
        let region = Region {
            offset: 0,
            len: plain.len() as u64,
            table: (plain.len() - body) as u32,
            paged: 0,
        };
        region.contents(&plain).map(|c| c.files)
    };
    let good = put(&[(b"a", 0, 70), (b"b", 128, 0), (b"c", 128, 64)], 192).unwrap();
    let good: Vec<_> = good.iter().map(|(n, r)| (&**n, r.clone())).collect();
    assert_eq!(good, [("a", 0..70), ("b", 128..128), ("c", 128..192)]);
    for (why, entries, body) in [
        (
            "out of order",
            &[(&b"b"[..], 0, 64), (b"a", 64, 64)][..],
            128,
        ),
        ("twice", &[(b"a", 0, 64), (b"a", 64, 64)], 128),
        ("overlapping", &[(b"a", 0, 70), (b"b", 64, 64)], 128),
        ("a gap before a file", &[(b"a", 64, 64)], 128),
        ("a gap before the table", &[(b"a", 0, 64)], 128),
        ("past the body", &[(b"a", 0, 65)], 64),
        ("far past it", &[(b"a", 0, 64), (b"b", 64, u64::MAX)], 64),
        ("starting past it", &[(b"a", 0, 64), (b"b", 128, 0)], 64),
        ("not a name", &[(b"\xff", 0, 64)], 64),
        ("a name too long", &[(&[b'a'; MAX_NAME + 1], 0, 64)], 64),
    ] {
        let got = put(entries, body);
        assert!(matches!(got, Err(Error::Corrupt(_))), "{why}: {got:?}");
    }
    let names: Vec<String> = (0..=MAX_FILES).map(|i| format!("{i:05}")).collect();
    let many: Vec<_> = names.iter().map(|n| (n.as_bytes(), 0, 0)).collect();
    assert_eq!(put(&many[1..], 0).unwrap().len(), MAX_FILES);
    assert!(put(&many, 0).is_err());
    // With pages after the head: which of them it has copies of, then the files.
    let paged = |pages: &[u64], entries: &[(&[u8], u64, u64)], head: usize, paged: u64| {
        let mut plain = vec![0; head];
        for v in [&[pages.len() as u64], pages].concat() {
            pscale_sst::codec::put_varint(&mut plain, v);
        }
        for (name, at, len) in entries {
            pscale_sst::codec::put_bytes(&mut plain, name);
            pscale_sst::codec::put_varint(&mut plain, *at);
            pscale_sst::codec::put_varint(&mut plain, *len);
        }
        let len = plain.len() as u64;
        let table = (plain.len() - head) as u32;
        let region = Region {
            offset: 0,
            len,
            table,
            paged,
        };
        region.contents(&plain)
    };
    let two = BLOCK as u64 + 70;
    let files = [(&b"a"[..], 0, 70), (b"b", 1, 60), (b"c", 65, two - 64)];
    let head = 128 + 70;
    let good = paged(&[1], &files, head, two).unwrap();
    assert_eq!((good.whole, &good.copies[..]), (128, &[(2, 128..198)][..]));
    let places: Vec<_> = good.files.into_iter().map(|(_, r)| r).collect();
    let b = BLOCK;
    assert_eq!(places, [0..70, b..b + 60, b + 64..2 * b + 70]);
    let short = [files[0], files[1], (b"c", 65, two - 65)];
    for (why, pages, files, head, len) in [
        ("a copy too few", &[][..], files, head, two),
        ("a copy too many", &[0, 1], files, head, two),
        ("a copy twice", &[1, 1], files, head + 70, two),
        ("copies out of order", &[1, 0], files, head + b, two),
        ("a copy of what is not there", &[2], files, head, two),
        ("less than there is", &[1], short, head, two),
        ("more than there is", &[1], files, head - 1, two - 1),
        ("no pages at all", &[], files, 128, 0),
    ] {
        let got = paged(pages, &files, head, len);
        assert!(got.is_err(), "{why}: {got:?}");
    }
    // A mark of a place there is not.
    let table = b"\x01a\x01\0";
    let none = Region {
        offset: 0,
        len: table.len() as u64,
        table: table.len() as u32,
        paged: 0,
    };
    assert!(none.contents(table).is_err());
    // Cut short, or a table longer than the segment.
    let region = Region {
        offset: 0,
        len: 4,
        table: 3,
        paged: 0,
    };
    assert!(region.contents(b"\x01a\0").is_err());
    assert!(region.contents(b"\0\x01a\0").is_err());
    assert!(
        Region { table: 5, ..region }
            .contents(b"\0\x01a\0")
            .is_err()
    );
}

#[test]
fn a_block_belongs_to_one_place() {
    let keys = TestKeys::new();
    let file = |s| vec![("a".to_owned(), bytes(s, 3 * BLOCK))];
    let (pack, at) = build(&[(1, file(1)), (1, file(2)), (2, file(3))], &keys);
    let blocks: Vec<_> = at[0].region.blocks().collect();
    let len = blocks[0].len as usize;
    let swapped = |a: u64, b: u64| {
        let mut o = pack.object.to_vec();
        let (a, b) = (a as usize, b as usize);
        let moved = o[b..b + len].to_vec();
        o[a..a + len].copy_from_slice(&moved);
        o
    };
    let refused = |object: &[u8], db, at: &Placed| {
        let got = read(object, db, at, &keys);
        assert!(matches!(got, Err(Error::Crypto)), "{got:?}");
    };
    // To another block, segment or database.
    refused(&swapped(blocks[0].offset, blocks[1].offset), 1, &at[0]);
    refused(&swapped(blocks[0].offset, at[1].region.offset), 1, &at[0]);
    refused(&swapped(blocks[0].offset, at[2].region.offset), 1, &at[0]);
    let opener = Opener::new(at[0].pack, 1, at[0].key_version, &keys).unwrap();
    let raw = &pack.object[..blocks[0].len as usize];
    for (cut, dst) in [(1, BLOCK), (0, BLOCK - 1), (0, BLOCK + 1)] {
        let got = opener.open(&blocks[0], &mut raw[cut..].to_vec(), &mut vec![0; dst]);
        assert!(matches!(got, Err(Error::Internal(_))), "{got:?}");
    }
    // Under another name, database or key version.
    let other = PackRef { bucket: 7, id: 98 };
    refused(
        &pack.object,
        1,
        &Placed {
            pack: other,
            ..at[0]
        },
    );
    refused(&pack.object, 2, &at[0]);
    refused(
        &pack.object,
        1,
        &Placed {
            key_version: 2,
            ..at[0]
        },
    );
}

#[test]
fn nothing_is_in_clear() {
    let keys = TestKeys::new();
    let secret = b"a word nobody may read".repeat(9_000);
    let (pack, _) = build(&[(1, vec![("visible.tim".into(), secret)])], &keys);
    for clear in [&b"nobody may"[..], b"visible"] {
        assert!(!pack.object.windows(clear.len()).any(|w| w == clear));
    }
}

#[test]
fn a_refused_segment_leaves_the_pack_as_it_was() {
    let keys = TestKeys::new();
    let good: Files = vec![("a".into(), bytes(1, 70_000)), ("b".into(), Vec::new())];
    let mut w = PackWriter::new(NAME, &keys, Vec::new());
    assert!(w.is_empty());
    let first = w.add(1, &borrowed(&good)).unwrap();
    let len = w.len();
    assert_eq!(len as u64, first.region.stored());
    assert!(!w.is_empty());

    keys.revoke(2);
    assert!(matches!(w.add(2, &borrowed(&good)), Err(Error::Revoked(2))));
    let long = "n".repeat(MAX_NAME + 1);
    assert!(matches!(w.add(1, &[(&long, b"")]), Err(Error::TooLarge(_))));
    assert!(matches!(w.add(1, &[]), Err(Error::Internal(_))));
    for names in [["b", "a"], ["a", "a"]] {
        let files = names.map(|n| (n, &b"x"[..]));
        assert!(matches!(w.add(1, &files), Err(Error::OutOfOrder)));
    }
    let many: Vec<String> = (0..4_097).map(|i| format!("{i:05}")).collect();
    let many: Vec<(&str, &[u8])> = many.iter().map(|n| (&**n, &b""[..])).collect();
    assert!(matches!(w.add(1, &many), Err(Error::TooLarge(_))));
    assert_eq!(w.len(), len);

    // More than one PUT may carry, refused before any of it is copied.
    let big = vec![0; 2 << 20];
    let huge: Vec<_> = many[..4_096].iter().map(|(n, _)| (*n, &big[..])).collect();
    assert!(matches!(w.add(1, &huge), Err(Error::TooLarge(_))));
    assert_eq!(w.len(), len);

    w.add(1, &[(&long[1..], b"")]).unwrap();
    let full = w.add(1, &many[..4_096]).unwrap();
    let last = w.add(3, &borrowed(&good)).unwrap();
    let pack = w.finish().unwrap();
    assert_eq!(read(&pack.object, 1, &first, &keys).unwrap(), good);
    assert_eq!(read(&pack.object, 1, &full, &keys).unwrap().len(), 4_096);
    assert_eq!(read(&pack.object, 3, &last, &keys).unwrap(), good);
    keys.revoke(3);
    let got = read(&pack.object, 3, &last, &keys);
    assert!(matches!(got, Err(Error::Revoked(3))));
}

#[test]
fn files_start_where_a_reader_wants_them_and_an_estimate_holds() {
    let keys = TestKeys::new();
    let files: Files = (0..9)
        .map(|i| (format!("f{i}"), bytes(i, 7_000 * i as usize + 1)))
        .collect();
    let mut w = PackWriter::new(NAME, &keys, Vec::new());
    let at = w.add(1, &borrowed(&files)).unwrap();
    let sizes = || files.iter().map(|f| (&*f.0, f.1.len() as u64));
    let estimate = PackWriter::estimate(sizes());
    assert!(w.len() as u64 <= estimate);
    assert!(w.len() as u64 + 400 >= estimate);
    let large = vec![0; 160 * BLOCK];
    let mut one = PackWriter::new(NAME, &keys, Vec::new());
    one.add(1, &[("a", &large)]).unwrap();
    let of_large = PackWriter::estimate([("a", large.len() as u64)]);
    let spare = of_large.checked_sub(one.len() as u64);
    assert!(spare.is_some_and(|s| s < 2 * OVERHEAD as u64), "{spare:?}");

    // With that capacity nothing moves, and the memory serves the next pack.
    let mut again = PackWriter::new(NAME, &keys, Vec::with_capacity(2 * estimate as usize));
    again.add(1, &borrowed(&files)).unwrap();
    again.add(1, &borrowed(&files)).unwrap();
    let again = again.finish().unwrap();
    let (at_first, held) = (again.object.as_ptr(), again.object.clone());
    assert!(again.clone().into_buffer().is_none());
    drop(held);
    let buffer = again.into_buffer().unwrap();
    assert_eq!(
        (buffer.as_ptr(), buffer.capacity() as u64 >= 2 * estimate),
        (at_first, true)
    );
    let mut next = PackWriter::new(NAME, &keys, buffer);
    assert!(next.is_empty());
    assert_eq!(next.add(1, &borrowed(&files)).unwrap(), at);

    let mut plain = vec![0u8; at.region.len as usize];
    let pack = w.finish().unwrap();
    let opener = Opener::new(at.pack, 1, at.key_version, &keys).unwrap();
    for b in at.region.blocks() {
        let mut raw = pack.object[b.offset as usize..][..b.len as usize].to_vec();
        let dst = &mut plain[b.at as usize..][..b.plain()];
        let short = opener.open(&b, &mut raw.clone(), &mut []);
        assert!(matches!(short, Err(Error::Internal(_))));
        opener.open(&b, &mut raw, dst).unwrap();
    }
    for (_, r) in at.region.contents(&plain).map(|c| c.files).unwrap() {
        assert_eq!(r.start % ALIGN, 0);
    }
    assert!(at.region.contents(&plain[1..]).is_err());
}

#[test]
fn a_region_no_writer_makes_is_refused() {
    let good = Region {
        offset: 0,
        len: 10,
        table: 10,
        paged: 0,
    };
    good.check().unwrap();
    let most = Region {
        offset: MAX_PACK - 1,
        len: MAX_PACK,
        table: 1,
        paged: 0,
    };
    most.check().unwrap();
    for bad in [
        Region {
            offset: MAX_PACK,
            ..most
        },
        Region {
            len: MAX_PACK + 1,
            ..most
        },
        Region { table: 0, ..good },
        Region {
            paged: MAX_PACK + 1,
            ..good
        },
        Region { table: 11, ..good },
        Region {
            len: u64::MAX,
            ..good
        },
        Region {
            offset: u64::MAX,
            ..good
        },
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
}

/// A name depends on all of its parts, on the domain, and stays as it is.
#[test]
fn names_do_not_meet() {
    let name = |base, term, n| PackRef::new(7, base, term, n);
    let first = name(1, 2, 3);
    for other in [name(2, 2, 3), name(1, 3, 3), name(1, 2, 4)] {
        assert_ne!(first.id, other.id);
    }
    assert_eq!(first, name(1, 2, 3));
    let key = first.key().to_string();
    assert_eq!(
        key,
        format!("{:02x}/search/7/{:032x}", first.id >> 120, first.id)
    );
}

/// A pack written once stays readable: this one was written when the format was made.
#[test]
fn an_old_pack_reads() {
    let keys = TestKeys::new();
    let files: Files = vec![
        ("a.doc".into(), b"twelve bytes".to_vec()),
        ("b".into(), vec![7]),
    ];
    let hex = |b: &[u8]| -> String { b.iter().map(|b| format!("{b:02x}")).collect() };
    let (pack, at) = build(&[(1, files.clone())], &keys);
    let golden = include_str!("golden/pack.hex").trim();
    assert_eq!(hex(&pack.object), golden);
    let byte = |i: usize| u8::from_str_radix(&golden[i..i + 2], 16).unwrap();
    let object: Vec<u8> = (0..golden.len()).step_by(2).map(byte).collect();
    let region = Region {
        offset: 0,
        len: 140,
        table: 12,
        paged: 0,
    };
    assert_eq!(at[0].region, region);
    assert_eq!(
        read(&object, 1, &Placed { region, ..at[0] }, &keys).unwrap(),
        files
    );
}

/// AC-3: however many indexes a fold seals, one PUT; a merge one; an empty fold none.
#[test]
fn a_fold_is_one_put() {
    let keys = TestKeys::new();
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    let blob = Blob::new(
        Arc::new(store),
        Arc::new(time.clone()),
        BlobSettings::default(),
        9,
    );
    let files: Files = vec![("a".into(), bytes(1, 900))];
    let mut puts = 0;
    for (n, count) in [(0, 0), (1, 1), (2, 10), (3, 1_000), (4, 1)] {
        let name = PackRef::new(7, 1, 1, n);
        let mut w = PackWriter::new(name, &keys, Vec::new());
        for db in 0..count {
            w.add(db, &borrowed(&files)).unwrap();
        }
        let Some(pack) = w.finish() else {
            assert_eq!(count, 0);
            continue;
        };
        puts += 1;
        block_on(&time, pack.put(&blob)).unwrap();
        let meter = blob.meter();
        assert_eq!(meter.count(Op::Put), puts);
        assert_eq!(meter.requests.iter().sum::<u64>(), puts, "no other request");
        // The same again, as after a lost answer, is no error.
        block_on(&time, pack.put(&blob)).unwrap();
        puts += 1;
    }
    assert_eq!(puts, 8);
}
