//! Sealed sections and per-database keys (AC-36, AC-37): every section opens only in its own
//! place under its own database's key, no plaintext shows in the object or the manifest, and a
//! revoked database reads as `Revoked` while the others read as the model.

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::Codec;
use pscale_sst::crypt::{Place, SectionKind, open_section};
use pscale_sst::index::{self, Handle};
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::merge;
use pscale_sst::meta::SstMeta;
use pscale_sst::reader::{self, Lookup};
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::{Error, KeyRange, Keyring, Kind, Sst, WriterOptions};

/// Every section of `m`: its database, kind and handle.
fn sections(m: &SstMeta, bytes: &Bytes, keys: &dyn Keyring) -> Vec<(u64, SectionKind, Handle)> {
    let mut out = Vec::new();
    for row in &m.dbs {
        let sec = section_of(m, bytes, keys, row.db_id);
        out.push((row.db_id, SectionKind::Database, row.section()));
        for f in &sec.filters {
            out.push((row.db_id, SectionKind::Filter, f.handle));
        }
        for p in &sec.index {
            out.push((row.db_id, SectionKind::Index, p.handle));
            let part = open_part(m, bytes, keys, row.db_id, SectionKind::Index, p.handle).unwrap();
            for b in index::decode_partition(&part, row.data_start, row.data_end).unwrap() {
                out.push((row.db_id, SectionKind::Block, b.handle));
            }
        }
    }
    out
}

/// Rows over three databases, sequential keys.
fn three_dbs(n: u32) -> Vec<Row> {
    let mut rows = Vec::new();
    for db in [DB, DB + 1, DB + 2] {
        for i in 0..n {
            rows.push((
                key(db, format!("t/{i:05}").as_bytes()),
                5,
                if i % 13 == 0 { Kind::Delete } else { Kind::Put },
                if i % 13 == 0 {
                    vec![]
                } else {
                    format!("value {db} {i}").into_bytes()
                },
            ));
        }
    }
    rows
}

fn crc_fix(env: &mut [u8]) {
    let n = env.len();
    let crc = pscale_sst::codec::crc32c(&[&env[..n - 4]]);
    env[n - 4..].copy_from_slice(&crc.to_le_bytes());
}

/// AC-36: a flipped byte of any section's ciphertext, tag or nonce, with its CRC fixed up so
/// only the AEAD can notice, fails to open; and a section opened in another place (offset,
/// SST id, database, key version, kind) fails too.
#[test]
fn sections_open_only_intact_and_in_their_own_place() {
    let (m, bytes) = build(&three_dbs(300), &[], small_opts(Codec::Lz4));
    let all = sections(&m, &bytes, keys());
    assert!(all.len() > 20);
    for &(db, kind, h) in &all {
        let row = m.row(db).unwrap();
        let place = Place {
            sst_id: m.sst_id,
            db_id: db,
            key_version: row.key_version,
            kind,
            offset: h.offset,
        };
        let env = &bytes[h.offset as usize..(h.offset + u64::from(h.len)) as usize];
        let cipher = keys().sst_cipher(db, row.key_version, m.sst_id).unwrap();
        assert!(open_section(env, 1 << 22, &*cipher, &place).is_ok());
        // Every byte before the CRC: payload, tag and nonce.
        for i in (0..env.len() - 4).step_by(3) {
            let mut bad = env.to_vec();
            bad[i] ^= 0x10;
            crc_fix(&mut bad);
            assert!(
                matches!(
                    open_section(&bad, 1 << 22, &*cipher, &place),
                    Err(Error::Crypto)
                ),
                "{kind:?} at {}: byte {i} of {}",
                h.offset,
                env.len()
            );
        }
        let moved = [
            Place {
                offset: h.offset + 1,
                ..place
            },
            Place {
                sst_id: m.sst_id ^ 1,
                ..place
            },
            Place {
                db_id: db ^ 8,
                ..place
            },
            Place {
                key_version: row.key_version + 1,
                ..place
            },
            Place {
                kind: if kind == SectionKind::Block {
                    SectionKind::Index
                } else {
                    SectionKind::Block
                },
                ..place
            },
        ];
        for p in &moved {
            assert!(
                open_section(env, 1 << 22, &*cipher, p).is_err(),
                "{kind:?} moved to {p:?}"
            );
        }
        // Another database's key (same place) opens nothing.
        let other = keys()
            .sst_cipher(db + 1, row.key_version, m.sst_id)
            .unwrap();
        assert!(open_section(env, 1 << 22, &*other, &place).is_err());
        // Another SST's key for the same database neither.
        let other = keys()
            .sst_cipher(db, row.key_version, m.sst_id ^ 1)
            .unwrap();
        assert!(open_section(env, 1 << 22, &*other, &place).is_err());
    }
}

struct Xs(u64);

impl Xs {
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 as u8
            })
            .collect()
    }
}

/// AC-36: with random high-entropy keys and values, no 8-byte window of any key past its first
/// 16 bytes, of any value, or of any sealed range remainder appears in the object, in its
/// `SstMeta` or in an encoded `SstSet`; a large database included, whose section and key range
/// ride in the manifest.
#[test]
fn no_plaintext_window_shows_in_the_object_or_the_manifest() {
    let mut x = Xs(0x9E37_79B9_7F4A_7C15);
    let mut rows = Vec::new();
    for db in [DB, DB + 1] {
        let n = if db == DB { 6_000 } else { 200 };
        let mut keys: Vec<Vec<u8>> = (0..n).map(|_| key(db, &x.bytes(24))).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            let v = x.bytes(40);
            rows.push((k, 3, Kind::Put, v));
        }
    }
    let opts = WriterOptions {
        codec: Codec::None,
        filter_keys: 16,
        index_partition: 300,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&rows, &[], opts);
    assert!(
        m.row(DB).unwrap().large.is_some(),
        "the test needs a large database"
    );
    assert!(m.row(DB + 1).unwrap().large.is_none());
    let mut set = SstSet::default();
    let clip = KeyRange::new(&rows[10].0, &rows[200].0);
    set.ssts
        .push(SstEntry::new(1, 0, &clip, m.clone(), keys()).unwrap());
    set.add_heat(&KeyRange::new(&rows[20].0, &rows[30].0), 1, keys())
        .unwrap();
    set.add_drop(&KeyRange::new(&rows[40].0, &rows[50].0), 9, keys())
        .unwrap();
    let mut meta_enc = Vec::new();
    m.encode(&mut meta_enc);
    let set_enc = set.encode().unwrap();
    let mut windows = std::collections::BTreeSet::new();
    for (k, _, _, v) in &rows {
        for w in k[16..].windows(8).chain(v.windows(8)) {
            windows.insert(w.to_vec());
        }
    }
    for (name, hay) in [
        ("object", &bytes[..]),
        ("SstMeta", &meta_enc),
        ("SstSet", &set_enc),
    ] {
        let leaks = hay.windows(8).filter(|w| windows.contains(*w)).count();
        assert_eq!(leaks, 0, "{name}: {leaks} plaintext windows");
    }
    // The control: the same windows are found in plaintext.
    let mut plain = Vec::new();
    for (k, _, _, v) in &rows[..5] {
        plain.extend_from_slice(k);
        plain.extend_from_slice(v);
    }
    assert!(plain.windows(8).any(|w| windows.contains(w)));
}

/// Every read of database `db` as the merge sees it: each probe's lookup and a scan of its keys.
fn reads(
    m: &SstMeta,
    bytes: &Bytes,
    keys: &dyn Keyring,
    db: u64,
    probes: &[Vec<u8>],
) -> pscale_sst::Result<(Vec<Lookup>, Vec<merge::Version>)> {
    let obj = mem(bytes);
    let sst = Sst::new(m, keys);
    pollster::block_on(async {
        let mut out = Vec::new();
        for k in probes {
            out.push(sst.get(&obj, k, 9).await?);
        }
        let id = db.to_be_bytes();
        let range = KeyRange {
            start: id.to_vec(),
            end: reader::successor(&id),
        };
        let mut scan = Scan::plan(&sst, &obj, &ScanSpec::new(range, 9)).await?;
        let mut versions = Vec::new();
        while let Some(blocks) = scan.next_round(&sst, &obj).await? {
            for b in &blocks {
                merge::block_versions(b, &mut versions)?;
            }
        }
        Ok((out, versions))
    })
}

/// AC-37: with one database's key revoked, every read touching it is `Revoked` (never data,
/// never a corruption error), and every other database reads as the model; the SST still opens.
#[test]
fn a_revoked_database_reads_as_revoked_and_the_others_as_the_model() {
    for large in [false, true] {
        let ring = TestKeys::new();
        let n = if large { 4_000 } else { 300 };
        let rows = three_dbs(n);
        let opts = if large {
            WriterOptions {
                filter_keys: 4,
                index_partition: 64,
                block_size: 256,
                ..WriterOptions::default()
            }
        } else {
            small_opts(Codec::Lz4)
        };
        let (m, bytes) = build_with(&ring, 77, &rows, &[], opts);
        assert_eq!(m.dbs.iter().any(|r| r.large.is_some()), large);
        let mut model = Model::default();
        model.add_rows(&rows);
        let probes = |db: u64| -> Vec<Vec<u8>> {
            (0..n + 10)
                .step_by(7 * (n as usize / 300))
                .map(|i| key(db, format!("t/{i:05}").as_bytes()))
                .collect()
        };
        let before = reads(&m, &bytes, &ring, DB + 1, &probes(DB + 1)).unwrap();
        ring.revoke(DB + 1);
        let obj = mem(&bytes);
        let opened = pollster::block_on(reader::open(&obj, &ring, 77)).unwrap();
        let (mut d1, mut d2) = (Vec::new(), Vec::new());
        opened.encode_directory(&mut d1);
        m.encode_directory(&mut d2);
        assert_eq!(d1, d2, "the directory opens under the bucket key");
        // A fresh read of the revoked database: Revoked, whatever the step.
        let sst = Sst::new(&m, &ring);
        for k in probes(DB + 1) {
            let got = pollster::block_on(sst.get(&obj, &k, 9));
            assert!(
                matches!(got, Err(Error::Revoked(d)) if d == DB + 1),
                "{got:?}"
            );
        }
        assert!(matches!(
            reads(&m, &bytes, &ring, DB + 1, &[]),
            Err(Error::Revoked(_))
        ));
        assert!(!before.0.is_empty());
        for db in [DB, DB + 2] {
            let (got, versions) = reads(&m, &bytes, &ring, db, &probes(db)).unwrap();
            for (k, l) in probes(db).iter().zip(got) {
                let v = match l {
                    Lookup::Found { value, .. } => Some(value.to_vec()),
                    _ => None,
                };
                assert_eq!(v, model.get(k, 9));
            }
            assert_eq!(versions.len(), n as usize);
        }
        ring.grant(DB + 1);
        assert_eq!(
            reads(&m, &bytes, &ring, DB + 1, &probes(DB + 1)).unwrap(),
            before
        );
    }
}
