//! The top index (`SstMeta`), the header and the footer
//! ([SST format](../../../docs/design/sst-format.md) §5 and §7).

use crate::codec::{self, Codec, Cursor, put_bytes, put_varint};
use crate::entry::{MAX_KEY, RangeTombstone};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::zone::MAX_ZONE_COLUMNS;

/// The format version this crate writes and reads.
pub const FORMAT_VERSION: u32 = 1;
/// The magic at both ends of an SST.
pub const MAGIC: &[u8; 8] = b"PSCALSST";
/// Header bytes.
pub const HEADER_LEN: usize = 16;
/// Footer bytes.
pub const FOOTER_LEN: usize = 36;
/// The suffix read that opens an SST from the object alone.
pub const OPEN_SUFFIX: u32 = 16 * 1024;
/// The most range tombstones one SST holds.
pub const MAX_TOMBSTONES: usize = 1024;
/// The most bytes of range tombstones one SST holds.
pub const MAX_TOMBSTONE_BYTES: usize = 64 * 1024;
/// The most key prefix lengths an SST's filters cover.
pub const MAX_PREFIXES: usize = 4;
/// The largest top index this crate decodes.
pub const MAX_TOP_INDEX: usize = 2 * 1024 * 1024;

/// One index partition, as the top index names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPart {
    /// The partition's last block's last user key.
    pub last_key: Vec<u8>,
    /// That block's last timestamp.
    pub last_ts: u64,
    /// Where the partition is.
    pub handle: Handle,
}

/// One filter partition, as the top index names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterPart {
    /// The first user key the filter covers.
    pub first_key: Vec<u8>,
    /// The last user key the filter covers.
    pub last_key: Vec<u8>,
    /// Where the partition is.
    pub handle: Handle,
}

/// The top index: everything needed to read an SST without first reading it. The writer
/// returns it and the manifest stores it, so a hot open makes no request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SstMeta {
    /// The object's length in bytes.
    pub object_len: u64,
    /// Entries, Puts and Deletes.
    pub entries: u64,
    /// Bytes of data block envelopes.
    pub data_bytes: u64,
    /// The smallest user key; empty when there are no entries.
    pub min_key: Vec<u8>,
    /// The largest user key; empty when there are no entries.
    pub max_key: Vec<u8>,
    /// The smallest timestamp of an entry or range tombstone.
    pub min_ts: u64,
    /// The largest timestamp of an entry or range tombstone.
    pub max_ts: u64,
    /// The codec data blocks were written with (a block may still be stored raw).
    pub codec: Codec,
    /// Length of the key prefix no block spans two values of.
    pub boundary_len: u8,
    /// Key prefix lengths the filters also hold.
    pub prefix_lens: Vec<u8>,
    /// Zone-mapped column ids.
    pub zone_cols: Vec<u16>,
    /// Index partitions in key order.
    pub index: Vec<IndexPart>,
    /// Filter partitions in key order.
    pub filters: Vec<FilterPart>,
    /// Range tombstones, sorted by start.
    pub tombstones: Vec<RangeTombstone>,
}

impl SstMeta {
    /// The first byte after the data blocks.
    pub fn data_end(&self) -> u64 {
        HEADER_LEN as u64 + self.data_bytes
    }

    /// True when the SST has point entries.
    pub fn has_entries(&self) -> bool {
        self.entries > 0
    }

    /// The payload of the top index.
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_varint(out, u64::from(FORMAT_VERSION));
        out.extend_from_slice(&self.object_len.to_le_bytes());
        put_varint(out, self.entries);
        put_varint(out, self.data_bytes);
        put_bytes(out, &self.min_key);
        put_bytes(out, &self.max_key);
        out.extend_from_slice(&self.min_ts.to_le_bytes());
        out.extend_from_slice(&self.max_ts.to_le_bytes());
        out.push(self.codec as u8);
        out.push(self.boundary_len);
        put_bytes(out, &self.prefix_lens);
        out.push(self.zone_cols.len() as u8);
        for c in &self.zone_cols {
            out.extend_from_slice(&c.to_le_bytes());
        }
        put_varint(out, self.index.len() as u64);
        for p in &self.index {
            put_bytes(out, &p.last_key);
            out.extend_from_slice(&p.last_ts.to_le_bytes());
            p.handle.encode(out);
        }
        put_varint(out, self.filters.len() as u64);
        for p in &self.filters {
            put_bytes(out, &p.first_key);
            put_bytes(out, &p.last_key);
            p.handle.encode(out);
        }
        put_varint(out, self.tombstones.len() as u64);
        for t in &self.tombstones {
            put_bytes(out, &t.start);
            put_bytes(out, &t.end);
            out.extend_from_slice(&t.ts.to_le_bytes());
        }
    }

    /// Decodes a top index payload.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(buf);
        if c.varint()? != u64::from(FORMAT_VERSION) {
            return Err(Error::Corrupt("unknown format version"));
        }
        let object_len = c.u64()?;
        let entries = c.varint()?;
        let data_bytes = c.varint()?;
        let min_key = c.bytes(MAX_KEY)?.to_vec();
        let max_key = c.bytes(MAX_KEY)?.to_vec();
        let min_ts = c.u64()?;
        let max_ts = c.u64()?;
        let codec = match c.u8()? {
            0 => Codec::None,
            1 => Codec::Lz4,
            2 => Codec::Zstd,
            _ => return Err(Error::Corrupt("codec")),
        };
        let boundary_len = c.u8()?;
        let prefix_lens = c.bytes(MAX_PREFIXES)?.to_vec();
        let nz = usize::from(c.u8()?);
        if nz > MAX_ZONE_COLUMNS {
            return Err(Error::Corrupt("zone columns"));
        }
        let zone_cols = (0..nz).map(|_| c.u16()).collect::<Result<Vec<_>>>()?;
        if data_bytes
            .checked_add(HEADER_LEN as u64 + FOOTER_LEN as u64)
            .is_none_or(|e| e > object_len)
        {
            return Err(Error::Corrupt("data length"));
        }
        // Partitions lie between the data blocks and the footer.
        let (lo, hi) = (
            HEADER_LEN as u64 + data_bytes,
            object_len - FOOTER_LEN as u64,
        );
        let n = c.len(buf.len() / 21)?;
        let mut index = Vec::with_capacity(n);
        for _ in 0..n {
            let last_key = c.bytes(MAX_KEY)?.to_vec();
            index.push(IndexPart {
                last_key,
                last_ts: c.u64()?,
                handle: Handle::decode(&mut c)?.within(lo, hi)?,
            });
        }
        let n = c.len(buf.len() / 14)?;
        let mut filters = Vec::with_capacity(n);
        for _ in 0..n {
            let first_key = c.bytes(MAX_KEY)?.to_vec();
            let last_key = c.bytes(MAX_KEY)?.to_vec();
            filters.push(FilterPart {
                first_key,
                last_key,
                handle: Handle::decode(&mut c)?.within(lo, hi)?,
            });
        }
        let n = c.len(MAX_TOMBSTONES)?;
        let mut tombstones = Vec::with_capacity(n);
        for _ in 0..n {
            let start = c.bytes(MAX_KEY)?.to_vec();
            let end = c.bytes(MAX_KEY)?.to_vec();
            tombstones.push(RangeTombstone {
                start,
                end,
                ts: c.u64()?,
            });
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("top index length"));
        }
        Ok(SstMeta {
            object_len,
            entries,
            data_bytes,
            min_key,
            max_key,
            min_ts,
            max_ts,
            codec,
            boundary_len,
            prefix_lens,
            zone_cols,
            index,
            filters,
            tombstones,
        })
    }

    /// Opens a sealed top index.
    pub fn open(env: &[u8]) -> Result<Self> {
        SstMeta::decode(codec::open(env, MAX_TOP_INDEX)?.bytes())
    }
}

/// The header: magic, version, zero.
pub fn header() -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    h
}

/// The footer: the top index's handle, the object's length, the version, a CRC32C, the magic.
pub fn footer(top: Handle, object_len: u64) -> [u8; FOOTER_LEN] {
    let mut f = [0u8; FOOTER_LEN];
    f[..8].copy_from_slice(&top.offset.to_le_bytes());
    f[8..12].copy_from_slice(&top.len.to_le_bytes());
    f[12..20].copy_from_slice(&object_len.to_le_bytes());
    f[20..24].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    let crc = codec::crc32c(&[&f[..24]]);
    f[24..28].copy_from_slice(&crc.to_le_bytes());
    f[28..].copy_from_slice(MAGIC);
    f
}

/// Decodes and checks a footer: returns the top index handle and the object length.
pub fn parse_footer(f: &[u8]) -> Result<(Handle, u64)> {
    if f.len() != FOOTER_LEN || &f[28..] != MAGIC {
        return Err(Error::Corrupt("footer magic"));
    }
    let mut c = Cursor::new(f);
    let top = Handle::decode(&mut c)?;
    let object_len = c.u64()?;
    let version = c.u32()?;
    if codec::crc32c(&[&f[..24]]) != c.u32()? {
        return Err(Error::Checksum);
    }
    if version != FORMAT_VERSION {
        return Err(Error::Corrupt("unknown format version"));
    }
    let end = top
        .offset
        .checked_add(u64::from(top.len))
        .and_then(|e| e.checked_add(FOOTER_LEN as u64));
    if end != Some(object_len) || top.offset < HEADER_LEN as u64 {
        return Err(Error::Corrupt("footer handle"));
    }
    Ok((top, object_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SstMeta {
        SstMeta {
            object_len: 999,
            entries: 4,
            data_bytes: 500,
            min_key: b"a".to_vec(),
            max_key: b"z".to_vec(),
            min_ts: 1,
            max_ts: 9,
            codec: Codec::Lz4,
            boundary_len: 8,
            prefix_lens: vec![8, 12],
            zone_cols: vec![2, 5],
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
        }
    }

    #[test]
    fn top_index_round_trips() {
        let m = sample();
        let mut out = Vec::new();
        m.encode(&mut out);
        assert_eq!(SstMeta::decode(&out).unwrap(), m);
        assert!(m.has_entries());
        let mut env = Vec::new();
        codec::seal(&mut env, &out, Codec::None, &mut Vec::new());
        assert_eq!(SstMeta::open(&env).unwrap(), m);
        for cut in 0..out.len() {
            assert!(SstMeta::decode(&out[..cut]).is_err(), "cut at {cut}");
        }
        let mut long = out.clone();
        long.push(0);
        assert!(SstMeta::decode(&long).is_err());
        let mut v2 = out.clone();
        v2[0] = 2;
        assert!(SstMeta::decode(&v2).is_err());
    }

    #[test]
    fn footers_check_magic_crc_version_and_handle() {
        let top = Handle {
            offset: 100,
            len: 50,
        };
        let f = footer(top, 186);
        assert_eq!(parse_footer(&f).unwrap(), (top, 186));
        assert_eq!(&header()[..8], MAGIC);
        let mut bad = f;
        bad[30] ^= 1;
        assert!(parse_footer(&bad).is_err());
        let mut bad = f;
        bad[2] ^= 1;
        assert!(matches!(parse_footer(&bad), Err(Error::Checksum)));
        assert!(parse_footer(&footer(top, 187)).is_err());
        assert!(
            parse_footer(&footer(
                Handle {
                    offset: 4,
                    len: 146
                },
                186
            ))
            .is_err()
        );
        assert!(parse_footer(&f[1..]).is_err());
    }
}
