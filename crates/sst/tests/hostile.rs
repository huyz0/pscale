//! Bytes crafted to pass every CRC but lie about lengths, offsets and counts: the reader must
//! refuse them, never panic or reserve memory they do not justify. And the writer refuses what
//! its reader would refuse (AC-38).

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::{Codec, put_varint};
use pscale_sst::crypt::{Place, SectionKind, seal_section};
use pscale_sst::entry::MAX_KEY;
use pscale_sst::index::Handle;
use pscale_sst::manifest::SstSet;
use pscale_sst::meta::{self, DbSection, FOOTER_LEN, SstMeta};
use pscale_sst::read::MemObject;
use pscale_sst::reader;
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::zone::NoZones;
use pscale_sst::{
    EntryRef, Error, KeyRange, Keyring, Kind, RangeTombstone, Sst, SstWriter, Uncached,
    WriterOptions,
};

/// An object of `len` bytes ending in a footer that names `top` and claims `object_len`.
fn with_footer(len: usize, top: Handle, object_len: u64) -> Uncached<MemObject> {
    let mut v = vec![0u8; len - FOOTER_LEN];
    v.extend_from_slice(&meta::footer(top, object_len));
    Uncached(MemObject(Bytes::from(v)))
}

#[test]
fn a_footer_whose_handle_wraps_is_refused() {
    let top = Handle {
        offset: u64::MAX - 835,
        len: 1000,
    };
    assert!(pollster::block_on(reader::open(&with_footer(200, top, 200), keys(), SST_ID)).is_err());
    let past = Handle {
        offset: 100,
        len: 1_000_000,
    };
    let obj = with_footer(200, past, 1_000_136);
    assert!(pollster::block_on(reader::open(&obj, keys(), SST_ID)).is_err());
}

/// A real SST of three databases.
fn three() -> (SstMeta, Bytes) {
    let rows: Vec<Row> = (0..1500u32)
        .map(|i| {
            let db = DB + u64::from(i / 500);
            (
                key(db, format!("{i:05}").as_bytes()),
                3,
                Kind::Put,
                vec![1; 40],
            )
        })
        .collect();
    build(&rows, &[], small_opts(Codec::None))
}

/// The directory payload of `m` after `edit`.
fn forged_dir(edit: impl FnOnce(&mut SstMeta)) -> Vec<u8> {
    let (mut m, _) = three();
    edit(&mut m);
    let mut payload = Vec::new();
    m.encode_directory(&mut payload);
    payload
}

#[test]
fn directory_rows_out_of_order_or_bounds_are_refused() {
    type Edit = Box<dyn FnOnce(&mut SstMeta)>;
    let edits: Vec<Edit> = vec![
        Box::new(|m| m.dbs.swap(0, 1)),
        Box::new(|m| m.dbs[1].db_id = m.dbs[0].db_id),
        Box::new(|m| m.dbs[1].data_start = m.dbs[0].data_start),
        Box::new(|m| m.dbs[0].data_end = m.data_bytes + 100),
        Box::new(|m| m.dbs[0].meta_start = 3),
        Box::new(|m| m.dbs[2].meta_len = u32::MAX),
        Box::new(|m| m.dbs[1].section_len = 0),
        Box::new(|m| m.dbs[1].section_len = m.dbs[1].meta_len + 1),
        Box::new(|m| m.data_bytes = m.object_len),
        Box::new(|m| m.db_len = 4),
        Box::new(|m| m.boundary_len = 7),
    ];
    for (i, e) in edits.into_iter().enumerate() {
        let payload = forged_dir(e);
        assert!(
            SstMeta::decode_directory(&payload, [0; 16]).is_err(),
            "edit {i}"
        );
    }
    let good = forged_dir(|_| {});
    assert!(SstMeta::decode_directory(&good, [0; 16]).is_ok());
    // A claimed count far past what the bytes hold is refused before reserving.
    let mut none = three().0;
    none.dbs.clear();
    let mut head = Vec::new();
    none.encode_directory(&mut head);
    let mut lie = head[..head.len() - 1].to_vec();
    put_varint(&mut lie, 1 << 40);
    lie.extend_from_slice(&[0; 64]);
    assert!(matches!(
        SstMeta::decode_directory(&lie, [0; 16]),
        Err(Error::Corrupt(_))
    ));
}

#[test]
fn sections_with_handles_outside_their_region_or_huge_counts_are_refused() {
    let (m, bytes) = three();
    let row = &m.dbs[1];
    let sec = section_of(&m, &bytes, keys(), row.db_id);
    let (lo, hi) = (row.meta_start, row.section().offset);
    for bad in [
        Handle { offset: 3, len: 10 },
        Handle {
            offset: u64::MAX - 1,
            len: 10,
        },
        Handle { offset: lo, len: 0 },
        Handle {
            offset: hi - 1,
            len: 2,
        },
    ] {
        for which in 0..2 {
            let mut s = sec.clone();
            if which == 0 {
                s.index[0].handle = bad;
            } else {
                s.filters[0].handle = bad;
            }
            let mut p = Vec::new();
            s.encode(&mut p);
            assert!(DbSection::decode(&p, lo, hi).is_err(), "{bad:?}");
            assert!(pscale_sst::section::page(p, lo, hi).is_err(), "{bad:?}");
        }
    }
    let mut empty = sec.clone();
    empty.index.clear();
    empty.filters.clear();
    let mut head = Vec::new();
    empty.encode(&mut head);
    let mut lie = head[..head.len() - 3].to_vec(); // three zero counts
    put_varint(&mut lie, 1 << 40);
    lie.extend_from_slice(&[0; 32]);
    assert!(matches!(
        DbSection::decode(&lie, lo, hi),
        Err(Error::Corrupt(_))
    ));
    assert!(pscale_sst::section::page(lie, lo, hi).is_err());
}

#[test]
fn block_handles_outside_the_data_are_refused_by_reads_and_scans() {
    // A directory row that claims less data than its database has: its index partitions then
    // name blocks past the data, which a reader must refuse rather than read.
    let (mut m, bytes) = three();
    m.dbs[1].data_end = m.dbs[1].data_start + 10;
    let obj = mem(&bytes);
    let sst = Sst::new(&m, keys());
    assert!(pollster::block_on(sst.get(&obj, &key(DB + 1, b"00700"), 9)).is_err());
    let planned = pollster::block_on(Scan::plan(&sst, &obj, &ScanSpec::new(KeyRange::all(), 9)));
    assert!(planned.is_err());
    // The other databases still read.
    let got = pollster::block_on(sst.get(&obj, &key(DB, b"00007"), 9)).unwrap();
    assert!(matches!(got, pscale_sst::Lookup::Found { .. }));
}

#[test]
fn a_manifest_entry_with_a_lying_large_section_is_refused() {
    let (m, _) = three();
    let mut enc = Vec::new();
    m.encode(&mut enc);
    assert_eq!(SstMeta::decode(&enc).unwrap(), m);
    // Claim a large section for row 7 of 3.
    let tail = enc.len() - 1;
    let mut lie = enc[..tail].to_vec();
    put_varint(&mut lie, 1);
    put_varint(&mut lie, 7);
    assert!(SstMeta::decode(&lie).is_err());
}

#[test]
fn the_writer_refuses_what_its_reader_would_refuse() {
    let new = |opts| SstWriter::new(Vec::new(), opts, NoZones, SST_ID, keys());
    let big = WriterOptions {
        index_partition: 2 * 1024 * 1024,
        ..WriterOptions::default()
    };
    assert!(new(big).is_err(), "a partition the reader would refuse");
    let big = WriterOptions {
        filter_keys: 2 * 1024 * 1024,
        ..WriterOptions::default()
    };
    assert!(new(big).is_err());
    let short = WriterOptions {
        boundary_len: 7,
        ..WriterOptions::default()
    };
    assert!(
        new(short).is_err(),
        "a boundary shorter than the database id"
    );
    let mut w = new(WriterOptions::default()).unwrap();
    let e = |k: &'static [u8]| EntryRef {
        key: k,
        ts: 1,
        kind: Kind::Put,
        value: b"v",
    };
    assert!(
        matches!(w.add(e(b"1234567")), Err(Error::TooLarge(_))),
        "a key shorter than its database id"
    );
    let long = RangeTombstone {
        start: key(DB, &vec![b'a'; MAX_KEY]),
        end: key(DB, b"b"),
        ts: 1,
    };
    assert!(matches!(w.add_tombstone(long), Err(Error::Corrupt(_))));
    let leaves = RangeTombstone {
        start: key(DB, b"a"),
        end: key(DB + 1, b"b"),
        ts: 1,
    };
    assert!(
        matches!(w.add_tombstone(leaves), Err(Error::TooLarge(_))),
        "a tombstone that leaves its database"
    );
    let to_next = RangeTombstone {
        start: key(DB, b"a"),
        end: (DB + 1).to_be_bytes().to_vec(),
        ts: 1,
    };
    w.add_tombstone(to_next).unwrap();
    let max = RangeTombstone {
        start: key(DB + 2, &vec![b'a'; MAX_KEY - 8]),
        end: key(DB + 2, b"b"),
        ts: 1,
    };
    w.add_tombstone(max).unwrap();
    let (m, out) = w.finish().unwrap();
    let obj = Uncached(MemObject(Bytes::from(out)));
    assert_eq!(
        pollster::block_on(reader::open(&obj, keys(), SST_ID)).unwrap(),
        m
    );
    assert!(
        matches!(
            pollster::block_on(reader::open(&obj, keys(), SST_ID + 1)),
            Err(Error::Corrupt(_))
        ),
        "an object holding another SST"
    );
    let got = pollster::block_on(Sst::new(&m, keys()).get(&obj, &key(DB, b"q"), 5)).unwrap();
    assert_eq!(got, pscale_sst::Lookup::Deleted { ts: 1, range: true });

    let mut set = SstSet::default();
    let over = KeyRange::new(&key(DB, &vec![1; MAX_KEY]), &key(DB, &[2]));
    assert!(matches!(
        set.add_heat(&over, 1, keys()),
        Err(Error::TooLarge(_))
    ));
    let over = KeyRange::new(&key(DB, &[1]), &key(DB, &vec![2; MAX_KEY]));
    assert!(matches!(
        set.add_drop(&over, 1, keys()),
        Err(Error::TooLarge(_))
    ));
    let at_max = KeyRange::new(&key(DB, &vec![1; MAX_KEY - 8]), &key(DB, &[2]));
    set.add_heat(&at_max, 1, keys()).unwrap();
    assert_eq!(SstSet::decode(&set.encode().unwrap(), keys()).unwrap(), set);
}

#[test]
fn the_writer_refuses_disorder_and_too_many_tombstones() {
    let mut w = SstWriter::new(
        Vec::new(),
        WriterOptions::default(),
        NoZones,
        SST_ID,
        keys(),
    )
    .unwrap();
    assert!(format!("{w:?}").contains("SstWriter"));
    let (a, b) = (key(DB, b"b"), key(DB, b"a"));
    let put = |k| EntryRef {
        key: k,
        ts: 1,
        kind: Kind::Put,
        value: b"v",
    };
    w.add(put(&a)).unwrap();
    assert!(matches!(w.add(put(&b)), Err(Error::OutOfOrder)));
    let short = RangeTombstone {
        start: b"abc".to_vec(),
        end: b"abd".to_vec(),
        ts: 1,
    };
    assert!(matches!(w.add_tombstone(short), Err(Error::TooLarge(_))));
    for i in 0..pscale_sst::meta::MAX_TOMBSTONES as u32 {
        let t = RangeTombstone {
            start: key(DB, &i.to_be_bytes()),
            end: key(DB, &(i + 1).to_be_bytes()),
            ts: 1,
        };
        w.add_tombstone(t).unwrap();
    }
    let one_more = RangeTombstone {
        start: key(DB + 1, b"a"),
        end: key(DB + 1, b"b"),
        ts: 1,
    };
    assert!(matches!(w.add_tombstone(one_more), Err(Error::TooLarge(_))));
}

#[test]
fn a_directory_that_disagrees_with_its_footer_or_is_huge_is_refused() {
    let (m, bytes) = three();
    let dir = m.dbs.len();
    assert_eq!(dir, 3);
    // The footer claims one more byte than the directory records.
    let mut v = bytes[..bytes.len() - FOOTER_LEN].to_vec();
    let (top, len) = meta::parse_footer(&bytes[bytes.len() - FOOTER_LEN..]).unwrap();
    v.insert(0, 0);
    let moved = Handle {
        offset: top.offset + 1,
        len: top.len,
    };
    v.extend_from_slice(&meta::footer(moved, len + 1));
    let obj = Uncached(MemObject(Bytes::from(v)));
    assert!(matches!(
        pollster::block_on(reader::open(&obj, keys(), SST_ID)),
        Err(Error::Corrupt(_))
    ));
    let huge = Handle {
        offset: 100,
        len: 3 * 1024 * 1024,
    };
    let obj = with_footer(4096, huge, 100 + 3 * 1024 * 1024 + FOOTER_LEN as u64);
    assert!(matches!(
        pollster::block_on(reader::open(&obj, keys(), SST_ID)),
        Err(Error::TooLarge(_))
    ));
    let sst = Sst::new(&m, keys());
    assert!(format!("{sst:?}").contains("sst_id"));
}

/// The last database's section resealed (under its own key, so every CRC and tag passes) as
/// `edit` makes it: the object with those bytes in place, and the directory naming their length.
fn resealed(edit: impl Fn(&mut DbSection) -> (Vec<u8>, Codec)) -> (SstMeta, Bytes) {
    let (mut m, bytes) = three();
    let i = m.dbs.len() - 1;
    let row = m.dbs[i].clone();
    let sh = row.section();
    let mut sec = section_of(&m, &bytes, keys(), row.db_id);
    let (payload, codec) = edit(&mut sec);
    let cipher = keys()
        .sst_cipher(row.db_id, row.key_version, m.sst_id)
        .unwrap();
    let place = Place {
        sst_id: m.sst_id,
        db_id: row.db_id,
        key_version: row.key_version,
        kind: SectionKind::Database,
        offset: sh.offset,
    };
    let mut sealed = Vec::new();
    seal_section(
        &mut sealed,
        &payload,
        codec,
        &mut pscale_sst::codec::Scratch::default(),
        &*cipher,
        &place,
        None,
    )
    .unwrap();
    let start = sh.offset as usize;
    let mut v = bytes[..start].to_vec();
    v.extend_from_slice(&sealed);
    v.extend_from_slice(&bytes[start + sh.len as usize..]);
    let grown = sealed.len() as u32;
    m.dbs[i].meta_len = m.dbs[i].meta_len - sh.len + grown;
    m.dbs[i].section_len = grown;
    (m, Bytes::from(v))
}

#[test]
fn a_compressed_or_overlapping_database_section_is_refused() {
    let get = |m: &SstMeta, b: &Bytes| {
        let k = key(m.dbs.last().unwrap().db_id, b"01200");
        pollster::block_on(Sst::new(m, keys()).get(&mem(b), &k, 9))
    };
    let (m, b) = resealed(|s| {
        let mut p = Vec::new();
        s.encode(&mut p);
        (p, Codec::None)
    });
    assert!(m.dbs.last().unwrap().is_small());
    assert!(get(&m, &b).is_ok(), "the control reseal reads");
    let (m, b) = resealed(|_| (vec![0; 4096], Codec::Lz4));
    assert!(matches!(get(&m, &b), Err(Error::Corrupt(_))), "compressed");
    let (m, b) = resealed(|s| {
        s.index[1].handle = s.index[0].handle;
        let mut p = Vec::new();
        s.encode(&mut p);
        (p, Codec::None)
    });
    assert!(matches!(get(&m, &b), Err(Error::Corrupt(_))), "overlapping");
}
