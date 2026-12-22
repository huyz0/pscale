//! Golden fixtures (AC-35): bytes written by format v4 under the fixed test keyring, checked in.
//! The reader must decode them to their recorded answers, and the writer must reproduce the
//! SST's directory and content digest and the Ribbon vectors byte for byte, so an accidental
//! change to any encoding (varints, layout, sealing, the Ribbon hash) fails here even though a
//! writer and reader changed together would still agree with each other. Sealed bytes carry
//! fresh nonces, so they are not compared; their plaintext is, through the digest.

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::reader::{self, Lookup};
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Row `i`'s key: databases 1 and 2, three tables each.
fn fkey(i: u32) -> Vec<u8> {
    key(
        1 + u64::from(i / 60),
        format!("t{}/{i:04}", i % 3).as_bytes(),
    )
}

/// The fixture's SST id.
const FIXTURE_ID: u128 = 0x0123_4567_89AB_CDEF_0011_2233_4455_6677;

/// The fixture's entries: 300 rows in two databases, deletes, versions straddling blocks, two
/// tombstones.
fn input() -> (Vec<Row>, Vec<RangeTombstone>) {
    let mut rows = Vec::new();
    for i in 0u32..100 {
        let key = fkey(i);
        for v in 0..3u64 {
            let ts = 30 - v * 10 - u64::from(i % 5);
            let kind = if (i + v as u32).is_multiple_of(11) {
                Kind::Delete
            } else {
                Kind::Put
            };
            let value = if kind == Kind::Put {
                format!("row {i} version {v} {}", "x".repeat((i % 23) as usize)).into_bytes()
            } else {
                vec![]
            };
            rows.push((key.clone(), ts, kind, value));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let tombs = vec![
        RangeTombstone {
            start: key(1, b"t1/0010"),
            end: key(1, b"t1/0040"),
            ts: 15,
        },
        RangeTombstone {
            start: key(2, b"t2/"),
            end: key(2, b"t3"),
            ts: 5,
        },
    ];
    (rows, tombs)
}

fn opts() -> WriterOptions {
    WriterOptions {
        codec: Codec::Lz4,
        boundary_len: 10,
        prefix_lens: vec![10],
        block_size: 1024,
        index_partition: 512,
        filter_keys: 40,
        head_tables: true,
    }
}

/// A key of database 1 past the 16 clear bytes, so its bounds are sealed.
fn long(rest: &str) -> Vec<u8> {
    key(1, format!("t1/clip-bound/{rest}").as_bytes())
}

fn set(meta: &SstMeta) -> SstSet {
    let mut set = SstSet {
        ssts: vec![
            SstEntry::new(0, 9, &KeyRange::all(), meta.clone(), keys()).unwrap(),
            SstEntry::new(
                1,
                0,
                &KeyRange::new(&long("a"), &long("m")),
                meta.clone(),
                keys(),
            )
            .unwrap(),
        ],
        ..SstSet::default()
    };
    set.add_drop(&KeyRange::new(&key(3, b""), &key(4, b"")), 77, keys())
        .unwrap();
    set.add_heat(
        &KeyRange::new(&key(1, b"t0/"), &key(1, b"t0/0050")),
        12,
        keys(),
    )
    .unwrap();
    set
}

/// What a set decodes to, without the sealed bytes: ids, levels, opened ranges.
fn shape(set: &SstSet) -> String {
    let mut out = String::new();
    for e in &set.ssts {
        out.push_str(&format!(
            "{:x} {} {} {:?}\n",
            e.id, e.level, e.seq, e.clip.plain
        ));
    }
    for d in &set.drops {
        out.push_str(&format!("drop {:?} {}\n", d.range.plain, d.ts));
    }
    for h in &set.heat {
        out.push_str(&format!("heat {:?} {}\n", h.range.plain, h.weight));
    }
    out
}

fn ribbon_input() -> Vec<u64> {
    (0..500u32)
        .map(|i| ribbon::key_hash(format!("ribbon key {i}").as_bytes()))
        .collect()
}

/// The answers recorded with the fixture: every key at three timestamps.
fn answers(meta: &SstMeta, bytes: Bytes) -> String {
    let obj = mem(&bytes);
    let sst = Sst::new(meta, keys());
    let mut out = String::new();
    for i in 0u32..121 {
        let key = fkey(i);
        for t in [5u64, 17, 40] {
            let a = match pollster::block_on(sst.get(&obj, &key, t)).unwrap() {
                Lookup::Found { ts, value } => {
                    format!("found {ts} {}", String::from_utf8_lossy(&value))
                }
                Lookup::Deleted { ts, range } => format!("deleted {ts} {range}"),
                Lookup::Absent => "absent".to_string(),
            };
            let db = u64::from_be_bytes(key[..8].try_into().unwrap());
            let rest = String::from_utf8_lossy(&key[8..]);
            out.push_str(&format!("{db}:{rest} @{t}: {a}\n"));
        }
    }
    out
}

fn ribbon_answers(f: &Filter<'_>) -> String {
    (0..2000u32)
        .map(|i| {
            if f.may_contain(ribbon::key_hash(format!("ribbon key {i}").as_bytes())) {
                '1'
            } else {
                '0'
            }
        })
        .collect()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}/{name}")).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

fn directory(m: &SstMeta) -> Vec<u8> {
    let mut d = Vec::new();
    m.encode_directory(&mut d);
    d
}

/// AC-35: the checked-in SST decodes to its recorded answers, and the writer reproduces its
/// directory and content digest.
#[test]
fn the_v4_sst_fixture_decodes_and_is_reproduced() {
    let bytes = Bytes::from(fixture("sst-v4.bin"));
    let meta = pollster::block_on(reader::open(&mem(&bytes), keys(), FIXTURE_ID)).unwrap();
    assert_eq!(meta.dbs.len(), 2);
    assert_eq!(
        answers(&meta, bytes.clone()),
        String::from_utf8(fixture("sst-v4.answers")).unwrap()
    );
    let (rows, tombs) = input();
    // The recorded answers are also the model's, so they record the right thing.
    let mut model = Model::default();
    model.add_rows(&rows);
    model.tombs = tombs.clone();
    let obj = mem(&bytes);
    for (key, _, _, _) in &rows {
        for t in [5u64, 17, 40] {
            let got = match pollster::block_on(Sst::new(&meta, keys()).get(&obj, key, t)).unwrap() {
                Lookup::Found { value, .. } => Some(value.to_vec()),
                _ => None,
            };
            assert_eq!(got, model.get(key, t));
        }
    }
    let (written_meta, written, digest) = build_digest(keys(), FIXTURE_ID, &rows, &tombs, opts());
    assert_eq!(written_meta, meta);
    assert!(
        directory(&written_meta) == fixture("sst-v4.dir"),
        "the writer no longer produces format v4's directory"
    );
    assert!(
        digest[..] == fixture("sst-v4.digest")[..],
        "the content digest changed"
    );
    assert_eq!(written.len(), bytes.len());
}

/// AC-35: the checked-in SST set decodes to its recorded shape and re-encodes unchanged.
#[test]
fn the_v2_sst_set_fixture_decodes_and_is_reproduced() {
    let bytes = fixture("sstset-v2.bin");
    let meta = pollster::block_on(reader::open(
        &mem(&Bytes::from(fixture("sst-v4.bin"))),
        keys(),
        FIXTURE_ID,
    ))
    .unwrap();
    let back = SstSet::decode(&bytes, keys()).unwrap();
    assert_eq!(shape(&back), shape(&set(&meta)));
    assert_eq!(back.ssts[0].meta, meta);
    assert!(back.encode().unwrap() == bytes);
}

/// AC-35: the checked-in Ribbon filter answers its recorded vector, and building reproduces it.
#[test]
fn the_v1_ribbon_fixture_answers_and_is_reproduced() {
    let bytes = fixture("ribbon-v1.bin");
    let f = Filter::parse(&bytes).unwrap();
    assert_eq!(
        ribbon_answers(&f),
        String::from_utf8(fixture("ribbon-v1.answers")).unwrap()
    );
    let mut s = ribbon::Scratch::default();
    s.hashes = ribbon_input();
    let mut out = Vec::new();
    ribbon::build(&mut s, &mut out);
    assert!(out == bytes);
}

/// Writes the fixtures. Run only with a format version bump, never to make a test pass.
#[test]
#[ignore = "writes the golden fixtures; run only with a format version bump"]
fn bless_fixtures() {
    let (rows, tombs) = input();
    let (meta, bytes, digest) = build_digest(keys(), FIXTURE_ID, &rows, &tombs, opts());
    std::fs::write(format!("{DIR}/sst-v4.bin"), &bytes).unwrap();
    std::fs::write(format!("{DIR}/sst-v4.dir"), directory(&meta)).unwrap();
    std::fs::write(format!("{DIR}/sst-v4.digest"), digest).unwrap();
    std::fs::write(format!("{DIR}/sst-v4.answers"), answers(&meta, bytes)).unwrap();
    std::fs::write(format!("{DIR}/sstset-v2.bin"), set(&meta).encode().unwrap()).unwrap();
}
