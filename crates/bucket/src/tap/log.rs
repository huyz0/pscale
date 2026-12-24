//! Rows and freezes one after another in a few long pieces of memory: a commit copies its rows
//! into place, and allocates nothing for them.

use pscale_clock::Timestamp;

use super::Tapped;
use crate::memtable::Write;

/// What a piece holds, unless one row is larger.
const PIECE: usize = 64 << 10;
/// The timestamp or the freeze's index, and the lengths of the key and the value.
const HEAD: usize = 16;
/// The length of a value that is none, and of the key where a freeze is meant.
const NONE: u32 = u32::MAX;

/// Where a row is: the piece, and how far into it.
pub(super) type Place = (u32, u32);

#[derive(Debug, Default)]
pub(super) struct Log {
    pieces: Vec<Vec<u8>>,
    bytes: usize,
}

/// What `rows` will take.
pub(super) fn size(rows: &[Write]) -> usize {
    let row = |(k, v): &Write| HEAD + k.len() + v.as_ref().map_or(0, |v| v.len());
    rows.iter().map(row).sum()
}

fn len(bytes: &[u8]) -> u32 {
    let len = u32::try_from(bytes.len()).ok().filter(|l| *l != NONE);
    len.expect("a key or value is far shorter than 4 GiB")
}

impl Log {
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn row(&mut self, ts: Timestamp, key: &[u8], value: Option<&[u8]>) -> Place {
        let lens = [len(key), value.map_or(NONE, len)];
        self.push(ts.as_u64(), lens, key, value.unwrap_or_default())
    }

    pub(super) fn freeze(&mut self, index: u64) {
        self.push(index, [NONE; 2], &[], &[]);
    }

    #[inline]
    fn push(&mut self, at: u64, [k, v]: [u32; 2], key: &[u8], value: &[u8]) -> Place {
        let size = HEAD + key.len() + value.len();
        self.bytes += size;
        let room = |p: &Vec<u8>| p.len() + size <= PIECE;
        if !self.pieces.last().is_some_and(room) {
            // The first one grows: most taps are emptied before it is full.
            let whole = if self.pieces.is_empty() { size } else { PIECE };
            self.pieces.push(Vec::with_capacity(whole.max(size)));
        }
        let piece = self.pieces.last_mut().expect("one was just added");
        piece.reserve(size);
        let at_byte = piece.len();
        let mut head = [0; HEAD];
        head[..8].copy_from_slice(&at.to_le_bytes());
        head[8..12].copy_from_slice(&k.to_le_bytes());
        head[12..].copy_from_slice(&v.to_le_bytes());
        piece.extend_from_slice(&head);
        piece.extend_from_slice(key);
        piece.extend_from_slice(value);
        // A piece is shorter than 4 GiB, or has one row; there are fewer than its bytes / 64 KiB.
        (self.pieces.len() as u32 - 1, at_byte as u32)
    }

    /// The row at `place`, which this log gave.
    pub(super) fn at(&self, (piece, from): Place) -> Tapped<'_> {
        let mut rows = Rows(&self.pieces[piece as usize][from as usize..]);
        rows.next().expect("a row is there")
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Tapped<'_>> {
        self.pieces.iter().flat_map(|p| Rows(p))
    }
}

/// What is left of a piece.
struct Rows<'a>(&'a [u8]);

impl<'a> Iterator for Rows<'a> {
    type Item = Tapped<'a>;

    fn next(&mut self) -> Option<Tapped<'a>> {
        let (at, rest) = self.0.split_first_chunk()?;
        let (k, rest) = rest.split_first_chunk()?;
        let (v, rest) = rest.split_first_chunk()?;
        let at = u64::from_le_bytes(*at);
        let [k, v] = [k, v].map(|l| u32::from_le_bytes(*l));
        if k == NONE {
            self.0 = rest;
            return Some(Tapped::Freeze(at));
        }
        let (key, rest) = rest.split_at(k as usize);
        let (value, rest) = rest.split_at(if v == NONE { 0 } else { v as usize });
        self.0 = rest;
        Some(Tapped::Row {
            ts: Timestamp::from_u64(at),
            key,
            value: (v != NONE).then_some(value),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Else each small row would take 64 KiB.
    #[test]
    fn small_rows_share_a_piece() {
        let mut log = Log::default();
        for at in 0..1_000 {
            log.row(Timestamp::from_u64(at), b"key", Some(b"value"));
        }
        assert_eq!(log.bytes(), 1_000 * (HEAD + 8));
        assert_eq!(log.pieces.len(), 1);
        log.row(Timestamp::ZERO, b"key", Some(&[0; PIECE]));
        log.freeze(7);
        assert_eq!(log.pieces.len(), 3);
        assert_eq!(log.iter().count(), 1_002);
    }
}
