//! Golden fixtures (AC-35): bytes written by format v1, checked in. The reader must decode them
//! to their recorded answers and the writer must reproduce them byte for byte, so an accidental
//! change to any encoding (varints, layout, the Ribbon hash) fails here even though a writer and
//! reader changed together would still agree with each other.

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{HeatHint, SstEntry, SstSet};
use pscale_sst::read::MemObject;
use pscale_sst::reader::{self, Lookup};
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// The fixture's entries: 300 rows, deletes, versions straddling blocks, two tombstones.
fn input() -> (Vec<Row>, Vec<RangeTombstone>) {
    let mut rows = Vec::new();
    for i in 0u32..100 {
        let key = format!("db1/t{}/{i:04}", i % 3).into_bytes();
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
            start: b"db1/t1/0010".to_vec(),
            end: b"db1/t1/0040".to_vec(),
            ts: 15,
        },
        RangeTombstone {
            start: b"db1/t2/".to_vec(),
            end: b"db1/t3".to_vec(),
            ts: 5,
        },
    ];
    (rows, tombs)
}

fn opts() -> WriterOptions {
    WriterOptions {
        codec: Codec::Lz4,
        boundary_len: 6,
        prefix_lens: vec![6],
        block_size: 1024,
        index_partition: 512,
        filter_keys: 40,
    }
}

fn set(meta: &SstMeta) -> SstSet {
    SstSet {
        ssts: vec![
            SstEntry {
                id: 0x0123_4567_89AB_CDEF_0011_2233_4455_6677,
                level: 0,
                seq: 9,
                clip: KeyRange::all(),
                meta: meta.clone(),
            },
            SstEntry {
                id: 42,
                level: 1,
                seq: 0,
                clip: KeyRange::new(b"db1/", b"db1/t1"),
                meta: meta.clone(),
            },
        ],
        drops: vec![RangeTombstone {
            start: b"db2/".to_vec(),
            end: b"db3/".to_vec(),
            ts: 77,
        }],
        heat: vec![HeatHint {
            range: KeyRange::new(b"db1/t0/", b"db1/t0/0050"),
            weight: 12,
        }],
    }
}

fn ribbon_input() -> Vec<u64> {
    (0..500u32)
        .map(|i| ribbon::key_hash(format!("ribbon key {i}").as_bytes()))
        .collect()
}

/// The answers recorded with the fixture: every key at three timestamps.
fn answers(meta: &SstMeta, bytes: Bytes) -> String {
    let obj = MemObject(bytes);
    let sst = Sst::new(meta);
    let mut out = String::new();
    for i in 0u32..101 {
        let key = format!("db1/t{}/{i:04}", i % 3);
        for t in [5u64, 17, 40] {
            let a = match pollster::block_on(sst.get(&obj, key.as_bytes(), t)).unwrap() {
                Lookup::Found { ts, value } => {
                    format!("found {ts} {}", String::from_utf8_lossy(&value))
                }
                Lookup::Deleted { ts, range } => format!("deleted {ts} {range}"),
                Lookup::Absent => "absent".to_string(),
            };
            out.push_str(&format!("{key} @{t}: {a}\n"));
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

/// AC-35: the checked-in SST decodes to its recorded answers and the writer reproduces it.
#[test]
fn the_v1_sst_fixture_decodes_and_is_reproduced() {
    let bytes = Bytes::from(fixture("sst-v1.bin"));
    let meta = pollster::block_on(reader::open(&MemObject(bytes.clone()))).unwrap();
    assert_eq!(
        answers(&meta, bytes.clone()),
        String::from_utf8(fixture("sst-v1.answers")).unwrap()
    );
    let (rows, tombs) = input();
    // The recorded answers are also the model's, so they record the right thing.
    let mut model = Model::default();
    model.add_rows(&rows);
    model.tombs = tombs.clone();
    let obj = MemObject(bytes.clone());
    for (key, _, _, _) in &rows {
        for t in [5u64, 17, 40] {
            let got = match pollster::block_on(Sst::new(&meta).get(&obj, key, t)).unwrap() {
                Lookup::Found { value, .. } => Some(value.to_vec()),
                _ => None,
            };
            assert_eq!(got, model.get(key, t));
        }
    }
    let (written_meta, written) = build(&rows, &tombs, opts());
    assert_eq!(written_meta, meta);
    assert!(
        written == bytes,
        "the writer no longer produces format v1's bytes"
    );
}

/// AC-35: the checked-in SST set decodes, and encoding reproduces it.
#[test]
fn the_v1_sst_set_fixture_decodes_and_is_reproduced() {
    let bytes = fixture("sstset-v1.bin");
    let meta =
        pollster::block_on(reader::open(&MemObject(Bytes::from(fixture("sst-v1.bin"))))).unwrap();
    assert_eq!(SstSet::decode(&bytes).unwrap(), set(&meta));
    assert!(set(&meta).encode().unwrap() == bytes);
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
    let (meta, bytes) = build(&rows, &tombs, opts());
    std::fs::write(format!("{DIR}/sst-v1.bin"), &bytes).unwrap();
    std::fs::write(format!("{DIR}/sst-v1.answers"), answers(&meta, bytes)).unwrap();
    std::fs::write(format!("{DIR}/sstset-v1.bin"), set(&meta).encode().unwrap()).unwrap();
    let mut s = ribbon::Scratch::default();
    s.hashes = ribbon_input();
    let mut out = Vec::new();
    ribbon::build(&mut s, &mut out);
    std::fs::write(
        format!("{DIR}/ribbon-v1.answers"),
        ribbon_answers(&Filter::parse(&out).unwrap()),
    )
    .unwrap();
    std::fs::write(format!("{DIR}/ribbon-v1.bin"), out).unwrap();
}
