//! A block's head table ([SST format](../../../../docs/design/sst-format.md) §3): the key head and
//! the position of every entry, so that a point read goes to its entry at once. A block whose
//! table would be large beside its entries, or tell too few keys apart, has none. A file holds
//! only the table's shape: [`fill`] makes it when the block is decoded, from entries that are in
//! the CPU's caches then, so that it costs a file nothing and a write next to nothing.

use super::TRAILER;
use super::find::Point;
use crate::codec::Cursor;
use crate::entry::{Kind, MAX_KEY, MAX_VALUE, cmp_key};
use crate::error::{Error, Result};
use crate::heads::{Heads, MAX_PREFIX, head};
use std::cmp::Ordering;

/// A table is at most one byte to this many of entries: it is there for rows, and takes the
/// place of more rows in a page of the cache. Rows of 20 bytes beside their key still get one.
const SHARE: usize = 10;
/// One key in so many, at most, may have the head of the one before.
const ALIKE: usize = 16;
/// Bytes of an entry's position.
const POSITION: usize = 2;
/// Entries a lookup steps over before it searches the block without the table: neighbours whose
/// heads are equal, or versions of the key too new for it.
const STEPS: usize = 4;
/// Set in the trailer's width while the table is still to be made.
const PLANNED: u8 = 0x80;

/// What a table's shape is chosen from, one per entry.
#[derive(Clone, Copy, Debug)]
pub(super) struct KeySize {
    /// The key's length.
    pub(super) len: u16,
    /// How much it shares with the key before.
    pub(super) common: u16,
}

/// The table a block gets.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shape {
    /// How much every key begins with.
    prefix: usize,
    /// Bytes of a head.
    width: usize,
}

impl Shape {
    /// The most a table takes in a block with `entries` bytes of entries.
    pub(super) fn most(entries: usize) -> usize {
        entries / SHARE
    }

    /// The table's size for `n` entries.
    pub(super) fn size(self, n: usize) -> usize {
        self.prefix + n * (self.width + POSITION)
    }

    /// The narrowest table that tells all but one in [`ALIKE`] of the keys from the one before,
    /// if it is small enough; `bytes` is what the entries take.
    pub(super) fn of(keys: &[KeySize], bytes: usize) -> Option<Shape> {
        let n = keys.len();
        if n < 2 || bytes > usize::from(u16::MAX) {
            return None;
        }
        // Rows too small for any table, before every key is looked at.
        if n * (2 + POSITION) > Shape::most(bytes) {
            return None;
        }
        // In order, all keys share what neighbours do.
        let prefix = keys[1..].iter().map(|k| usize::from(k.common)).min()?;
        let prefix = prefix.min(MAX_PREFIX);
        [2, 4, 8].into_iter().find_map(|width| {
            let shape = Shape { prefix, width };
            if shape.size(n) > Shape::most(bytes) {
                return None;
            }
            // An entry that shares its whole key with the one before is a version of it.
            let alike = keys[1..]
                .iter()
                .filter(|k| k.common < k.len && usize::from(k.common) >= prefix + width);
            (alike.count() * ALIKE <= n).then_some(shape)
        })
    }
}

/// The trailer's part about a table of `n` entries that is still to be made: the entries, the
/// width and the prefix's length.
pub(super) fn planned(shape: Shape, n: usize) -> [u8; 4] {
    let n = (n as u16).to_le_bytes();
    [n[0], n[1], PLANNED | shape.width as u8, shape.prefix as u8]
}

/// How many bytes longer than `stored`, a block as it is stored, its page is: its table.
pub fn room(stored: &[u8]) -> usize {
    match stored.last_chunk() {
        Some(&[n0, n1, width, prefix]) if width & PLANNED != 0 => {
            let (prefix, width) = (usize::from(prefix), usize::from(width & !PLANNED));
            Shape { prefix, width }.size(usize::from(u16::from_le_bytes([n0, n1])))
        }
        _ => 0,
    }
}

/// Makes the table of a block that is stored in the first `stored` bytes of its page, in the
/// [`room`] behind them: a decode hook's last step.
pub fn fill(page: &mut [u8], stored: usize) -> Result<()> {
    let bad = || Error::Corrupt("head table");
    let room = page.len().checked_sub(stored).ok_or_else(bad)?;
    let Some((_, &t)) = page[..stored].split_last_chunk::<TRAILER>() else {
        return Err(Error::Corrupt("block shorter than its trailer"));
    };
    let [r0, r1, r2, r3, n0, n1, width, prefix] = t;
    if self::room(&t) != room || width != 0 && width & PLANNED == 0 {
        return Err(bad());
    }
    if width == 0 {
        return Ok(());
    }
    let (rest, trailer) = page.split_at_mut(page.len() - TRAILER);
    let (core, table) = rest.split_at_mut(stored - TRAILER);
    let restarts = (u32::from_le_bytes([r0, r1, r2, r3]) as usize).checked_mul(4);
    let entries = restarts.and_then(|r| core.len().checked_sub(r));
    let entries = &core[..entries.ok_or_else(bad)?];
    let n = usize::from(u16::from_le_bytes([n0, n1]));
    let width = width & !PLANNED;
    let (positions, heads) = table.split_at_mut(n * POSITION);
    let positions = positions.as_chunks_mut().0;
    let (heads, prefix_to) = heads.split_at_mut(n * usize::from(width));
    let made = match width {
        2 => fill_as::<2>(entries, positions, heads, prefix_to),
        4 => fill_as::<4>(entries, positions, heads, prefix_to),
        8 => fill_as::<8>(entries, positions, heads, prefix_to),
        _ => None,
    };
    trailer.copy_from_slice(&[r0, r1, r2, r3, n0, n1, width, prefix]);
    made.ok_or_else(bad)
}

/// Walks `entries` and writes the position and the `W`-byte head of each, and what all keys begin
/// with. None if they are not as many as the trailer says, or one shares less than the prefix with
/// the key before it and does not begin with it.
fn fill_as<const W: usize>(
    entries: &[u8],
    positions: &mut [[u8; POSITION]],
    heads: &mut [u8],
    prefix: &mut [u8],
) -> Option<()> {
    let p = prefix.len();
    let mut c = Cursor::new(entries);
    // The eight bytes of the last key behind the prefix, zeros past its end.
    let mut last = 0u64;
    let rows = positions.iter_mut().zip(heads.as_chunks_mut::<W>().0);
    for (i, (position, to)) in rows.enumerate() {
        *position = u16::try_from(c.pos()).ok()?.to_le_bytes();
        let shared = c.len(MAX_KEY).ok()?;
        let unshared = c.len(MAX_KEY).ok()?;
        let vlen = c.len(MAX_VALUE).ok()?;
        let suffix = c.take(unshared + (8 + 1) + vlen).ok()?;
        if i == 0 {
            prefix.copy_from_slice(suffix[..unshared].get(..p).filter(|_| shared == 0)?);
        }
        if shared < p && suffix[..unshared].get(..p - shared)? != &prefix[shared..] {
            return None;
        }
        // Of the key's own bytes those before the prefix's end are passed over, and of the head's
        // eight those the key shares with the last one are kept.
        let (skip, kept) = (p.saturating_sub(shared), shared.saturating_sub(p));
        if kept < 8 {
            // A timestamp and a kind follow the key, so eight bytes can be read from its end too.
            let own = u64::from_be_bytes(*suffix.get(skip..)?.first_chunk()?);
            let past = u64::MAX.checked_shr(8 * unshared.checked_sub(skip)? as u32);
            let new = own & !past.unwrap_or(0);
            last = last & !(u64::MAX >> (8 * kept)) | new >> (8 * kept);
        }
        let h = last >> (64 - 8 * W);
        to.copy_from_slice(&h.to_le_bytes()[..W]);
    }
    c.is_empty().then_some(())
}

/// A block's table, borrowed.
#[derive(Clone, Copy, Debug)]
pub(super) struct Table<'a> {
    positions: &'a [[u8; POSITION]],
    heads: Heads<'a>,
    prefix: &'a [u8],
    width: usize,
}

impl<'a> Table<'a> {
    /// Where each entry is.
    #[inline]
    pub(super) fn positions(&self) -> &'a [[u8; POSITION]] {
        self.positions
    }

    /// Splits the table the trailer tells of off the end of `rest`.
    #[inline]
    pub(super) fn split(
        rest: &'a [u8],
        entries: u16,
        width: u8,
        prefix: u8,
    ) -> Result<(&'a [u8], Option<Self>)> {
        let (n, width, prefix) = (
            usize::from(entries),
            usize::from(width),
            usize::from(prefix),
        );
        if (n, width, prefix) == (0, 0, 0) || width & usize::from(PLANNED) != 0 {
            return Ok((rest, None));
        }
        let at = rest.len().checked_sub(prefix + n * (width + POSITION));
        let Some((rest, table)) = at.and_then(|at| rest.split_at_checked(at)) else {
            return Err(Error::Corrupt("head table"));
        };
        let (positions, table) = table.split_at(n * POSITION);
        let (h, prefix) = table.split_at(n * width);
        let Some(heads) = Heads::new(h, width) else {
            return Err(Error::Corrupt("head table"));
        };
        let table = Table {
            positions: positions.as_chunks().0,
            heads,
            prefix,
            width,
        };
        Ok((rest, Some(table)))
    }

    /// The number of the first entry whose head is not below `key`'s, for a key with the block's prefix.
    #[inline]
    pub(super) fn first(&self, key: &[u8]) -> usize {
        self.heads.below(head(key, self.prefix.len(), self.width))
    }

    /// The newest entry of `key` at or below `ts` in the block whose entries are `entries`; none
    /// if the table does not tell. `first` is what [`Table::first`] says of the key, if that was asked.
    #[inline]
    pub(super) fn find(
        &self,
        entries: &'a [u8],
        first: Option<usize>,
        key: &[u8],
        ts: u64,
    ) -> Result<Option<Point<'a>>> {
        let p = self.prefix.len();
        match cmp_key(&key[..key.len().min(p)], self.prefix) {
            Ordering::Less => return Ok(Some(Point::Absent)),
            Ordering::Greater => return Ok(Some(Point::PastEnd)),
            Ordering::Equal => {}
        }
        let (want, told) = (head(key, p, self.width), p + self.width);
        let first = first.unwrap_or_else(|| self.heads.below(want));
        // Whether the entry before is of `key`: then one that adds nothing to it is as well.
        let mut same = false;
        for i in first..first + STEPS {
            match self.heads.get(i) {
                None => return Ok(Some(Point::PastEnd)),
                Some(h) if h != want => return Ok(Some(Point::Absent)),
                Some(_) => {}
            }
            let at = usize::from(u16::from_le_bytes(self.positions[i]));
            let Some(entry) = entries.get(at..) else {
                return Err(Error::Corrupt("head table"));
            };
            let mut c = Cursor::new(entry);
            let shared = c.len(MAX_KEY)?;
            let unshared = c.len(MAX_KEY)?;
            let vlen = c.len(MAX_VALUE)?;
            let suffix = c.take(unshared)?;
            let len = shared + unshared;
            same = same && unshared == 0 && len == key.len();
            if !same {
                // The table tells the key's bytes up to `told`, the entry those from `shared` on.
                if shared > told {
                    return Ok(None);
                }
                let rest = suffix.get(told - shared..).unwrap_or(&[]);
                let order = cmp_key(rest, key.get(told..).unwrap_or(&[]));
                match order.then(len.cmp(&key.len())) {
                    Ordering::Less => continue,
                    Ordering::Equal => same = true,
                    Ordering::Greater => return Ok(Some(Point::Absent)),
                }
            }
            let at = c.u64_be()?;
            if at <= ts {
                let kind = Kind::from_byte(c.u8()?)?;
                let value = c.take(vlen)?;
                return Ok(Some(Point::At {
                    ts: at,
                    kind,
                    value,
                }));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
