//! Long rows walked side by side, a column at a time. Where a value of a row is, only the lengths
//! of the strings before it tell, so a walk of one row after the other waits for memory behind each
//! long string that it jumps over. Here the processor waits for several rows at once.

use super::block::{Block, NULL, Walk, keep};
use super::truncated;
use crate::error::{ExecError, Result};

/// How many rows are walked together.
const ROWS: usize = 16;

/// How many bytes such rows have on average. Shorter ones are in the cache as a whole soon after
/// their start is, and one after the other is faster then.
const LONG: usize = 200;

impl Block {
    /// [`Block::push`] of each row, of long ones several side by side.
    pub(super) fn walk_together<'a>(
        &mut self,
        mut rows: impl ExactSizeIterator<Item = &'a [u8]>,
        places: &mut [u32],
    ) -> Result<()> {
        // Without a wanted column there are no places, and each row is checked all the same.
        let mut each = places.chunks_exact_mut(self.wanted.len().max(1));
        while self.jumps() && rows.len() >= ROWS {
            let mut some: [&[u8]; ROWS] = [&[]; ROWS];
            some.iter_mut().zip(&mut rows).for_each(|(s, r)| *s = r);
            let mut places: [&mut [u32]; ROWS] =
                std::array::from_fn(|_| each.next().unwrap_or_default());
            if some.iter().map(|r| r.len()).sum::<usize>() < ROWS * LONG {
                for (row, places) in some.iter().zip(places) {
                    self.push(row, places)?;
                }
            } else if self.push_together(&some, &mut places).is_none() {
                return Err(self.wrong(&some));
            }
        }
        rows.try_for_each(|row| self.push(row, each.next().unwrap_or_default()))
    }

    /// Whether a walk jumps over a string that is not read then to come to a later column.
    fn jumps(&self) -> bool {
        let before = self
            .walks
            .split_last()
            .map_or(&[][..], |(_, before)| before);
        let read = |w: &Walk| w.is_wanted() && self.strings[w.slot as usize].eager;
        before.iter().any(|w| w.width == 0 && !read(w))
    }

    /// What is wrong with the first of `rows` that is not as it should be.
    fn wrong(&mut self, rows: &[&[u8]]) -> ExecError {
        let mut places = vec![NULL; self.wanted.len()];
        let mut errors = rows.iter().map(|row| self.push(row, &mut places));
        errors.find_map(Result::err).unwrap_or_else(truncated)
    }

    /// Notes where in each of `rows` its wanted columns are, in `places`. `None` if a row is not as
    /// it should be.
    fn push_together(
        &mut self,
        rows: &[&[u8]; ROWS],
        places: &mut [&mut [u32]; ROWS],
    ) -> Option<()> {
        let begin = 2 + self.width.div_ceil(8);
        let mut nulls: [&[u8]; ROWS] = [&[]; ROWS];
        let mut any = 0;
        for (nulls, row) in nulls.iter_mut().zip(rows) {
            let (count, _) = row.split_first_chunk()?;
            if usize::from(u16::from_le_bytes(*count)) != self.width {
                return None;
            }
            *nulls = row.get(2..begin)?;
            any |= nulls.iter().fold(0, |a, b| a | b);
        }
        // Where each row's next column is, but for `skip` bytes that all of them have before it.
        let mut at = [begin; ROWS];
        let mut skip = 0;
        for (i, w) in self.walks.iter().enumerate() {
            let (byte, bit) = (i / 8, i % 8);
            let slot = w.is_wanted().then_some(w.slot as usize);
            let is_null = |r: usize| any != 0 && nulls[r][byte] >> bit & 1 == 1;
            if any == 0 && w.width > 0 {
                if let Some(slot) = slot {
                    let each = places.iter_mut().zip(&at);
                    each.for_each(|(p, at)| p[slot] = (at + skip) as u32);
                }
                skip += w.width as usize;
                continue;
            }
            at.iter_mut().for_each(|at| *at += skip);
            skip = 0;
            if let Some(slot) = slot {
                let mut has = false;
                for (r, p) in places.iter_mut().enumerate() {
                    let null = is_null(r);
                    p[slot] = if null { NULL } else { at[r] as u32 };
                    has |= null;
                }
                self.nulls[slot] |= has;
            }
            if w.width > 0 {
                for (r, at) in at.iter_mut().enumerate() {
                    *at += if is_null(r) { 0 } else { w.width as usize };
                }
                continue;
            }
            let from = at;
            for (r, at) in at.iter_mut().enumerate() {
                if !is_null(r) {
                    let len = rows[r].get(*at..)?.first_chunk()?;
                    *at += 4 + u32::from_le_bytes(*len) as usize;
                }
            }
            if let Some(strings) = slot.map(|s| &mut self.strings[s]).filter(|s| s.eager) {
                for r in 0..ROWS {
                    if !is_null(r) {
                        keep(&mut strings.data, rows[r].get(from[r] + 4..at[r])?);
                    }
                    strings.end().ok()?;
                }
            }
        }
        let whole = self.walks.len() == self.width;
        let fits =
            |(row, at): (&&[u8], &usize)| at + skip == row.len() || !whole && at + skip < row.len();
        rows.iter().zip(&at).all(fits).then_some(())
    }
}
