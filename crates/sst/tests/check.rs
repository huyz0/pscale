//! Reading a finished file again (AC-830 to AC-832): what a writer makes passes, and what any changed bit
//! made of it does not, or answers every read as it should.

mod common;
#[path = "common/faulty.rs"]
mod faulty;

use bytes::Bytes;
use common::*;
use faulty::{Fault, Faulty};
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::crypt::SectionKind;
use pscale_sst::entry::KeyRange;
use pscale_sst::merge;
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::{
    EntryRef, Error, Expect, Hashed, Keyring, Kind, Lookup, RangeTombstone, Sst, SstMeta, Sum,
    WriterOptions, check,
};
use std::sync::Arc;

struct File {
    meta: SstMeta,
    object: Bytes,
    expect: Expect,
}

impl File {
    fn check(&self, keys: &dyn Keyring) -> pscale_sst::Result<()> {
        check(&self.object, &self.meta, self.expect, &Col7, keys)
    }
}

/// What `rows` and `tombs` add up to.
fn sum(rows: &[Row], tombs: &[RangeTombstone]) -> Expect {
    let mut entries = Sum::default();
    for (key, ts, kind, value) in rows {
        let (ts, kind) = (*ts, *kind);
        entries += Hashed::of(&EntryRef {
            key,
            ts,
            kind,
            value,
        })
        .sum;
    }
    let mut own = tombs.to_vec();
    own.sort();
    own.dedup();
    let tombstones = Sum::of_tombstones(&own);
    Expect {
        entries,
        tombstones,
    }
}

fn file(keys: &dyn Keyring, rows: &[Row], tombs: &[RangeTombstone], opts: WriterOptions) -> File {
    let (meta, object) = build_with(keys, SST_ID, rows, tombs, opts);
    let expect = sum(rows, tombs);
    File {
        meta,
        object,
        expect,
    }
}

/// Two databases with rows in several blocks and partitions, a key that goes on in the next block, deletes and
/// tombstones.
fn small() -> (Vec<Row>, Vec<RangeTombstone>) {
    let row = |i: u64, ts: u64| {
        let key = key(
            DB + i / 9,
            format!("table{}/{:02}", i % 9 / 5, i % 9).as_bytes(),
        );
        let kind = if (i + ts).is_multiple_of(7) {
            Kind::Delete
        } else {
            Kind::Put
        };
        let value = format!("{i}.{ts}{}", "v".repeat(i as usize % 9));
        let value = if kind == Kind::Put {
            value.into_bytes()
        } else {
            Vec::new()
        };
        (key, ts, kind, value)
    };
    let mut rows: Vec<Row> = (0..18).flat_map(|i| [row(i, 30 + i), row(i, 9)]).collect();
    rows.extend((0..12).map(|ts| row(3, 20 - ts)).filter(|r| r.1 != 9));
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let hidden = |db, from: &str, to: &str, ts| RangeTombstone {
        start: key(db, from.as_bytes()),
        end: key(db, to.as_bytes()),
        ts,
    };
    let tombs = vec![
        hidden(DB, "table0/01", "table0/03", 25),
        hidden(DB + 1, "table1", "table2", 12),
    ];
    (rows, tombs)
}

fn options(codec: Codec) -> WriterOptions {
    WriterOptions {
        block_size: 200,
        prefix_lens: vec![8 + 6],
        boundary_len: 8 + 6,
        ..small_opts(codec)
    }
}

/// Whether every lookup and a scan of all find in `f` what the model holds.
fn reads_right(f: &File, model: &Model, keys: &dyn Keyring) -> bool {
    let (sst, object) = (Sst::new(&f.meta, keys), mem(&f.object));
    let found: std::collections::BTreeSet<_> = model.versions.keys().map(|(k, _)| k).collect();
    let right = |key: &Vec<u8>, t| {
        let got = match pollster::block_on(sst.get(&object, key, t)) {
            Ok(Lookup::Found { value, .. }) => Some(value.to_vec()),
            Ok(_) => None,
            Err(_) => return false,
        };
        got == model.get(key, t)
    };
    let times = [9, 13, 25, 33, 60];
    let points = found.iter().all(|key| times.iter().all(|&t| right(key, t)));
    let scans = |t| {
        let spec = ScanSpec::new(KeyRange::all(), t);
        let read = pollster::block_on(async {
            let mut scan = Scan::plan(&sst, &object, &spec).await?;
            let mut versions = Vec::new();
            while let Some(blocks) = scan.next_round(&sst, &object).await? {
                for b in &blocks {
                    merge::block_versions(b, &mut versions)?;
                }
            }
            let rows: Vec<Row> = (versions.into_iter())
                .map(|v| (v.key, v.ts, v.kind, v.value.to_vec()))
                .collect();
            let mut got = Model::default();
            got.add_rows(&rows);
            got.tombs = scan.tombstones().to_vec();
            pscale_sst::Result::Ok(got)
        });
        read.is_ok_and(|got| got.visible(t) == model.visible(t))
    };
    points && times.into_iter().all(scans)
}

/// AC-830: no bit of what goes into a sealed section can change without the file being refused, unless every
/// read stays right all the same.
fn a_bit_that_flips_before_a_section_is_sealed_is_found(codec: Codec, part: usize, of: usize) {
    let ((rows, tombs), plain) = (small(), Arc::new(TestKeys::new()));
    let mut model = Model::default();
    model.add_rows(&rows);
    model.tombs = tombs.clone();
    let good = file(&*plain, &rows, &tombs, options(codec));
    good.check(&*plain).unwrap();
    assert!(reads_right(&good, &model, &*plain));
    let watched = Faulty::once(plain.clone(), None);
    file(&watched, &rows, &tombs, options(codec));
    let sections = watched.sealed();
    // Every bit without a codec, and some of them with one.
    let step = if codec == Codec::None { 1 } else { 7 };
    let flip = |nth: usize, bit| {
        let keys = Faulty::once(plain.clone(), Some(Fault::Seal { nth, bit }));
        let bad = file(&keys, &rows, &tombs, options(codec));
        assert_eq!(keys.flips(), 1);
        match bad.check(&*plain) {
            Err(Error::Unsound(_)) => {}
            Err(e) => panic!("{codec:?} {nth} {bit}: {e}"),
            Ok(()) => {
                let right = reads_right(&bad, &model, &*plain);
                assert!(right, "{codec:?}: bit {bit} of section {nth}");
                // A filter may have bits that no key asks for, and a codec say the same in two ways.
                let known = codec != Codec::None || sections[nth].0 == SectionKind::Filter;
                assert!(known, "bit {bit} of section {nth}");
            }
        }
    };
    let all: Vec<(usize, usize)> = (sections.iter().enumerate())
        .flat_map(|(nth, &(_, len))| (0..8 * len).step_by(step).map(move |bit| (nth, bit)))
        .collect();
    assert!(sections.len() > 10 && all.len() > 1_000);
    let mine = all.iter().skip(part).step_by(of);
    mine.for_each(|&(nth, bit)| flip(nth, bit));
}

#[test]
fn a_flipped_bit_is_found_without_a_codec_1() {
    a_bit_that_flips_before_a_section_is_sealed_is_found(Codec::None, 0, 3);
}

#[test]
fn a_flipped_bit_is_found_without_a_codec_2() {
    a_bit_that_flips_before_a_section_is_sealed_is_found(Codec::None, 1, 3);
}

#[test]
fn a_flipped_bit_is_found_without_a_codec_3() {
    a_bit_that_flips_before_a_section_is_sealed_is_found(Codec::None, 2, 3);
}

#[test]
fn a_flipped_bit_is_found_of_lz4() {
    a_bit_that_flips_before_a_section_is_sealed_is_found(Codec::Lz4, 0, 1);
}

#[test]
fn a_flipped_bit_is_found_of_zstd() {
    a_bit_that_flips_before_a_section_is_sealed_is_found(Codec::Zstd, 0, 1);
}

proptest! {
    #![proptest_config(config(400))]

    /// AC-831: whatever the writer makes passes, by any options, and only with what went into it.
    #[test]
    fn what_a_writer_makes_passes(
        rows in rows(120, 60), tombs in tombs(4), codec in 0..3usize, block_size in 40..600usize,
        index_partition in 60..400usize, filter_keys in 1..40usize, boundary_len in 8..12u8,
        prefix in 0..3usize, head_tables in any::<bool>(),
    ) {
        let opts = WriterOptions {
            codec: [Codec::None, Codec::Lz4, Codec::Zstd][codec],
            boundary_len,
            prefix_lens: [vec![], vec![9], vec![8, 10]][prefix].clone(),
            block_size,
            index_partition,
            filter_keys,
            head_tables,
        };
        let f = file(keys(), &rows, &tombs, opts);
        f.check(keys()).unwrap();
        for r in rows.iter().take(3) {
            let less = sum(std::slice::from_ref(r), &[]).entries.to_u64();
            let entries = Sum::from_u64(f.expect.entries.to_u64().wrapping_sub(less));
            let less = File { expect: Expect { entries, ..f.expect }, object: f.object.clone(), meta: f.meta.clone() };
            prop_assert!(matches!(less.check(keys()), Err(Error::Unsound(_))));
        }
        let less = Expect { tombstones: Sum::default(), ..f.expect };
        prop_assert_eq!(tombs.is_empty(), check(&f.object, &f.meta, less, &Col7, keys()).is_ok());
    }
}

/// A field, and how it is made wrong.
type Change = (&'static str, fn(&mut SstMeta));

/// AC-832: no bit of the finished object can change, in its header, its directory and its footer either, and
/// none can be missing.
#[test]
fn a_finished_file_is_as_it_was_written() {
    let (rows, tombs) = small();
    let good = file(keys(), &rows, &tombs, options(Codec::Lz4));
    let refused = |object: Vec<u8>| {
        let bad = check(&object, &good.meta, good.expect, &Col7, keys());
        matches!(bad, Err(Error::Unsound(_)))
    };
    for bit in 0..8 * good.object.len() {
        let mut object = good.object.to_vec();
        object[bit / 8] ^= 1 << (bit % 8);
        assert!(refused(object), "bit {bit} of {}", 8 * good.object.len());
    }
    for len in 0..good.object.len() {
        assert!(refused(good.object[..len].to_vec()), "{len} bytes");
    }
    assert!(refused([&good.object[..], &[0]].concat()));
}

/// AC-832: what the manifest is to say of a file is what the file says.
#[test]
fn what_the_manifest_is_to_say_is_held_against_the_file() {
    let (rows, tombs) = small();
    let good = file(keys(), &rows, &tombs, options(Codec::Zstd));
    let changes: [Change; 9] = [
        ("entries", |m| m.entries += 1),
        ("oldest", |m| m.min_ts -= 1),
        ("newest", |m| m.max_ts += 1),
        ("length", |m| m.object_len += 1),
        ("a database's entries", |m| m.dbs[1].counts.entries += 1),
        ("a database's place", |m| m.dbs[1].data_start += 1),
        ("a database's end", |m| m.dbs[0].data_end -= 1),
        ("a database", |m| drop(m.dbs.pop())),
        ("the boundary", |m| m.boundary_len += 1),
    ];
    for (what, change) in changes {
        let mut meta = good.meta.clone();
        change(&mut meta);
        let bad = check(&good.object, &meta, good.expect, &Col7, keys());
        assert!(matches!(bad, Err(Error::Unsound(_))), "{what}: {bad:?}");
    }
}

/// A database whose key is gone by the time its file is read is not damage.
#[test]
fn a_revoked_key_is_said_as_such() {
    let (rows, tombs) = small();
    let own = TestKeys::new();
    let f = file(&own, &rows, &tombs, options(Codec::Lz4));
    own.revoke(DB + 1);
    assert!(matches!(f.check(&own), Err(Error::Revoked(db)) if db == DB + 1));
}

/// An empty file, and one of tombstones alone.
#[test]
fn a_file_without_rows_passes() {
    let (_, tombs) = small();
    file(keys(), &[], &[], options(Codec::Lz4))
        .check(keys())
        .unwrap();
    file(keys(), &[], &tombs, options(Codec::Lz4))
        .check(keys())
        .unwrap();
}

/// Of a database whose index and filters are large the manifest says more: its ends, sealed, and its section.
#[test]
fn a_large_database_passes_and_what_the_manifest_has_of_it_is_checked() {
    let long = "k".repeat(200);
    let row = |i: u64| {
        let key = key(DB, format!("{i:06}{long}").as_bytes());
        (key, 9, Kind::Put, b"v".to_vec())
    };
    let rows: Vec<Row> = (0..600).map(row).collect();
    let options = WriterOptions {
        block_size: 256,
        ..options(Codec::Lz4)
    };
    let good = file(keys(), &rows, &[], options);
    assert!(good.meta.dbs[0].large.is_some());
    good.check(keys()).unwrap();
    let changes: [Change; 3] = [
        ("its section", |m| {
            let large = m.dbs[0].large.as_mut().unwrap();
            let mut section = large.section.to_vec();
            section[5] ^= 1;
            large.section = section;
        }),
        ("its first key", |m| {
            let large = m.dbs[0].large.as_mut().unwrap();
            large.start = large.end.clone();
        }),
        ("its last key", |m| {
            let large = m.dbs[0].large.as_mut().unwrap();
            large.end = large.start.clone();
        }),
    ];
    for (what, change) in changes {
        let mut meta = good.meta.clone();
        change(&mut meta);
        let bad = check(&good.object, &meta, good.expect, &Col7, keys());
        assert!(matches!(bad, Err(Error::Unsound(_))), "{what}: {bad:?}");
    }
}
