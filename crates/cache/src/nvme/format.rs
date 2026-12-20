//! The NVMe tier's bytes: entries, a sealed region's index and its trailer. Little-endian.
//!
//! ```text
//! region:  entry entry ... entry | index (16 B per entry) | ... | trailer (last 64 B)
//! entry:   header (32 B) | object key | body | zero pad to 8 B
//! header:  magic u32 | class u8 | version u8 | key_len u16 | offset u64 | len u32 |
//!          body_len u32 | body_crc u32 | header_crc u32 (over the 28 bytes before it and the key)
//! index:   hash u64 | entry_off u32 | entry_len u32
//! trailer: magic u32 | version u32 | seq u64 | entries_end u32 | count u32 |
//!          crc u32 (over the 24 bytes before it and the index) | zero pad
//! ```
//!
//! CRC32C detects accidents (torn writes, bit flips); it is not a security function (OQ-42).

use crc_fast::{CrcAlgorithm, Digest};

use crate::{BlockKey, CacheClass};

pub(crate) const ENTRY_MAGIC: u32 = 0x5053_4345;
pub(crate) const TRAILER_MAGIC: u32 = 0x5053_4352;
pub(crate) const VERSION: u8 = 1;
pub(crate) const HEADER: usize = 32;
pub(crate) const INDEX_ITEM: usize = 16;
pub(crate) const TRAILER: usize = 64;

pub(crate) fn crc32c(parts: &[&[u8]]) -> u32 {
    let mut d = Digest::new(CrcAlgorithm::Crc32Iscsi);
    for p in parts {
        d.update(p);
    }
    d.finalize() as u32
}

pub(crate) fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// The encoded length of an entry.
pub(crate) fn entry_len(key: &BlockKey, body: usize) -> usize {
    align8(HEADER + key.object.as_str().len() + body)
}

/// Append one entry for `key` and `body` to `out`.
pub(crate) fn encode_entry(out: &mut Vec<u8>, key: &BlockKey, class: CacheClass, body: &[u8]) {
    let k = key.object.as_str().as_bytes();
    let start = out.len();
    out.extend_from_slice(&ENTRY_MAGIC.to_le_bytes());
    out.push(class.code());
    out.push(VERSION);
    out.extend_from_slice(&(k.len() as u16).to_le_bytes());
    out.extend_from_slice(&key.offset.to_le_bytes());
    out.extend_from_slice(&key.len.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32c(&[body]).to_le_bytes());
    let header_crc = crc32c(&[&out[start..start + 28], k]);
    out.extend_from_slice(&header_crc.to_le_bytes());
    out.extend_from_slice(k);
    out.extend_from_slice(body);
    out.resize(start + entry_len(key, body.len()), 0);
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

/// The body of an encoded entry, if it is intact and is the entry for `want`.
pub(crate) fn decode_entry<'a>(entry: &'a [u8], want: &BlockKey) -> Option<&'a [u8]> {
    if entry.len() < HEADER || u32_at(entry, 0) != ENTRY_MAGIC || entry[5] != VERSION {
        return None;
    }
    CacheClass::from_code(entry[4])?;
    let key_len = usize::from(u16::from_le_bytes([entry[6], entry[7]]));
    let body_len = u32_at(entry, 20) as usize;
    let key = entry.get(HEADER..HEADER + key_len)?;
    let body = entry.get(HEADER + key_len..HEADER + key_len + body_len)?;
    if crc32c(&[&entry[..28], key]) != u32_at(entry, 28) || crc32c(&[body]) != u32_at(entry, 24) {
        return None;
    }
    let same = key == want.object.as_str().as_bytes()
        && u64_at(entry, 8) == want.offset
        && u32_at(entry, 16) == want.len;
    same.then_some(body)
}

/// One sealed entry, as the index records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IndexItem {
    pub hash: u64,
    pub off: u32,
    pub len: u32,
}

pub(crate) fn encode_index(out: &mut Vec<u8>, items: &[IndexItem]) {
    for i in items {
        out.extend_from_slice(&i.hash.to_le_bytes());
        out.extend_from_slice(&i.off.to_le_bytes());
        out.extend_from_slice(&i.len.to_le_bytes());
    }
}

pub(crate) fn decode_index(bytes: &[u8]) -> Vec<IndexItem> {
    bytes
        .chunks_exact(INDEX_ITEM)
        .map(|c| IndexItem {
            hash: u64_at(c, 0),
            off: u32_at(c, 8),
            len: u32_at(c, 12),
        })
        .collect()
}

/// A sealed region's trailer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Trailer {
    pub seq: u64,
    pub entries_end: u32,
    pub count: u32,
}

pub(crate) fn encode_trailer(t: Trailer, index: &[u8]) -> [u8; TRAILER] {
    let mut out = [0u8; TRAILER];
    out[0..4].copy_from_slice(&TRAILER_MAGIC.to_le_bytes());
    out[4..8].copy_from_slice(&u32::from(VERSION).to_le_bytes());
    out[8..16].copy_from_slice(&t.seq.to_le_bytes());
    out[16..20].copy_from_slice(&t.entries_end.to_le_bytes());
    out[20..24].copy_from_slice(&t.count.to_le_bytes());
    let crc = crc32c(&[&out[..24], index]);
    out[24..28].copy_from_slice(&crc.to_le_bytes());
    out
}

/// The trailer's fields if its magic and version are right; the CRC needs the index too.
pub(crate) fn decode_trailer(b: &[u8]) -> Option<Trailer> {
    if b.len() != TRAILER || u32_at(b, 0) != TRAILER_MAGIC || u32_at(b, 4) != u32::from(VERSION) {
        return None;
    }
    Some(Trailer {
        seq: u64_at(b, 8),
        entries_end: u32_at(b, 16),
        count: u32_at(b, 20),
    })
}

pub(crate) fn trailer_crc_ok(b: &[u8], index: &[u8]) -> bool {
    crc32c(&[&b[..24], index]) == u32_at(b, 24)
}

/// A key for tests.
#[cfg(test)]
pub(crate) fn key(s: &str, offset: u64, len: u32) -> BlockKey {
    BlockKey::new(
        pscale_blob::ObjectKey::new(s).expect("valid test key"),
        offset,
        len,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_and_refuse_any_damage() {
        let k = key("c/sst/7", 65536, 32768);
        let body: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let mut out = vec![0xAA; 3];
        encode_entry(&mut out, &k, CacheClass::Data, &body);
        let e = &out[3..];
        assert_eq!(e.len(), entry_len(&k, body.len()));
        assert_eq!(e.len() % 8, 0);
        assert_eq!(decode_entry(e, &k), Some(&body[..]));
        assert_eq!(
            decode_entry(e, &key("c/sst/7", 65536, 32767)),
            None,
            "another key"
        );
        assert_eq!(
            decode_entry(e, &key("c/sst/8", 65536, 32768)),
            None,
            "another object"
        );
        for at in [0, 4, 5, 9, 20, 30, HEADER + 2, HEADER + 10, e.len() - 9] {
            let mut bad = e.to_vec();
            bad[at] ^= 0x10;
            assert_eq!(decode_entry(&bad, &k), None, "flip at {at}");
        }
        assert_eq!(decode_entry(&e[..HEADER - 1], &k), None);
        assert_eq!(decode_entry(&e[..HEADER + 4], &k), None);
    }

    #[test]
    fn index_and_trailer_round_trip() {
        let items = [
            IndexItem {
                hash: 1,
                off: 0,
                len: 64,
            },
            IndexItem {
                hash: u64::MAX,
                off: 64,
                len: 8,
            },
        ];
        let mut idx = Vec::new();
        encode_index(&mut idx, &items);
        assert_eq!(decode_index(&idx), items);
        let t = Trailer {
            seq: 9,
            entries_end: 72,
            count: 2,
        };
        let b = encode_trailer(t, &idx);
        assert_eq!(decode_trailer(&b), Some(t));
        assert!(trailer_crc_ok(&b, &idx));
        let mut idx2 = idx.clone();
        idx2[3] ^= 1;
        assert!(!trailer_crc_ok(&b, &idx2));
        let mut bad = b;
        bad[0] ^= 1;
        assert_eq!(decode_trailer(&bad), None);
        assert_eq!(decode_trailer(&b[..10]), None);
    }
}
