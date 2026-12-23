//! Aggregates over an ordered set: `mode`, `percentile_disc`, `percentile_cont` and the
//! ranks a row that is not there would have. What they ask of the order needs no sort of the
//! whole group: a percentile is found by selection, a rank by counting.

use std::cmp::Ordering;

use super::state::mismatch;
use crate::batch::{Column, Sel, Values};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::{Val, broadcast};
use crate::expr::Ordered;
use crate::func::kernel::write_rows;
use crate::memory::{MemoryBudget, Reservation};
use crate::ops::order::{Key, Normal, compare_at, normalized};
use crate::plan::SortKey;
use crate::scalar::interval;
use crate::scalar::text::format_float8;
use crate::types::array::{ArrayRef, ArrayWriter};
use crate::types::{Datum, SqlType};

/// Past this many percentiles in one array a group is sorted instead.
const SELECTIONS: usize = 8;

/// The groups of rows that one aggregate takes, and its keys, each with its column.
pub(super) struct Set<'a> {
    pub(super) keys: Vec<Key<'a>>,
    /// The rows of group `g` are `rows[starts[g]..starts[g + 1]]`.
    pub(super) rows: &'a [u32],
    pub(super) starts: &'a [u32],
}

/// A group's values under the first key, partly in order.
struct Members<'a> {
    column: &'a Column,
    key: &'a SortKey,
    /// Each value that is not null: what is normal of it, and its row.
    items: Vec<(u64, u32)>,
    normal: Normal,
    valid: Vec<u32>,
    _held: Reservation,
}

impl<'a> Members<'a> {
    /// Room for `most` of them.
    fn new((column, key): (&'a Column, &'a SortKey), most: usize, held: Reservation) -> Self {
        let nulls = if column.validity.is_some() { most } else { 0 };
        Members {
            column,
            key,
            items: Vec::with_capacity(most),
            normal: Normal::None,
            valid: Vec::with_capacity(nulls),
            _held: held,
        }
    }

    /// Takes the values of `rows` in the place of those before.
    fn load(&mut self, rows: &[u32]) {
        let c = self.column;
        let rows = match c.validity {
            None => rows,
            Some(_) => {
                self.valid.clear();
                let valid = rows.iter().filter(|&&r| c.is_valid(r as usize));
                self.valid.extend(valid);
                &self.valid
            }
        };
        self.items.clear();
        self.normal = normalized(c, c.len(), self.key.descending, &mut self.items, rows);
        if self.normal == Normal::None {
            self.items.extend(rows.iter().map(|&r| (0, r)));
        }
    }

    /// The order of two values that have the same `u64`.
    fn tied(&self, a: u32, b: u32) -> Ordering {
        match self.normal {
            Normal::Whole => Ordering::Equal,
            _ => compare_at(self.column, a as usize, self.column, b as usize, self.key),
        }
    }

    fn sort(&mut self) {
        let mut items = std::mem::take(&mut self.items);
        match self.normal {
            Normal::Whole => items.sort_unstable(),
            _ => items.sort_unstable_by(|a, b| self.compare(a, b)),
        }
        self.items = items;
    }

    fn compare(&self, a: &(u64, u32), b: &(u64, u32)) -> Ordering {
        let keys = a.0.cmp(&b.0).then_with(|| self.tied(a.1, b.1));
        keys.then(a.1.cmp(&b.1))
    }

    /// The row of the `n`th value in order, which moves there; those before `from` are
    /// there already. Of equal values the one added first comes first.
    fn nth(&mut self, from: usize, n: usize) -> u32 {
        let mut items = std::mem::take(&mut self.items);
        let rest = &mut items[from..];
        let row = match self.normal {
            Normal::Whole => rest.select_nth_unstable(n - from).1.1,
            _ => {
                let by = |a: &_, b: &_| self.compare(a, b);
                rest.select_nth_unstable_by(n - from, by).1.1
            }
        };
        self.items = items;
        row
    }

    /// The row of the first value of those that are there most often.
    fn mode(&mut self) -> Option<u32> {
        self.sort();
        let (mut best, mut most) = (None, 0);
        let same = |a: &(u64, u32), b: &(u64, u32)| a.0 == b.0 && self.tied(a.1, b.1).is_eq();
        for run in self.items.chunk_by(same) {
            if run.len() > most {
                (best, most) = (Some(run[0].1), run.len());
            }
        }
        best
    }
}

/// `p`, if it may be a percentile.
fn percentile(p: f64) -> Result<f64> {
    if (0.0..=1.0).contains(&p) {
        return Ok(p);
    }
    let mut shown = String::new();
    // `%g`: six digits.
    format_float8(p, -9, &mut shown);
    Err(ExecError::new(
        SqlState::NumericValueOutOfRange,
        format!("percentile value {shown} is not between 0 and 1"),
    ))
}

/// Which of `n` values, from 0, `percentile_disc` gives for `p`: the first that has at
/// least that part of them up to it.
fn discrete(p: f64, n: usize) -> usize {
    ((p * n as f64).ceil() as usize).max(1) - 1
}

/// Between which of `n` values `percentile_cont` finds `p`, and how far from the first.
fn continuous(p: f64, n: usize) -> (usize, usize, f64) {
    let at = p * (n - 1) as f64;
    (at.floor() as usize, at.ceil() as usize, at - at.floor())
}

/// The value `part` of the way from row `lo` of `c` to row `hi`.
fn between(c: &Column, lo: u32, hi: u32, part: f64) -> Result<Datum> {
    let (lo, hi) = (lo as usize, hi as usize);
    match &c.values {
        Values::F64(v) => Ok(Datum::Float8(v[lo] + part * (v[hi] - v[lo]))),
        Values::Interval(v) => {
            let step = interval::mul(interval::sub(v[hi], v[lo])?, part)?;
            Ok(Datum::Interval(interval::add(step, v[lo])?))
        }
        _ => Err(mismatch(c)),
    }
}

impl Set<'_> {
    fn group(&self, g: usize) -> &[u32] {
        &self.rows[self.starts[g] as usize..self.starts[g + 1] as usize]
    }

    /// The results of `func` for the groups `from..to`; the direct arguments are `direct`, a
    /// row for each of these groups.
    pub(super) fn finish(
        &self,
        func: Ordered,
        direct: &[Column],
        (from, to): (usize, usize),
        ty: SqlType,
        budget: &MemoryBudget,
    ) -> Result<Column> {
        if func.is_rank() {
            return self.ranks(func, direct, from..to, ty, budget);
        }
        let mut values = self.values(from..to, budget)?;
        match (func, direct) {
            (Ordered::Mode, []) => self.picks(from..to, ty, budget, |_, rows| {
                values.load(rows);
                Ok(values.mode())
            }),
            (Ordered::Disc, [p]) => self.picks(from..to, ty, budget, |i, rows| {
                let Some(p) = at(p, i)? else { return Ok(None) };
                values.load(rows);
                let n = values.items.len();
                Ok((n > 0).then(|| values.nth(0, discrete(p, n))))
            }),
            (Ordered::Cont, [p]) => {
                let mut out = Column::with_capacity(ty, to - from)?;
                for g in from..to {
                    let d = match at(p, g - from)? {
                        None => Datum::Null,
                        Some(p) => {
                            values.load(self.group(g));
                            cont(&mut values, p)?
                        }
                    };
                    out.push(&d)?;
                }
                Ok(out)
            }
            (Ordered::DiscEach | Ordered::ContEach, [p]) => {
                self.each(func, p, &mut values, from..to, ty, budget)
            }
            _ => Err(ExecError::unsupported("other direct arguments")),
        }
    }

    /// Room for the values of the largest group of `groups`.
    fn values(&self, groups: std::ops::Range<usize>, budget: &MemoryBudget) -> Result<Members<'_>> {
        let most = groups.map(|g| self.group(g).len()).max().unwrap_or(0);
        let mut held = budget.reservation();
        held.grow(most * (size_of::<(u64, u32)>() + size_of::<u32>()))?;
        Ok(Members::new(self.keys[0], most, held))
    }

    /// The value in the row that `pick` gives for each group, by its place among these.
    fn picks(
        &self,
        groups: std::ops::Range<usize>,
        ty: SqlType,
        budget: &MemoryBudget,
        mut pick: impl FnMut(usize, &[u32]) -> Result<Option<u32>>,
    ) -> Result<Column> {
        let n = groups.len();
        let mut rows = Vec::with_capacity(n);
        let mut valid: Option<Bitmap> = None;
        for (i, g) in groups.enumerate() {
            let row = pick(i, self.group(g))?;
            if row.is_none() {
                valid
                    .get_or_insert_with(|| Bitmap::all_set(n))
                    .set(i, false);
            }
            rows.push(row.unwrap_or(0));
        }
        let c = self.keys[0].0;
        if c.is_empty() {
            return broadcast(&Datum::Null, ty, n, Sel::All(n), Some(budget));
        }
        let Values::Bytes { .. } = &c.values else {
            let mut out = c.gather(&rows);
            (out.ty, out.validity) = (ty, valid);
            return Ok(out);
        };
        let (offsets, out) = write_rows(n, Sel::All(n), Some(budget), |i, out| {
            match valid.as_ref().is_none_or(|v| v.get(i)) {
                true => out.put(c.values.bytes(rows[i] as usize)),
                false => Ok(()),
            }
        })?;
        column(out.column(ty, offsets, valid), n, budget)
    }

    /// A percentile for each in an array, in one of its shape.
    fn each(
        &self,
        func: Ordered,
        given: &Column,
        values: &mut Members<'_>,
        groups: std::ops::Range<usize>,
        ty: SqlType,
        budget: &MemoryBudget,
    ) -> Result<Column> {
        let c = self.keys[0].0;
        let n = groups.len();
        let mut validity: Option<Bitmap> = None;
        let mut writer = ArrayWriter::new(c.ty.kind, Some(budget));
        let (mut asked, mut found) = (Vec::new(), Vec::new());
        let (offsets, out) = write_rows(n, Sel::All(n), Some(budget), |i, out| {
            values.load(self.group(groups.start + i));
            let count = values.items.len();
            if count == 0 || !given.is_valid(i) {
                let all = validity.get_or_insert_with(|| Bitmap::all_set(n));
                all.set(i, false);
                return Ok(());
            }
            let given = ArrayRef::of(given.values.bytes(i));
            // The values asked for, by where they are, and which of the results each is for.
            asked.clear();
            for (at, d) in given.datums().enumerate() {
                let Datum::Float8(p) = d else { continue };
                let p = percentile(p)?;
                asked.push(match func {
                    Ordered::DiscEach => (discrete(p, count), discrete(p, count), 0.0, at),
                    _ => {
                        let (lo, hi, part) = continuous(p, count);
                        (lo, hi, part, at)
                    }
                });
            }
            asked.sort_unstable_by_key(|a| (a.0, a.1));
            found.clear();
            found.resize(given.len(), None);
            let sorted = asked.len() > SELECTIONS;
            if sorted {
                values.sort();
            }
            // How many are in their places, and each of those that were asked for.
            let mut placed = 0;
            let mut row = |n: usize| {
                if n >= placed && !sorted {
                    values.nth(placed, n);
                    placed = n + 1;
                }
                values.items[n].1
            };
            for &(lo, hi, part, at) in &asked {
                found[at] = Some((row(lo), row(hi), part));
            }
            let data = out.spare(8 * found.len())?;
            writer.start(data);
            for f in &found {
                match *f {
                    None => writer.null(data)?,
                    Some((lo, hi, _)) if lo == hi => {
                        c.pack(lo as usize, data);
                        writer.item(data)?;
                    }
                    Some((lo, hi, part)) => {
                        crate::types::packed::pack(&between(c, lo, hi, part)?, data);
                        writer.item(data)?;
                    }
                }
            }
            let dims: Vec<_> = given.dims().collect();
            let tail = writer.tail(dims.len());
            writer.finish(&dims, out.spare(tail)?);
            Ok(())
        })?;
        column(out.column(ty, offsets, validity), n, budget)
    }

    /// Where a row with the direct arguments for keys would be in each group.
    fn ranks(
        &self,
        func: Ordered,
        direct: &[Column],
        groups: std::ops::Range<usize>,
        ty: SqlType,
        budget: &MemoryBudget,
    ) -> Result<Column> {
        let given = |r: u32, i: usize| {
            let keys = self.keys.iter().zip(direct);
            keys.fold(Ordering::Equal, |o, ((c, k), d)| {
                o.then_with(|| compare_at(c, r as usize, d, i, k))
            })
        };
        let mut before = Vec::new();
        let mut held = budget.reservation();
        let mut out = Column::with_capacity(ty, groups.len())?;
        for (i, g) in groups.enumerate() {
            let rows = self.group(g);
            let less = || rows.iter().filter(|&&r| given(r, i).is_lt());
            let n = rows.len() as f64;
            out.push(&match func {
                Ordered::Rank => Datum::Int8(less().count() as i64 + 1),
                Ordered::PercentRank if rows.is_empty() => Datum::Float8(0.0),
                Ordered::PercentRank => Datum::Float8(less().count() as f64 / n),
                Ordered::CumeDist => {
                    let up_to = rows.iter().filter(|&&r| given(r, i).is_le());
                    Datum::Float8((up_to.count() + 1) as f64 / (n + 1.0))
                }
                _ => {
                    held.resize(size_of_val(rows))?;
                    before.clear();
                    before.reserve_exact(rows.len());
                    before.extend(less());
                    Datum::Int8(self.distinct(&mut before) as i64 + 1)
                }
            })?;
        }
        Ok(out)
    }

    /// How many of `rows` have other keys than each other.
    fn distinct(&self, rows: &mut [u32]) -> usize {
        let compare = |a: u32, b: u32| {
            let keys = self.keys.iter();
            keys.fold(Ordering::Equal, |o, (c, k)| {
                o.then_with(|| compare_at(c, a as usize, c, b as usize, k))
            })
        };
        rows.sort_unstable_by(|&a, &b| compare(a, b));
        rows.chunk_by(|&a, &b| compare(a, b).is_eq()).count()
    }
}

/// `v` as a column of `n` rows.
fn column(v: Val<'_>, n: usize, budget: &MemoryBudget) -> Result<Column> {
    match v {
        Val::Col(c) => Ok(c.into_owned()),
        Val::Const(d, ty) => broadcast(&d, ty, n, Sel::All(n), Some(budget)),
    }
}

/// The percentile that row `i` of `c` asks for.
fn at(c: &Column, i: usize) -> Result<Option<f64>> {
    match &c.values {
        _ if !c.is_valid(i) => Ok(None),
        Values::F64(v) => percentile(v[i]).map(Some),
        _ => Err(mismatch(c)),
    }
}

/// `percentile_cont` of one group.
fn cont(values: &mut Members<'_>, p: f64) -> Result<Datum> {
    let n = values.items.len();
    if n == 0 {
        return Ok(Datum::Null);
    }
    let (lo, hi, part) = continuous(p, n);
    let first = values.nth(0, lo);
    if lo == hi {
        return Ok(values.column.datum(first as usize));
    }
    let second = values.nth(hi, hi);
    between(values.column, first, second, part)
}

#[cfg(test)]
#[path = "ordered_tests.rs"]
mod tests;
