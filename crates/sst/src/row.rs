//! One database's row of an SST's directory ([SST format](../../../docs/design/sst-format.md) §7).

use crate::bound::Bound;
use crate::codec::{Cursor, put_varint};
use crate::entry::{EntryRef, Kind};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::SMALL_REGION;
use crate::over;

/// The least bytes of one directory row: three fixed fields of 8, the flags, and seven varints.
pub const ROW_LEN: usize = 3 * 8 + 1 + 7;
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

/// How many of a database's entries in one SST a merge may drop, and how many rows of other SSTs
/// they hide. Counts stop at `u32::MAX`. Range tombstones and what they cover are not in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Every entry.
    pub entries: u32,
    /// Those that no read needs once every snapshot is above them and no older SST is left out:
    /// deletes, versions with a newer one of the same key in this SST, marks and what is over by one here.
    pub dead: u32,
    /// Keys whose oldest entry here is a delete: it was made for a row in an older SST. And of the
    /// rows that a mark says are over ([`crate::over`]), those that are not in this SST.
    pub hides: u32,
}

/// A mark that a writer passed, and how many of the rows it is for were not here yet.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ended {
    by: over::Last,
    left: u32,
}

impl Counts {
    /// Counts what is dead of an entry in file order, all but the first put of a key: `new_key` if the one before it is
    /// of another key, else that one is `newer`, of the same key. The writer counts `entries`.
    pub(crate) fn dead(&mut self, kind: Kind, new_key: bool, newer: Kind) {
        let deleted = kind == Kind::Delete;
        // The entry before was not its key's oldest.
        if !new_key && newer == Kind::Delete {
            self.hides = self.hides.saturating_sub(1);
        }
        self.hides = self.hides.saturating_add(u32::from(deleted));
        self.dead = self.dead.saturating_add(u32::from(deleted || !new_key));
    }

    /// Counts `e` if it is a mark, or a row that is over by the `last` one. False if it is neither.
    pub(crate) fn over(
        &mut self,
        last: &mut Option<Ended>,
        e: &EntryRef<'_>,
        new_key: bool,
    ) -> bool {
        if let Some(rows) = over::rows(e).filter(|_| new_key) {
            self.hides = self.hides.saturating_add(rows);
            let by = over::Last::of(e);
            *last = Some(Ended { by, left: rows });
        } else if let Some(m) = last.as_mut().filter(|m| m.by.ends(e)) {
            if new_key && m.left > 0 {
                m.left -= 1;
                self.hides -= 1;
            }
        } else {
            return false;
        }
        self.dead = self.dead.saturating_add(1);
        true
    }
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
    /// What of it a merge may drop.
    pub counts: Counts,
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

    /// Bytes of its data.
    pub fn data_len(&self) -> u64 {
        self.data_end - self.data_start
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.db_id.to_be_bytes());
        out.extend_from_slice(&self.data_start.to_le_bytes());
        out.extend_from_slice(&self.meta_start.to_le_bytes());
        out.push(self.flags);
        put_varint(out, self.data_len());
        let Counts {
            entries,
            dead,
            hides,
        } = self.counts;
        for v in [
            self.key_version,
            self.meta_len,
            self.section_len,
            entries,
            dead,
            hides,
        ] {
            put_varint(out, u64::from(v));
        }
    }

    pub(crate) fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        let (db_id, data_start, meta_start) = (c.u64_be()?, c.u64()?, c.u64()?);
        let flags = c.u8()?;
        let data_end = data_start
            .checked_add(c.varint()?)
            .ok_or(Error::Corrupt("data length"))?;
        let mut short =
            || u32::try_from(c.varint()?).map_err(|_| Error::Corrupt("a directory row's number"));
        let (key_version, meta_len, section_len) = (short()?, short()?, short()?);
        let counts = Counts {
            entries: short()?,
            dead: short()?,
            hides: short()?,
        };
        // One mark hides any number of rows, but nothing is hidden without a dead entry.
        if counts.dead > counts.entries || (counts.dead == 0 && counts.hides > 0) {
            return Err(Error::Corrupt("a directory row's counts"));
        }
        Ok(DbRow {
            db_id,
            key_version,
            data_start,
            data_end,
            meta_start,
            meta_len,
            section_len,
            flags,
            counts,
            large: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_len_is_the_least_a_row_takes() {
        let least = DbRow {
            db_id: 0,
            key_version: 0,
            data_start: 0,
            data_end: 0,
            meta_start: 0,
            meta_len: 0,
            section_len: 0,
            flags: 0,
            counts: Counts::default(),
            large: None,
        };
        let mut out = Vec::new();
        least.encode(&mut out);
        assert_eq!(out.len(), ROW_LEN);
    }
}
