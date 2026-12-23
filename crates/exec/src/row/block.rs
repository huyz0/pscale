//! Many row values read a column at a time. A [`Block`] walks rows that lie wherever their cursor
//! keeps them and notes where each wanted value is. A column is then decoded by one loop over
//! those places, for all of the rows or for the few that a filter over other columns kept. Nothing
//! of a row is copied but the values, straight into their column.

use std::cell::Cell;
use std::sync::Arc;

use super::fields::{Fields, Seen};
use super::prefix::Prefix;
use super::step::Step;
use super::{corrupt, truncated, valid_bytes};
use crate::batch::{Bitmap, Column, Values, offset};
use crate::error::Result;
use crate::types::Field;
use crate::types::packed::{self, le};

/// Where a null is.
const NULL: u32 = u32::MAX;

/// How many rows are walked a column at a time before [`Prefix`] is made, which costs about as
/// much as they do.
const FEW_ROWS: usize = 64;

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

/// The strings of a wanted column that were copied as their rows were walked. The rest of a long
/// string is read from memory fastest right behind its length.
#[derive(Debug, Default)]
struct Strings {
    /// Of documents of which not all is read, what is.
    fields: Option<Arc<Fields>>,
    /// Of the documents read so.
    seen: Cell<Seen>,
    /// Whether they are to be copied then.
    eager: bool,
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
    /// For each row, where each wanted column starts in it; a string with its length.
    places: Vec<u32>,
    /// Of each wanted column.
    strings: Vec<Strings>,
    /// Whether a wanted column has a null.
    nulls: Vec<bool>,
    rows: usize,
    /// Whether it walked only some of the rows at hand.
    some: bool,
}

impl Block {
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
            wanted: columns,
            prefix: Prefix::default(),
            places: Vec::new(),
            rows: 0,
            some: false,
        }
    }

    /// The same, but of the documents in a column with [`Fields`] it reads these alone.
    pub fn with_fields(mut self, fields: &[Option<Arc<Fields>>]) -> Block {
        for (s, &(column, step)) in self.strings.iter_mut().zip(&self.wanted) {
            let of = fields.get(column).filter(|_| matches!(step, Step::Jsonb));
            s.fields = of.cloned().flatten();
        }
        self
    }

    /// How many rows it holds.
    pub fn len(&self) -> usize {
        self.rows
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Replaces what it knows with where the values of `rows` are. Every row will be read of the
    /// columns that `whole` chooses, once.
    pub fn walk(&mut self, rows: &[&[u8]], whole: impl Fn(usize) -> bool) -> Result<()> {
        self.begin(false, whole);
        self.walk_all(rows.iter().copied())
    }

    /// [`Block::walk`] of those of `rows` that `kept` names, which alone can then be read.
    pub fn walk_some(
        &mut self,
        rows: &[&[u8]],
        kept: &[u32],
        whole: impl Fn(usize) -> bool,
    ) -> Result<()> {
        self.begin(true, whole);
        self.walk_all(kept.iter().map(|&r| rows[r as usize]))
    }

    fn begin(&mut self, some: bool, eager: impl Fn(usize) -> bool) {
        for (s, &(column, step)) in self.strings.iter_mut().zip(&self.wanted) {
            s.eager = step.is_string() && s.fields.is_none() && eager(column);
            s.data.clear();
            s.offsets.clear();
            s.offsets.push(0);
        }
        self.nulls.fill(false);
        self.some = some;
    }

    /// Notes where in each of `rows` its wanted columns are.
    fn walk_all<'a>(&mut self, rows: impl ExactSizeIterator<Item = &'a [u8]>) -> Result<()> {
        self.rows = rows.len();
        if self.rows > FEW_ROWS && !self.prefix.made {
            self.prefix = Prefix::new(&self.walks);
        }
        let mut places = std::mem::take(&mut self.places);
        places.clear();
        places.resize(self.rows * self.wanted.len(), NULL);
        // Without a wanted column there are no places, and each row is checked all the same.
        let mut each = places.chunks_exact_mut(self.wanted.len().max(1));
        let walked = if self.prefix.cols > 0 && self.prefix.cols == self.walks.len() {
            self.walk_prefix(rows.zip(each))
        } else {
            let mut rows = rows;
            rows.try_for_each(|row| self.push(row, each.next().unwrap_or_default()))
        };
        self.places = places;
        walked
    }

    /// [`Block::push`] of each row when the prefix has every column to walk.
    fn walk_prefix<'a, 'p>(
        &mut self,
        mut rows: impl Iterator<Item = (&'a [u8], &'p mut [u32])>,
    ) -> Result<()> {
        let (cols, found) = (self.prefix.cols, self.prefix.found);
        let start = 2 + self.width.div_ceil(8);
        // Behind the prefix there may be columns that nobody asked for.
        let longer = self.walks.len() < self.width;
        rows.try_for_each(|(row, places)| {
            if let Some(&[a, b, nulls]) = row.first_chunk() {
                let mask = usize::from(nulls) & ((1 << cols) - 1);
                let offsets = &self.prefix.offsets[mask * (found + 1)..][..found + 1];
                let end = start + offsets[found] as usize;
                let fits = end == row.len() || longer && end < row.len();
                if usize::from(u16::from_le_bytes([a, b])) == self.width && fits {
                    for (i, (p, &o)) in places.iter_mut().zip(&offsets[..found]).enumerate() {
                        *p = o.saturating_add(start as u32);
                        if mask != 0 {
                            self.nulls[i] |= o == NULL;
                        }
                    }
                    return Ok(());
                }
            }
            // It says what is wrong with it.
            self.push(row, places)
        })
    }

    /// Notes where in `row` its wanted columns are, in `places`, which are [`NULL`] so far.
    #[inline]
    fn push(&mut self, row: &[u8], places: &mut [u32]) -> Result<()> {
        let count = row.first_chunk().ok_or_else(truncated)?;
        let count = usize::from(u16::from_le_bytes(*count));
        if count != self.width {
            let have = self.width;
            return Err(corrupt(format!(
                "{count} columns where the table has {have}"
            )));
        }
        if self.walks.is_empty() {
            return Ok(());
        }
        let mut at = 2 + count.div_ceil(8);
        let nulls = row.get(2..at).ok_or_else(truncated)?;
        let mut next = 0;
        if self.prefix.cols > 0 {
            // The leading columns by the byte that says which are null.
            let (cols, found) = (self.prefix.cols, self.prefix.found);
            let mask = usize::from(nulls[0]) & ((1 << cols) - 1);
            let offsets = &self.prefix.offsets[mask * (found + 1)..][..found + 1];
            let start = at as u32;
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
            next = cols;
        }
        for (i, w) in self.walks.iter().enumerate().skip(next) {
            if nulls[i / 8] >> (i % 8) & 1 == 1 {
                if w.is_wanted() {
                    let slot = w.slot as usize;
                    self.nulls[slot] = true;
                    if self.strings[slot].eager {
                        self.strings[slot].end()?;
                    }
                }
                continue;
            }
            if w.is_wanted() {
                places[w.slot as usize] = at as u32;
            }
            if w.width > 0 {
                at += w.width as usize;
                continue;
            }
            let len = row.get(at..).and_then(|b| b.first_chunk());
            let end = at + 4 + u32::from_le_bytes(*len.ok_or_else(truncated)?) as usize;
            if w.is_wanted() {
                let strings = &mut self.strings[w.slot as usize];
                if strings.eager {
                    keep(
                        &mut strings.data,
                        row.get(at + 4..end).ok_or_else(truncated)?,
                    );
                    strings.end()?;
                }
            }
            at = end;
        }
        if at > row.len() {
            return Err(truncated());
        }
        if self.walks.len() == count && at < row.len() {
            let more = row.len() - at;
            return Err(corrupt(format!("{more} bytes past the last column")));
        }
        Ok(())
    }

    /// Replaces what `cols`, the table's columns, hold with the values of those that `which`
    /// chooses among the wanted ones: of each of `rows`, which are those walked, or of the ones
    /// `kept` of them.
    pub fn read(
        &mut self,
        rows: &[&[u8]],
        cols: &mut [Column],
        kept: Option<&[u32]>,
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        let stride = self.wanted.len();
        for slot in 0..self.wanted.len() {
            let (i, step) = self.wanted[slot];
            if !which(i) {
                continue;
            }
            // The kept rows alone were walked, or all are asked for.
            let copied = self.strings[slot].eager && (self.some || kept.is_none());
            if let (true, Values::Bytes { offsets, data }) = (copied, &mut cols[i].values) {
                std::mem::swap(offsets, &mut self.strings[slot].offsets);
                std::mem::swap(data, &mut self.strings[slot].data);
            }
            match kept {
                None => {
                    let places = self.places.iter().skip(slot).step_by(stride);
                    let values = rows.iter().zip(places).map(|(r, p)| (*r, *p));
                    self.column(slot, (step, copied), values, &mut cols[i])?;
                }
                Some(kept) => {
                    let values = kept.iter().enumerate().map(|(i, &r)| {
                        let walked = if self.some { i } else { r as usize };
                        (rows[r as usize], self.places[walked * stride + slot])
                    });
                    self.column(slot, (step, copied), values, &mut cols[i])?;
                }
            }
            let s = &mut self.strings[slot];
            if s.fields.as_ref().is_some_and(|f| !f.pays(&s.seen)) {
                s.fields = None;
            }
        }
        Ok(())
    }

    /// Reads one column's values, each at a place in a row.
    fn column<'a>(
        &self,
        slot: usize,
        (step, copied): (Step, bool),
        places: impl Iterator<Item = (&'a [u8], u32)> + Clone,
        out: &mut Column,
    ) -> Result<()> {
        let null = self.nulls[slot];
        match (null, &mut out.validity) {
            (true, v) => v
                .get_or_insert_with(Bitmap::default)
                .refill(places.clone().map(|(_, p)| p != NULL)),
            // A bitmap that is there keeps its buffer.
            (false, Some(v)) => {
                v.clear();
                v.extend_set(places.clone().count());
            }
            (false, None) => {}
        }
        macro_rules! fixed {
            ($out:expr, $n:literal, |$b:ident| $value:expr) => {{
                $out.clear();
                let value = |row: &[u8], p: u32| {
                    let $b: [u8; $n] = le(&row[p as usize..]);
                    $value
                };
                if null {
                    $out.extend(places.map(|(row, p)| match p {
                        NULL => Default::default(),
                        p => value(row, p),
                    }));
                } else {
                    $out.extend(places.map(|(row, p)| value(row, p)));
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
                if !copied {
                    offsets.clear();
                    offsets.push(0);
                    o.clear();
                }
                let string = |(row, p): (&'a [u8], u32)| {
                    (p != NULL).then(|| {
                        let value = &row[p as usize..];
                        &value[4..][..u32::from_le_bytes(le(value)) as usize]
                    })
                };
                let rest = (!copied).then(|| places.clone().map(string));
                let Strings { fields, seen, .. } = &self.strings[slot];
                match fields {
                    Some(fields) => {
                        fields.copy_all(rest.into_iter().flatten(), offsets, o, seen)?;
                    }
                    None => {
                        for value in rest.into_iter().flatten() {
                            value.into_iter().for_each(|v| keep(o, v));
                            offsets.push(offset(o.len())?);
                        }
                    }
                }
                if !(matches!(step, Step::Bytea)
                    || matches!(step, Step::Bytes) && all_utf8(offsets, o))
                {
                    for (w, (_, p)) in offsets.windows(2).zip(places) {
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
}

/// Whether strings that lie one after the other are all UTF-8, looked at together.
fn all_utf8(offsets: &[u32], data: &[u8]) -> bool {
    let whole = |s: &str| offsets.iter().all(|&at| s.is_char_boundary(at as usize));
    data.is_ascii() || std::str::from_utf8(data).is_ok_and(whole)
}

/// Appends bytes to a buffer that no budget counts: it grows by a quarter, not to twice its size.
#[inline]
pub(super) fn keep(data: &mut Vec<u8>, bytes: &[u8]) {
    room(data, bytes.len());
    data.extend_from_slice(bytes);
}

/// The same room, for `bytes` more.
#[inline]
pub(crate) fn room(data: &mut Vec<u8>, bytes: usize) {
    if data.capacity() - data.len() < bytes {
        data.reserve_exact(bytes.max(data.len() / 4).max(1 << 13));
    }
}
