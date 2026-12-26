//! The mark that a table's or an index's rows are over (decision OQ-101): an entry whose key is their
//! prefix alone, `db_id ‖ table_id ‖ index_id`, and so the first of theirs in every file and merge.
//!
//! Numbers of tables and indexes are not given twice, so whatever the prefix has at or below the
//! mark's timestamp is dead to every snapshot from it on, what the same commit wrote included. Reads
//! do not look for marks: who sees the drop asks for none of the rows.

use crate::entry::{EntryRef, Kind};

/// Bytes of a prefix.
pub const PREFIX: usize = 16;

/// What a mark's value begins with. No row has such a key; this tells it from one all the same.
const TAG: [u8; 4] = *b"over";

/// The value of a mark for about `rows` rows: the number says only how soon a merge is worth it. `gone`
/// if their table is over with them, so that nobody writes to it any more.
pub fn value(rows: u32, gone: bool) -> [u8; 9] {
    let mut out = [0; 9];
    out[..4].copy_from_slice(&TAG);
    out[4..8].copy_from_slice(&rows.to_le_bytes());
    out[8] = gone.into();
    out
}

/// Whether `value` is that of a mark whose table is over too.
pub fn is_gone(value: &[u8]) -> bool {
    value.len() == 9 && value.starts_with(&TAG) && value[8] == 1
}

/// About how many rows are over by `e`, if it is a mark.
#[inline]
pub fn rows(e: &EntryRef<'_>) -> Option<u32> {
    if e.key.len() != PREFIX || e.kind != Kind::Put {
        return None;
    }
    let (tag, rows) = e.value.split_first_chunk::<4>()?;
    let (rows, gone) = rows.split_first_chunk::<4>()?;
    (*tag == TAG && gone.len() == 1).then(|| u32::from_le_bytes(*rows))
}

/// The last mark of a walk over entries in file order.
#[derive(Clone, Copy, Debug)]
pub struct Last {
    /// Its key.
    pub prefix: [u8; PREFIX],
    /// Its timestamp.
    pub ts: u64,
}

impl Last {
    /// The mark that `e` is.
    pub fn of(e: &EntryRef<'_>) -> Self {
        let prefix = e.key.try_into().expect("a mark's key");
        Last { prefix, ts: e.ts }
    }

    /// Whether `e` is a row that is over by it.
    #[inline]
    pub fn ends(&self, e: &EntryRef<'_>) -> bool {
        e.key.len() > PREFIX && e.ts <= self.ts && e.key.starts_with(&self.prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put<'a>(key: &'a [u8], ts: u64, value: &'a [u8]) -> EntryRef<'a> {
        let kind = Kind::Put;
        EntryRef {
            key,
            ts,
            kind,
            value,
        }
    }

    #[test]
    fn a_mark_is_told_from_rows() {
        let v = value(70_000, false);
        assert!(!is_gone(&v));
        assert!(is_gone(&value(70_000, true)));
        assert!(!is_gone(b"overrows\x02") && !is_gone(b"ovenrows\x01") && !is_gone(b"over\x01"));
        assert_eq!(rows(&put(&[7; 16], 1, &v)), Some(70_000));
        assert_eq!(rows(&put(&[7; 15], 1, &v)), None);
        assert_eq!(rows(&put(&[7; 17], 1, &v)), None);
        assert_eq!(rows(&put(&[7; 16], 1, &v[..8])), None);
        assert_eq!(rows(&put(&[7; 16], 1, b"")), None);
        assert_eq!(rows(&put(&[7; 16], 1, b"ovenrows\0")), None);
        let deleted = EntryRef {
            kind: Kind::Delete,
            ..put(&[7; 16], 1, &v)
        };
        assert_eq!(rows(&deleted), None);
    }

    #[test]
    fn a_mark_ends_the_rows_behind_its_prefix_up_to_its_commit() {
        let v = value(1, true);
        let mark = Last::of(&put(&[7; 16], 5, &v));
        let mut key = [7; 17];
        assert!(mark.ends(&put(&key, 4, b"x")));
        assert!(mark.ends(&put(&key, 5, b"x")), "of the same commit");
        assert!(!mark.ends(&put(&key, 6, b"x")));
        assert!(!mark.ends(&put(&[7; 16], 4, b"x")), "the mark itself");
        key[15] = 8;
        assert!(!mark.ends(&put(&key, 4, b"x")));
    }
}
