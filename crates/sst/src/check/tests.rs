//! Files that a writer put together wrong, though each of their sections is whole: what is said of a file
//! in one place is changed with everything that depends on it.

use super::*;
use crate::RangeTombstone;
use crate::codec::{Codec, Scratch};
use crate::crypt::{MAC_LEN, seal_section};
use crate::meta::{FOOTER_LEN, footer};
use crate::testkit::TestKeys;
use crate::writer::{SstWriter, WriterOptions};
use crate::zone::NoZones;

const DB: u64 = 7;

fn key(k: &str) -> Vec<u8> {
    [&DB.to_be_bytes()[..], k.as_bytes()].concat()
}

fn tombstone(start: &str, end: &str) -> RangeTombstone {
    RangeTombstone {
        start: key(start),
        end: key(end),
        ts: 5,
    }
}

/// A file of one database and what it is of.
struct File {
    object: Vec<u8>,
    meta: SstMeta,
    expect: Expect,
}

impl File {
    fn of(keys: &[Vec<u8>], options: WriterOptions) -> File {
        let ring = TestKeys::new();
        let mut w = SstWriter::new(Vec::new(), options, NoZones, 1, &ring).unwrap();
        let mut expect = Expect::default();
        for key in keys {
            let e = EntryRef {
                key,
                ts: 9,
                kind: Kind::Put,
                value: b"v",
            };
            expect.entries += Hashed::of(&e).sum;
            w.add(e).unwrap();
        }
        for t in [tombstone("b", "c"), tombstone("d", "e")] {
            expect.tombstones += Sum::of_tombstone(&t);
            w.add_tombstone(t).unwrap();
        }
        let (meta, object) = w.finish().unwrap();
        File {
            object,
            meta,
            expect,
        }
    }

    fn check(&self) -> Result<()> {
        let keys = TestKeys::new();
        check(&self.object, &self.meta, self.expect, &NoZones, &keys)
    }

    /// The same file if its section and its directory had been `changed` when they were written.
    fn with(mut self, changed: impl FnOnce(&mut DbSection, &mut SstMeta)) -> File {
        let keys = TestKeys::new();
        let row = self.meta.dbs[0].clone();
        let h = row.section();
        let cipher = keys.sst_cipher(row.db_id, row.key_version, 1).unwrap();
        let sealed = Sealed {
            object: &self.object,
            meta: &self.meta,
            row: &row,
            cipher: &*cipher,
        };
        let mut page = Kept::default();
        sealed.open(h, SectionKind::Database, &mut page).unwrap();
        let mut section = DbSection::decode(page.page(), row.meta_start, h.offset).unwrap();
        let at = place(&self.meta, &row, SectionKind::Database, h.offset);
        self.object.truncate(h.offset as usize);
        let mut meta = self.meta.clone();
        meta.object_len = 0;
        changed(&mut section, &mut meta);
        self.expect.tombstones = Sum::of_tombstones(&section.tombstones);
        let mut plain = Vec::new();
        section.encode(&mut plain);
        let (out, scratch) = (&mut self.object, &mut Scratch::default());
        seal_section(out, &plain, Codec::None, scratch, &*cipher, &at, None).unwrap();
        let len = (out.len() as u64 - h.offset) as u32;
        let row = &mut meta.dbs[0];
        row.meta_len = row.meta_len - row.section_len + len;
        row.section_len = len;
        let mut dir = Vec::new();
        meta.encode_directory(&mut dir);
        let offset = out.len() as u64;
        // What was added to it stays.
        let len = offset + (dir.len() + MAC_LEN + 4 + FOOTER_LEN) as u64;
        meta.object_len += len;
        dir.clear();
        meta.encode_directory(&mut dir);
        meta.mac = keys.directory_mac(1, &dir).unwrap();
        dir.clear();
        meta.directory_envelope(&mut dir);
        out.extend_from_slice(&dir);
        let dir = Handle {
            offset,
            len: dir.len() as u32,
        };
        out.extend_from_slice(&footer(dir, len));
        self.meta = meta;
        self
    }
}

fn three() -> File {
    let keys = ["a", "f", "g"].map(key);
    File::of(&keys, WriterOptions::default())
}

fn refused(f: &File, why: &str) {
    match f.check() {
        Err(Error::Unsound(e)) => assert_eq!(e, why),
        r => panic!("{why}: {r:?}"),
    }
}

#[test]
fn a_file_made_again_as_it_was_passes() {
    three().check().unwrap();
    three().with(|_, _| {}).check().unwrap();
    // A merge may say that its rows are older.
    three().with(|_, m| m.min_ts = 1).check().unwrap();
}

#[test]
fn tombstones_are_in_order_and_in_their_database() {
    let why = "range tombstones";
    refused(&three().with(|s, _| s.tombstones.reverse()), why);
    refused(
        &three().with(|s, _| s.tombstones[0] = tombstone("b", "a")),
        why,
    );
    refused(
        &three().with(|s, _| s.tombstones[0] = tombstone("b", "b")),
        why,
    );
    let other = |s: &mut DbSection, _: &mut SstMeta| {
        s.tombstones[0].start = vec![0; 9];
    };
    refused(&three().with(other), why);
}

#[test]
fn times_and_lengths_are_the_files() {
    refused(&three().with(|_, m| m.min_ts = 6), "timestamps");
    refused(&three().with(|_, m| m.max_ts = 8), "timestamps");
    refused(&three().with(|_, m| m.max_ts = 10), "timestamps");
    refused(&three().with(|_, m| m.object_len = 1), "the length");
}

/// What a scan by prefix trusts: blocks end where the first bytes of their keys change.
#[test]
fn a_block_holds_one_prefix() {
    let whole = |m: &mut SstMeta| m.boundary_len = 12;
    let why = "a block's boundary";
    refused(&three().with(|_, m| whole(m)), why);
    // The first key is the beginning of the last one.
    let longer = File::of(&["ab", "abcd"].map(key), WriterOptions::default());
    longer.check().unwrap();
    refused(&longer.with(|_, m| whole(m)), why);
    let same = File::of(&["abcd", "abcde"].map(key), WriterOptions::default());
    same.with(|_, m| whole(m)).check().unwrap();
    let alone = File::of(&["ab"].map(key), WriterOptions::default());
    alone.with(|_, m| whole(m)).check().unwrap();
}

/// A filter is asked for each prefix its keys have, of each length that the file says it holds.
#[test]
fn a_filter_without_a_prefix_is_refused() {
    let keys: Vec<Vec<u8>> = (0..60).map(|i| key(&format!("{i:03}"))).collect();
    let options = WriterOptions {
        prefix_lens: vec![9, 10],
        filter_keys: 20,
        ..WriterOptions::default()
    };
    File::of(&keys, options.clone()).check().unwrap();
    let f = File::of(&keys, options);
    refused(
        &f.with(|_, m| m.prefix_lens = vec![9, 11]),
        "a filter without one of its keys",
    );
}

/// A block of a value as long as they may be is longer than any partition's need be.
#[test]
fn the_longest_value_passes() {
    let ring = TestKeys::new();
    let mut w = SstWriter::new(Vec::new(), WriterOptions::default(), NoZones, 1, &ring).unwrap();
    let e = EntryRef {
        key: &key("k"),
        ts: 9,
        kind: Kind::Put,
        value: &vec![3; crate::entry::MAX_VALUE],
    };
    let entries = Hashed::of(&e).sum;
    w.add(e).unwrap();
    let (meta, object) = w.finish().unwrap();
    let expect = Expect {
        entries,
        ..Expect::default()
    };
    check(&object, &meta, expect, &NoZones, &ring).unwrap();
}

#[test]
fn a_filter_of_no_key_is_refused() {
    let one_more = |s: &mut DbSection, _: &mut SstMeta| {
        let last = s.filters[0].clone();
        s.filters.push(last);
    };
    refused(&three().with(one_more), "the keys of a filter");
}

/// Each key is asked for, and each prefix where it changes and where a filter begins.
#[test]
fn filters_are_asked_for_every_key_and_prefix() {
    let f = three();
    let keys = TestKeys::new();
    let cipher = keys.sst_cipher(DB, 1, 1).unwrap();
    let sealed = Sealed {
        object: &f.object,
        meta: &f.meta,
        row: &f.meta.dbs[0],
        cipher: &*cipher,
    };
    let part = FilterPart {
        first_key: key("aa"),
        last_key: key("zz"),
        handle: f.meta.dbs[0].section(),
    };
    let mut filters = Filters {
        parts: [].iter(),
        now: Some(&part),
        full: false,
        hashes: Vec::new(),
        prefixes: vec![key("a")],
    };
    for (k, hash) in [("ab", 1), ("ac", 2), ("ba", 3), ("bb", 4)] {
        let page = &mut Kept::default();
        filters.take(&key(k), hash, &[9], page, &sealed).unwrap();
    }
    assert_eq!(filters.hashes, [1, 2, 3, prefix_hash(&key("b")), 4]);
}
