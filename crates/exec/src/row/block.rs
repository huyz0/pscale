//! Many row values read a column at a time. A [`Block`] copies the rows a cursor hands out next
//! to each other, up to the last column anyone wants, and notes where each wanted value is. A
//! column is then decoded by one loop over those places, for all of the rows or for the few that
//! a filter over other columns kept. Strings, and what else has a length, are put with those of
//! their column at once, which is how it holds them.

use super::prefix::Prefix;
use super::step::Step;
use super::{corrupt, truncated, valid_bytes};
use crate::batch::{Bitmap, Column, Values, offset};
use crate::error::Result;
use crate::ops::RowCursor;
use crate::types::Field;
use crate::types::packed::{self, le};

/// Where a null is.
const NULL: u32 = u32::MAX;

/// How many rows are walked a column at a time before [`Prefix`] is made, which costs about as
/// much as they do.
const FEW_ROWS: usize = 64;

/// A string of so many bytes that no one wants is not copied with its row.
const LONG: usize = 64;

/// How a row is walked over one column.
#[derive(Clone, Copy, Debug)]
pub(super) struct Walk {
    /// Its width, 0 for a length and that many bytes.
    pub(super) width: u32,
    /// Which of the wanted columns it is, or [`NULL`].
    slot: u32,
}

impl Walk {
    pub(super) fn is_wanted(self) -> bool {
        self.slot != NULL
    }
}

/// The strings of a wanted column.
#[derive(Debug, Default)]
struct Strings {
    /// Where each row's ends, behind a 0.
    offsets: Vec<u32>,
    data: Vec<u8>,
}

/// Row values of one table, and where their wanted columns are.
#[derive(Debug)]
pub struct Block {
    /// The table's columns.
    width: usize,
    /// Those up to the last wanted one.
    walks: Vec<Walk>,
    /// `(column, step)` of each wanted column.
    wanted: Vec<(usize, Step)>,
    prefix: Prefix,
    /// The rows without their strings.
    data: Vec<u8>,
    /// For each row, where each wanted column starts in `data`; a string is somewhere.
    places: Vec<u32>,
    /// Of each wanted column, if it has strings.
    strings: Vec<Strings>,
    /// How many bytes the rows are.
    bytes: usize,
    /// Whether a wanted column has a null.
    nulls: Vec<bool>,
    rows: usize,
}

impl Block {
    /// It takes no more rows once it holds this many bytes, so that it stays in the processor's
    /// cache and rows of large documents are not kept twice by the thousand.
    pub(super) const FULL: usize = 1 << 18;

    /// A block for rows of `schema`, of which the `wanted` columns will be read.
    pub fn new(schema: &[Field], wanted: &[bool]) -> Block {
        let last = wanted.iter().rposition(|w| *w).map_or(0, |i| i + 1);
        let mut columns = Vec::new();
        let walks = schema.iter().zip(wanted).take(last).enumerate();
        let walks = walks.map(|(i, (f, &keep))| {
            let slot = if keep { columns.len() as u32 } else { NULL };
            if keep {
                columns.push((i, Step::of(f.ty.kind, true)));
            }
            let width = packed::width(f.ty.kind).unwrap_or(0) as u32;
            Walk { width, slot }
        });
        Block {
            width: schema.len(),
            walks: walks.collect(),
            nulls: vec![false; columns.len()],
            strings: columns.iter().map(|_| Strings::default()).collect(),
            bytes: 0,
            wanted: columns,
            prefix: Prefix::default(),
            data: Vec::new(),
            places: Vec::new(),
            rows: 0,
        }
    }

    /// How many rows it holds.
    pub fn len(&self) -> usize {
        self.rows
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Replaces its rows with the next ones of `cursor`, at most `max`; whether the cursor is at
    /// its end.
    pub fn fill(&mut self, cursor: &mut dyn RowCursor, max: usize) -> Result<bool> {
        self.clear();
        while self.rows < max && self.bytes < Self::FULL {
            let Some(row) = cursor.next_row()? else {
                return Ok(true);
            };
            self.push(row)?;
        }
        Ok(false)
    }

    /// Lets go of its rows.
    pub(super) fn clear(&mut self) {
        self.rows = 0;
        self.data.clear();
        self.places.clear();
        self.nulls.fill(false);
        self.bytes = 0;
        for s in &mut self.strings {
            s.data.clear();
            s.offsets.clear();
            s.offsets.push(0);
        }
    }

    /// Notes where `row`'s wanted columns are and keeps its bytes up to the last of them.
    #[inline]
    pub(super) fn push(&mut self, row: &[u8]) -> Result<()> {
        if self.rows == FEW_ROWS && !self.prefix.made {
            self.prefix = Prefix::new(&self.walks);
        }
        let count = row.first_chunk().ok_or_else(truncated)?;
        let count = usize::from(u16::from_le_bytes(*count));
        if count != self.width {
            let have = self.width;
            return Err(corrupt(format!(
                "{count} columns where the table has {have}"
            )));
        }
        self.rows += 1;
        if self.walks.is_empty() {
            return Ok(());
        }
        let mut at = 2 + count.div_ceil(8);
        let nulls = row.get(2..at).ok_or_else(truncated)?;
        // A place in the row, `base` added, is where it is in `data`: less than its length once
        // something was left out, so it wraps.
        let mut base = offset(self.data.len())?;
        let mut copied = 0;
        let first = self.places.len();
        self.places.resize(first + self.wanted.len(), NULL);
        let places = &mut self.places[first..];
        let mut from = 0;
        if self.prefix.cols > 0 {
            // The leading columns by the byte that says which are null.
            let (cols, found) = (self.prefix.cols, self.prefix.found);
            let mask = usize::from(nulls[0]) & ((1 << cols) - 1);
            let offsets = &self.prefix.offsets[mask * (found + 1)..][..found + 1];
            let start = base.wrapping_add(at as u32);
            if mask == 0 {
                places
                    .iter_mut()
                    .zip(&offsets[..found])
                    .for_each(|(p, o)| *p = start + o);
            } else {
                for ((p, &o), null) in places
                    .iter_mut()
                    .zip(&offsets[..found])
                    .zip(&mut self.nulls)
                {
                    *p = o.saturating_add(start);
                    *null |= o == NULL;
                }
            }
            at += offsets[found] as usize;
            from = cols;
        }
        for (i, w) in self.walks.iter().enumerate().skip(from) {
            if nulls[i / 8] >> (i % 8) & 1 == 1 {
                if w.is_wanted() {
                    let slot = w.slot as usize;
                    self.nulls[slot] = true;
                    if w.width == 0 {
                        self.strings[slot].end()?;
                    }
                }
                continue;
            }
            if w.is_wanted() {
                places[w.slot as usize] = base.wrapping_add(at as u32);
            }
            if w.width > 0 {
                at += w.width as usize;
                continue;
            }
            let len = row.get(at..).and_then(|b| b.first_chunk());
            let size = 4 + u32::from_le_bytes(*len.ok_or_else(truncated)?) as usize;
            if w.is_wanted() || size >= LONG {
                if w.is_wanted() {
                    let value = row.get(at + 4..at + size).ok_or_else(truncated)?;
                    let strings = &mut self.strings[w.slot as usize];
                    keep(&mut strings.data, value);
                    strings.end()?;
                }
                if copied < at {
                    keep(&mut self.data, &row[copied..at]);
                }
                copied = at + size;
                base = base.wrapping_sub(size as u32);
            }
            at += size;
        }
        let kept = row.get(copied..at).ok_or_else(truncated)?;
        if self.walks.len() == count && at < row.len() {
            let more = row.len() - at;
            return Err(corrupt(format!("{more} bytes past the last column")));
        }
        keep(&mut self.data, kept);
        self.bytes += at;
        Ok(())
    }

    /// Replaces what `cols`, the table's columns, hold with the values of those that `which`
    /// chooses among the wanted ones: of every row, or of `rows` alone. A column is read once.
    pub fn read(
        &mut self,
        cols: &mut [Column],
        rows: Option<&[u32]>,
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        for slot in 0..self.wanted.len() {
            let (i, step) = self.wanted[slot];
            if !which(i) {
                continue;
            }
            if let Values::Bytes { offsets, data } = &mut cols[i].values {
                self.strings[slot].give(rows, offsets, data)?;
            }
            let stride = self.wanted.len();
            match rows {
                None => {
                    let places = self.places.iter().skip(slot).step_by(stride).copied();
                    self.column(slot, step, places, &mut cols[i])?;
                }
                Some(rows) => {
                    let places = rows
                        .iter()
                        .map(|&r| self.places[r as usize * stride + slot]);
                    self.column(slot, step, places, &mut cols[i])?;
                }
            }
        }
        Ok(())
    }

    fn column(
        &self,
        slot: usize,
        step: Step,
        places: impl Iterator<Item = u32> + Clone,
        out: &mut Column,
    ) -> Result<()> {
        let null = self.nulls[slot];
        match (null, &mut out.validity) {
            (true, v) => v
                .get_or_insert_with(Bitmap::default)
                .refill(places.clone().map(|p| p != NULL)),
            // A bitmap that is there keeps its buffer.
            (false, Some(v)) => {
                v.clear();
                v.extend_set(places.clone().count());
            }
            (false, None) => {}
        }
        let data = &self.data[..];
        macro_rules! fixed {
            ($out:expr, $n:literal, |$b:ident| $value:expr) => {{
                let value = |p: u32| {
                    let $b: [u8; $n] = le(&data[p as usize..]);
                    $value
                };
                $out.clear();
                if null {
                    let or_default = |p| {
                        if p == NULL {
                            Default::default()
                        } else {
                            value(p)
                        }
                    };
                    $out.extend(places.map(or_default));
                } else {
                    $out.extend(places.map(value));
                }
            }};
        }
        match (step, &mut out.values) {
            (Step::Bool, Values::Bool(o)) => {
                fixed!(o, 1, |b| b[0]);
                if o.iter().any(|b| *b > 1) {
                    return Err(corrupt("a boolean byte past 1".into()));
                }
            }
            (Step::I16, Values::I16(o)) => fixed!(o, 2, |b| i16::from_le_bytes(b)),
            (Step::I32, Values::I32(o)) => fixed!(o, 4, |b| i32::from_le_bytes(b)),
            (Step::I64, Values::I64(o)) => fixed!(o, 8, |b| i64::from_le_bytes(b)),
            (Step::Mac, Values::I64(o)) => {
                fixed!(o, 8, |b| i64::from_le_bytes(b));
                if o.iter().any(|x| x >> 48 != 0) {
                    return Err(corrupt("a network address past 48 bits".into()));
                }
            }
            (Step::Char, Values::I64(o)) => fixed!(o, 1, |b| i64::from(b[0])),
            (Step::F64, Values::F64(o)) => fixed!(o, 8, |b| f64::from_le_bytes(b)),
            (Step::F32, Values::F32(o)) => fixed!(o, 4, |b| f32::from_le_bytes(b)),
            (Step::Oid, Values::I64(o)) => fixed!(o, 4, |b| i64::from(u32::from_le_bytes(b))),
            (Step::Uuid, Values::U128(o)) => fixed!(o, 16, |b| u128::from_be_bytes(b)),
            (Step::TimeTz, Values::U128(o)) => fixed!(o, 12, |b| packed::timetz(&b).key()),
            (Step::Interval, Values::Interval(o)) => fixed!(o, 16, |b| packed::interval(&b)),
            (Step::Numeric, Values::Numeric(o)) => fixed!(o, 18, |b| packed::numeric(&b)),
            (_, Values::Bytes { offsets, data: o }) => {
                if !(matches!(step, Step::Bytea)
                    || matches!(step, Step::Bytes) && all_utf8(offsets, o))
                {
                    for (w, p) in offsets.windows(2).zip(places) {
                        if p != NULL {
                            valid_bytes(step, &o[w[0] as usize..w[1] as usize])?;
                        }
                    }
                }
            }
            _ => return Err(corrupt("a column of another type".into())),
        }
        Ok(())
    }
}

impl Strings {
    /// Ends a row's.
    #[inline]
    fn end(&mut self) -> Result<()> {
        self.offsets.push(offset(self.data.len())?);
        Ok(())
    }

    /// Makes those of `rows`, or all, what `offsets` and `data` hold.
    fn give(
        &mut self,
        rows: Option<&[u32]>,
        offsets: &mut Vec<u32>,
        data: &mut Vec<u8>,
    ) -> Result<()> {
        let Some(rows) = rows else {
            std::mem::swap(offsets, &mut self.offsets);
            std::mem::swap(data, &mut self.data);
            return Ok(());
        };
        offsets.clear();
        offsets.push(0);
        data.clear();
        for &r in rows {
            let (from, to) = (self.offsets[r as usize], self.offsets[r as usize + 1]);
            data.extend_from_slice(&self.data[from as usize..to as usize]);
            offsets.push(offset(data.len())?);
        }
        Ok(())
    }
}

/// Whether strings that lie one after the other are all UTF-8, looked at together.
fn all_utf8(offsets: &[u32], data: &[u8]) -> bool {
    let whole = |s: &str| offsets.iter().all(|&at| s.is_char_boundary(at as usize));
    data.is_ascii() || std::str::from_utf8(data).is_ok_and(whole)
}

/// Appends bytes to a buffer that no budget counts: it grows by a quarter, not to twice its size.
#[inline]
pub(super) fn keep(data: &mut Vec<u8>, bytes: &[u8]) {
    if data.capacity() - data.len() < bytes.len() {
        data.reserve_exact(bytes.len().max(data.len() / 4).max(1 << 13));
    }
    data.extend_from_slice(bytes);
}
