//! The directory, the database sections, the header and the footer
//! ([SST format](../../../docs/design/sst-format.md) §5 and §7, decision OQ-48).
//!
//! The directory is in clear and holds only ids, lengths, timestamps and handles; everything
//! derived from keys (fences, filter bounds, key ranges, range tombstones) is in a sealed
//! [`DbSection`] per database.

use crate::bound::Bound;
use crate::codec::{Codec, Cursor, crc32c, put_bytes, put_varint};
use crate::crypt::{Keyring, MAC_LEN};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::zone::MAX_ZONE_COLUMNS;

pub use crate::footer::{footer, header, parse_footer};
pub use crate::section::{DbSection, FilterPart, IndexPart};

/// The format version this crate writes and reads; no bucket that is kept holds an earlier one, and they
/// are refused.
pub const FORMAT_VERSION: u32 = 4;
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
/// The largest directory, database section or manifest entry this crate decodes.
pub const MAX_TOP_INDEX: usize = 2 * 1024 * 1024;
/// Bytes of the database id at the front of every key.
pub const DB_LEN: u8 = 8;
/// A database whose metadata region is at most this many bytes is small: one read fetches it.
pub const SMALL_REGION: u32 = 64 * 1024;
/// Bytes of one directory row.
pub const ROW_LEN: usize = 8 + 4 + 8 + 8 + 8 + 4 + 4 + 1;
/// Row flag: the database has range tombstones in this SST.
pub const ROW_TOMBSTONES: u8 = 1;

/// A large database's extras that the manifest carries: its key range and its sealed section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Large {
    /// The database's first key in the SST (role `SstStart`).
    pub start: Bound,
    /// The database's last key in the SST (role `SstEnd`).
    pub end: Bound,
    /// The sealed section, as stored in the object.
    pub section: Vec<u8>,
}

/// One database's row of the directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbRow {
    /// The database.
    pub db_id: u64,
    /// The key version its sections are sealed under.
    pub key_version: u32,
    /// Its first data byte.
    pub data_start: u64,
    /// The first byte after its data.
    pub data_end: u64,
    /// Its metadata region: index partitions, filter partitions, then its section.
    pub meta_start: u64,
    /// The region's length.
    pub meta_len: u32,
    /// The section's length, the region's last bytes.
    pub section_len: u32,
    /// [`ROW_TOMBSTONES`] or 0.
    pub flags: u8,
    /// For a large database, what the manifest carries; never in the object's directory.
    pub large: Option<Large>,
}

impl DbRow {
    /// The whole metadata region.
    pub fn region(&self) -> Handle {
        Handle {
            offset: self.meta_start,
            len: self.meta_len,
        }
    }

    /// The database section.
    pub fn section(&self) -> Handle {
        Handle {
            offset: self.meta_start + u64::from(self.meta_len - self.section_len),
            len: self.section_len,
        }
    }

    /// True when one read fetches the region.
    pub fn is_small(&self) -> bool {
        self.meta_len <= SMALL_REGION
    }

    /// True when the database has range tombstones here.
    pub fn has_tombstones(&self) -> bool {
        self.flags & ROW_TOMBSTONES != 0
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.db_id.to_be_bytes());
        out.extend_from_slice(&self.key_version.to_le_bytes());
        out.extend_from_slice(&self.data_start.to_le_bytes());
        out.extend_from_slice(&self.data_end.to_le_bytes());
        out.extend_from_slice(&self.meta_start.to_le_bytes());
        out.extend_from_slice(&self.meta_len.to_le_bytes());
        out.extend_from_slice(&self.section_len.to_le_bytes());
        out.push(self.flags);
    }

    fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(DbRow {
            db_id: c.u64_be()?,
            key_version: c.u32()?,
            data_start: c.u64()?,
            data_end: c.u64()?,
            meta_start: c.u64()?,
            meta_len: c.u32()?,
            section_len: c.u32()?,
            flags: c.u8()?,
            large: None,
        })
    }
}

/// An SST's directory and what the manifest keeps with it: everything needed to find a
/// database's sections without reading the object. The writer returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SstMeta {
    /// The SST's id: its object name and the input of its keys.
    pub sst_id: u128,
    /// The object's length in bytes.
    pub object_len: u64,
    /// Entries, Puts and Deletes.
    pub entries: u64,
    /// Bytes of data block envelopes.
    pub data_bytes: u64,
    /// The smallest timestamp of an entry or range tombstone.
    pub min_ts: u64,
    /// The largest timestamp of an entry or range tombstone.
    pub max_ts: u64,
    /// The codec data blocks were written with (a block may still be stored raw).
    pub codec: Codec,
    /// Length of the key prefix no block spans two values of.
    pub boundary_len: u8,
    /// Length of the database id at the front of every key.
    pub db_len: u8,
    /// Key prefix lengths the filters also hold.
    pub prefix_lens: Vec<u8>,
    /// Zone-mapped column ids.
    pub zone_cols: Vec<u16>,
    /// One row per database, in `db_id` order.
    pub dbs: Vec<DbRow>,
    /// The directory's MAC.
    pub mac: [u8; MAC_LEN],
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

    /// The row of `db_id`, if the SST holds that database.
    pub fn row(&self, db_id: u64) -> Option<&DbRow> {
        self.dbs
            .binary_search_by_key(&db_id, |r| r.db_id)
            .ok()
            .map(|i| &self.dbs[i])
    }

    /// The directory payload, as stored in the object and MAC'd.
    pub fn encode_directory(&self, out: &mut Vec<u8>) {
        put_varint(out, u64::from(FORMAT_VERSION));
        out.extend_from_slice(&self.sst_id.to_le_bytes());
        out.extend_from_slice(&self.object_len.to_le_bytes());
        put_varint(out, self.entries);
        put_varint(out, self.data_bytes);
        out.extend_from_slice(&self.min_ts.to_le_bytes());
        out.extend_from_slice(&self.max_ts.to_le_bytes());
        out.push(self.codec as u8);
        out.push(self.boundary_len);
        out.push(self.db_len);
        put_bytes(out, &self.prefix_lens);
        out.push(self.zone_cols.len() as u8);
        for c in &self.zone_cols {
            out.extend_from_slice(&c.to_le_bytes());
        }
        put_varint(out, self.dbs.len() as u64);
        for r in &self.dbs {
            r.encode(out);
        }
    }

    /// The directory envelope: `payload ‖ mac ‖ crc32c`.
    pub fn directory_envelope(&self, out: &mut Vec<u8>) {
        let start = out.len();
        self.encode_directory(out);
        out.extend_from_slice(&self.mac);
        let crc = crc32c(&[&out[start..]]);
        out.extend_from_slice(&crc.to_le_bytes());
    }

    /// Decodes a directory payload. Rows are checked against the object's layout; `large` is
    /// left empty.
    pub fn decode_directory(buf: &[u8], mac: [u8; MAC_LEN]) -> Result<Self> {
        let mut c = Cursor::new(buf);
        if c.varint()? != u64::from(FORMAT_VERSION) {
            return Err(Error::Corrupt("unknown format version"));
        }
        let sst_id = u128::from_le_bytes(c.take(16)?.try_into().expect("16 bytes"));
        let object_len = c.u64()?;
        let entries = c.varint()?;
        let data_bytes = c.varint()?;
        let min_ts = c.u64()?;
        let max_ts = c.u64()?;
        let codec = Codec::from_byte(c.u8()?)?;
        let boundary_len = c.u8()?;
        let db_len = c.u8()?;
        if db_len != DB_LEN || boundary_len < db_len {
            return Err(Error::Corrupt("database id length"));
        }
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
        let (data_lo, data_hi) = (HEADER_LEN as u64, HEADER_LEN as u64 + data_bytes);
        let meta_hi = object_len - FOOTER_LEN as u64;
        let n = c.len(buf.len() / ROW_LEN)?;
        let mut dbs: Vec<DbRow> = Vec::with_capacity(n);
        let (mut data_at, mut meta_at) = (data_lo, data_hi);
        for _ in 0..n {
            let r = DbRow::decode(&mut c)?;
            let meta_end = r.meta_start.checked_add(u64::from(r.meta_len));
            let ok = dbs.last().is_none_or(|p| p.db_id < r.db_id)
                && r.data_start >= data_at
                && r.data_start <= r.data_end
                && r.data_end <= data_hi
                && r.meta_start >= meta_at
                && meta_end.is_some_and(|e| e <= meta_hi)
                && r.section_len > 0
                && r.section_len <= r.meta_len;
            if !ok {
                return Err(Error::Corrupt("directory row out of order or bounds"));
            }
            data_at = r.data_end;
            meta_at = meta_end.expect("checked");
            dbs.push(r);
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("directory length"));
        }
        Ok(SstMeta {
            sst_id,
            object_len,
            entries,
            data_bytes,
            min_ts,
            max_ts,
            codec,
            boundary_len,
            db_len,
            prefix_lens,
            zone_cols,
            dbs,
            mac,
        })
    }

    /// Checks a directory envelope's CRC and MAC, then decodes it.
    pub fn open_directory(env: &[u8], keys: &dyn Keyring) -> Result<Self> {
        if env.len() < MAC_LEN + 4 {
            return Err(Error::Corrupt("directory shorter than its trailer"));
        }
        let (body, crc) = env.split_at(env.len() - 4);
        if crc32c(&[body]) != u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]) {
            return Err(Error::Checksum);
        }
        let (payload, mac) = body.split_at(body.len() - MAC_LEN);
        let mac: [u8; MAC_LEN] = mac.try_into().expect("16 bytes");
        let m = SstMeta::decode_directory(payload, mac)?;
        if keys.directory_mac(m.sst_id, payload)? != mac {
            return Err(Error::Crypto);
        }
        Ok(m)
    }

    /// The manifest's form: the directory payload, its MAC, then each large database's key
    /// range and sealed section by row number.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let mut dir = Vec::new();
        self.encode_directory(&mut dir);
        put_bytes(out, &dir);
        out.extend_from_slice(&self.mac);
        let large: Vec<_> = self
            .dbs
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.large.as_ref().map(|l| (i, l)))
            .collect();
        put_varint(out, large.len() as u64);
        for (i, l) in large {
            put_varint(out, i as u64);
            l.start.encode(out);
            l.end.encode(out);
            put_bytes(out, &l.section);
        }
    }

    /// Decodes the manifest's form. The MAC is kept, not checked: the manifest's own MAC
    /// authenticates it, and a pinned entry may hold only some rows.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(buf);
        let dir = c.bytes(MAX_TOP_INDEX)?;
        let mac: [u8; MAC_LEN] = c.take(MAC_LEN)?.try_into().expect("16 bytes");
        let mut m = SstMeta::decode_directory(dir, mac)?;
        let n = c.len(m.dbs.len())?;
        let mut last = None;
        for _ in 0..n {
            let i = usize::try_from(c.varint()?).map_err(|_| Error::Corrupt("row number"))?;
            if i >= m.dbs.len() || last.is_some_and(|l| l >= i) {
                return Err(Error::Corrupt("large row number"));
            }
            last = Some(i);
            let start = Bound::decode(&mut c)?;
            let end = Bound::decode(&mut c)?;
            let section = c.bytes(MAX_TOP_INDEX)?.to_vec();
            if section.len() != m.dbs[i].section_len as usize {
                return Err(Error::Corrupt("large section length"));
            }
            m.dbs[i].large = Some(Large {
                start,
                end,
                section,
            });
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("manifest SST entry length"));
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestKeys;

    fn sample() -> SstMeta {
        SstMeta {
            sst_id: 42,
            object_len: 2000,
            entries: 4,
            data_bytes: 500,
            min_ts: 1,
            max_ts: 9,
            codec: Codec::Lz4,
            boundary_len: 12,
            db_len: 8,
            prefix_lens: vec![8, 12],
            zone_cols: vec![2, 5],
            dbs: vec![
                DbRow {
                    db_id: 3,
                    key_version: 1,
                    data_start: 16,
                    data_end: 300,
                    meta_start: 516,
                    meta_len: 200,
                    section_len: 60,
                    flags: 0,
                    large: None,
                },
                DbRow {
                    db_id: 9,
                    key_version: 2,
                    data_start: 300,
                    data_end: 516,
                    meta_start: 716,
                    meta_len: 300,
                    section_len: 3,
                    flags: ROW_TOMBSTONES,
                    large: None,
                },
            ],
            mac: [0; MAC_LEN],
        }
    }

    #[test]
    fn directories_round_trip_and_check_their_mac() {
        let keys = TestKeys::new();
        let mut m = sample();
        let mut p = Vec::new();
        m.encode_directory(&mut p);
        m.mac = keys.directory_mac(m.sst_id, &p).unwrap();
        let mut env = Vec::new();
        m.directory_envelope(&mut env);
        assert_eq!(SstMeta::open_directory(&env, &keys).unwrap(), m);
        assert_eq!(m.row(9).unwrap().section().offset, 1013);
        assert!(m.row(4).is_none());
        assert!(m.row(9).unwrap().has_tombstones() && m.row(3).unwrap().is_small());
        for cut in 0..p.len() {
            assert!(
                SstMeta::decode_directory(&p[..cut], m.mac).is_err(),
                "cut at {cut}"
            );
        }
        // A forged row with a fixed-up CRC fails the MAC.
        let mut forged = m.clone();
        forged.dbs.pop();
        let mut env2 = Vec::new();
        forged.directory_envelope(&mut env2);
        assert!(matches!(
            SstMeta::open_directory(&env2, &keys),
            Err(Error::Crypto)
        ));
        let mut bad = env.clone();
        bad[3] ^= 1;
        assert!(matches!(
            SstMeta::open_directory(&bad, &keys),
            Err(Error::Checksum)
        ));
        assert!(SstMeta::open_directory(&env[..10], &keys).is_err());
    }

    #[test]
    fn rows_out_of_order_or_bounds_are_refused() {
        let base = sample();
        let cases: [fn(&mut SstMeta); 6] = [
            |m| m.dbs[1].db_id = 3,
            |m| m.dbs[1].data_start = 100,
            |m| m.dbs[1].data_end = 600,
            |m| m.dbs[1].meta_start = 600,
            |m| m.dbs[1].meta_len = 2000,
            |m| m.dbs[1].section_len = 0,
        ];
        for (i, f) in cases.iter().enumerate() {
            let mut m = base.clone();
            f(&mut m);
            let mut p = Vec::new();
            m.encode_directory(&mut p);
            assert!(SstMeta::decode_directory(&p, m.mac).is_err(), "case {i}");
        }
        let mut m = base.clone();
        m.db_len = 4;
        let mut p = Vec::new();
        m.encode_directory(&mut p);
        assert!(SstMeta::decode_directory(&p, m.mac).is_err());
        let mut p = Vec::new();
        base.encode_directory(&mut p);
        p[0] = 1;
        assert!(
            SstMeta::decode_directory(&p, base.mac).is_err(),
            "v1 refused"
        );
    }

    #[test]
    fn manifest_form_carries_large_rows() {
        let keys = TestKeys::new();
        let mut m = sample();
        let mut k = 9u64.to_be_bytes().to_vec();
        k.extend_from_slice(b"0123456789abcdef");
        m.dbs[1].large = Some(Large {
            start: Bound::seal(&k, crate::bound::Role::SstStart, &keys).unwrap(),
            end: Bound::seal(&k, crate::bound::Role::SstEnd, &keys).unwrap(),
            section: vec![1, 2, 3],
        });
        let mut out = Vec::new();
        m.encode(&mut out);
        assert_eq!(SstMeta::decode(&out).unwrap(), m);
        for cut in 0..out.len() {
            assert!(SstMeta::decode(&out[..cut]).is_err(), "cut at {cut}");
        }
        let mut long = out.clone();
        long.push(0);
        assert!(SstMeta::decode(&long).is_err());
    }
}
