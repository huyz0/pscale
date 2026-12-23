//! Aggregates that need every value, or the values in an order: `array_agg`
//! and `string_agg`, any with an `ORDER BY`, and some with `DISTINCT`. The arguments
//! are kept as columns, with each row's group beside them; once all are
//! there the rows are sorted by the keys, then dealt out to their groups in
//! that order. Postgres sorts each group alone: rows that tie may come in
//! another order there.

use std::cmp::Ordering;

use super::jsons::Jsons;
use super::state::{State, mismatch};
use crate::batch::{Column, Sel, Values};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::{Val, broadcast};
use crate::expr::{AggExpr, AggFunc, Expr};
use crate::func::kernel::{Out, write_rows};
use crate::memory::MemoryBudget;
use crate::ops::order::{Key, compare_at, sort_rows};
use crate::plan::SortKey;
use crate::scalar::eval::Env;
use crate::types::array::{self, ArrayRef, ArrayWriter, Dim, MAX_DIMS};
use crate::types::{Datum, SqlType, TypeKind, packed};

/// Bytes per row that sorting takes besides the order it leaves: the order
/// before it is dealt out, a normalized key and a `u32` in the null split.
const SORT_BYTES_PER_ROW: usize = 4 + 16 + 4;

/// How many rows are shown to a state at a time.
const STEP: usize = 4096;

/// The rows of one aggregate.
pub(super) struct Gathered {
    func: AggFunc,
    /// The arguments, then the keys that are none of them.
    columns: Vec<Column>,
    args: usize,
    /// Each key's column.
    keys: Vec<(usize, SortKey)>,
    distinct: bool,
    /// `string_agg`'s delimiter if it is one for all rows, and not a column.
    delimiter: Option<Datum>,
    /// Each row's group.
    groups: Vec<u32>,
    /// The rows of group `g`, in order, are `order[starts[g]..starts[g + 1]]`.
    order: Vec<u32>,
    starts: Vec<u32>,
}

/// Whether `a`, whose argument is a `kind`, needs its rows in order or all at
/// once. With `DISTINCT` they come sorted, which a sum of floats and
/// `any_value` tell apart.
pub(super) fn gathers(a: &AggExpr, kind: Option<TypeKind>) -> bool {
    let floats = matches!(kind, Some(TypeKind::Float4 | TypeKind::Float8));
    match a.func {
        AggFunc::ArrayAgg | AggFunc::StringAgg | AggFunc::Json(_) => true,
        _ if !a.order.is_empty() => true,
        AggFunc::Count | AggFunc::Min | AggFunc::Max => false,
        AggFunc::AnyValue => a.distinct,
        _ => a.distinct && (a.second.is_some() || floats),
    }
}

/// What is gathered of each row: `a`'s arguments and its keys.
pub(super) fn inputs(a: &AggExpr) -> Vec<&Expr> {
    let args = a.arg.iter().chain(&a.second);
    let other = |k: &&SortKey| !a.arg.iter().chain(&a.second).any(|e| *e == k.expr);
    let keys = a.order.iter().filter(other).map(|k| &k.expr);
    args.chain(keys).collect()
}

impl Gathered {
    /// Room for the rows of `a`, whose [`inputs`] are of the types `types`.
    pub(super) fn new(a: &AggExpr, inputs: &[&Expr], types: &[SqlType]) -> Result<Gathered> {
        let args = a.arg.iter().chain(&a.second).count();
        let at = |e: &Expr| inputs.iter().position(|i| *i == e).unwrap_or(0);
        let mut keys: Vec<_> = a.order.iter().map(|k| (at(&k.expr), k.clone())).collect();
        if a.distinct {
            // Equal rows are next to each other.
            for (i, e) in inputs[..args].iter().enumerate() {
                if keys.iter().all(|(k, _)| *k != i) {
                    keys.push((i, SortKey::asc((*e).clone())));
                }
            }
        }
        let columns = types.iter().map(|ty| Column::with_capacity(*ty, 0));
        Ok(Gathered {
            func: a.func,
            columns: columns.collect::<Result<_>>()?,
            args,
            keys,
            distinct: a.distinct,
            delimiter: None,
            groups: Vec::new(),
            order: Vec::new(),
            starts: Vec::new(),
        })
    }

    /// Bytes held.
    pub(super) fn bytes(&self) -> usize {
        let columns: usize = self.columns.iter().map(Column::heap_bytes).sum();
        let numbers = self.groups.capacity() + self.order.capacity() + self.starts.capacity();
        columns + 4 * numbers
    }

    /// Whether input `i` is `string_agg`'s delimiter and `v` is it for every row, which is kept
    /// once.
    pub(super) fn keeps_once(&mut self, i: usize, v: &Val<'_>) -> bool {
        let Val::Const(d, _) = v else {
            return false;
        };
        let once = i == 1
            && self.func == AggFunc::StringAgg
            && !self.distinct
            && self.columns[1].is_empty()
            && self.keys.iter().all(|(k, _)| *k != 1)
            && self.delimiter.as_ref().is_none_or(|old| old == d);
        if once {
            self.delimiter = Some(d.clone());
        }
        once
    }

    /// Makes a column of the delimiter that was one for the rows so far.
    fn spread_delimiter(&mut self, charge: &mut dyn FnMut(usize) -> Result<()>) -> Result<()> {
        let Some(d) = self.delimiter.take() else {
            return Ok(());
        };
        let n = self.groups.len();
        let len = d.bytes().map_or(0, <[u8]>::len);
        charge(n * (len + 4) + n / 8)?;
        let ty = self.columns[1].ty;
        self.columns[1] = broadcast(&d, ty, n, Sel::All(n), None)?;
        Ok(())
    }

    /// Adds the `rows` of `inputs`, in groups `gid[row]`; `None` stands for
    /// what is kept once. Memory is charged through `charge` before it is
    /// taken.
    pub(super) fn add(
        &mut self,
        inputs: &[Option<&Column>],
        rows: &[u32],
        gid: &[u32],
        charge: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        if let [_, Some(_), ..] = inputs {
            self.spread_delimiter(charge)?;
        }
        for (to, from) in self.columns.iter_mut().zip(inputs) {
            if let Some(from) = from {
                to.reserve_for(from, Sel::Some(rows), &mut *charge)?;
                to.extend_from(from, Sel::Some(rows))?;
            }
        }
        let (len, cap) = (self.groups.len(), self.groups.capacity());
        if len + rows.len() > cap {
            let to = (len + rows.len()).max(2 * cap);
            charge(4 * (to - cap))?;
            self.groups.reserve_exact(to - len);
        }
        self.groups.extend(rows.iter().map(|&r| gid[r as usize]));
        Ok(())
    }

    /// Orders what was added, in `groups` groups.
    pub(super) fn seal(
        &mut self,
        groups: usize,
        charge: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        let n = self.groups.len();
        let sorting = if self.keys.is_empty() {
            0
        } else {
            SORT_BYTES_PER_ROW
        };
        charge(4 * (n + groups + 1) + n * sorting)?;
        let mut sorted = Vec::new();
        if !self.keys.is_empty() {
            let columns = &self.columns;
            let keys: Vec<Key<'_>> = self.keys.iter().map(|(i, k)| (&columns[*i], k)).collect();
            sort_rows(&keys, n, &mut sorted, &mut Vec::new());
        }
        // Where the next row of each group goes, one place further on.
        self.starts = vec![0; groups + 2];
        for &g in &self.groups {
            self.starts[g as usize + 2] += 1;
        }
        for g in 2..groups + 2 {
            self.starts[g] += self.starts[g - 1];
        }
        self.order = vec![0; n];
        let (starts, order, of) = (&mut self.starts, &mut self.order, &self.groups);
        let mut deal = |r: u32| {
            let next = &mut starts[of[r as usize] as usize + 1];
            order[*next as usize] = r;
            *next += 1;
        };
        match sorted.is_empty() {
            true => (0..n as u32).for_each(&mut deal),
            false => sorted.iter().for_each(|&r| deal(r)),
        }
        self.starts.pop();
        if self.distinct {
            self.drop_repeats(groups);
        }
        Ok(())
    }

    /// Leaves one of each group's rows with the same arguments.
    fn drop_repeats(&mut self, groups: usize) {
        let ascending = SortKey::asc(Expr::Column(0));
        let same = |a: u32, b: u32| {
            self.columns[..self.args]
                .iter()
                .all(|c| compare_at(c, a as usize, c, b as usize, &ascending) == Ordering::Equal)
        };
        let (mut to, mut from) = (0, 0);
        for g in 0..groups {
            let end = self.starts[g + 1] as usize;
            let start = to;
            for i in from..end {
                let r = self.order[i];
                if to == start || !same(self.order[to - 1], r) {
                    self.order[to] = r;
                    to += 1;
                }
            }
            from = end;
            self.starts[g + 1] = to as u32;
        }
        self.order.truncate(to);
    }

    /// Folds the rows into `state`, for an aggregate that has one.
    pub(super) fn fold(
        &self,
        state: &mut State,
        groups: usize,
        charge: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        if matches!(state, State::None) {
            return Ok(());
        }
        state.reserve(groups, 0, 0, charge)?;
        state.resize(groups);
        let arg = &self.columns[0];
        let second = (self.args > 1).then(|| &self.columns[1]);
        for rows in self.order.chunks(STEP) {
            let strings = match &arg.values {
                Values::Bytes { .. } => rows
                    .iter()
                    .map(|&r| arg.values.bytes(r as usize).len())
                    .sum(),
                _ => 0,
            };
            state.reserve(groups, strings, rows.len(), charge)?;
            state.update(Some(arg), second, rows, &self.groups)?;
        }
        Ok(())
    }

    /// The results of groups `from..to` of an aggregate without a state.
    pub(super) fn finish(
        &self,
        from: usize,
        to: usize,
        ty: SqlType,
        env: &Env<'_>,
        budget: &MemoryBudget,
    ) -> Result<Option<Column>> {
        let mut jsons = match self.func {
            AggFunc::ArrayAgg | AggFunc::StringAgg => None,
            AggFunc::Json(what) => Some(Jsons::new(what, env.style, budget)),
            _ => return Ok(None),
        };
        let mut validity: Option<Bitmap> = None;
        let mut writer = ArrayWriter::new(self.columns[0].ty.kind, Some(budget));
        let n = to - from;
        let (offsets, out) = write_rows(n, Sel::All(n), Some(budget), |i, out| {
            let g = from + i;
            let rows = &self.order[self.starts[g] as usize..self.starts[g + 1] as usize];
            let some = match (&mut jsons, self.func) {
                (Some(_), _) if rows.is_empty() => false,
                (Some(jsons), _) => {
                    jsons.write(&self.columns, rows, out)?;
                    true
                }
                (None, AggFunc::StringAgg) => self.string(rows, out)?,
                (None, _) => self.array(rows, &mut writer, out)?,
            };
            if !some {
                let all = validity.get_or_insert_with(|| Bitmap::all_set(n));
                all.set(i, false);
            }
            Ok(())
        })?;
        match out.column(ty, offsets, validity) {
            Val::Col(c) => Ok(Some(c.into_owned())),
            Val::Const(..) => Ok(None),
        }
    }

    /// `string_agg`: what is not null, each but the first behind its own
    /// delimiter. False if there is nothing.
    fn string(&self, rows: &[u32], out: &mut Out<'_>) -> Result<bool> {
        let (values, other) = (&self.columns[0], &self.columns[1]);
        let Values::Bytes { offsets, data } = &values.values else {
            return Err(mismatch(values));
        };
        let span = |r: usize| (offsets[r] as usize, offsets[r + 1] as usize);
        let same = self.delimiter.as_ref().map(|d| d.bytes().unwrap_or(b""));
        let mut some = false;
        // The rows are all over the columns: where the next few strings are
        // is read before they are, so that memory is waited for once.
        let mut found = [(0, 0, 0); 32];
        for rows in rows.chunks(found.len()) {
            let mut n = 0;
            let mut bytes = 0;
            for r in rows.iter().map(|&r| r as usize) {
                let (start, end) = span(r);
                found[n] = (r, start, end);
                n += usize::from(values.is_valid(r));
                bytes += end - start;
            }
            let Some(by) = same else {
                for &(r, start, end) in &found[..n] {
                    if some && other.is_valid(r) {
                        out.put(other.values.bytes(r))?;
                    }
                    some = true;
                    out.put(&data[start..end])?;
                }
                continue;
            };
            let out = out.spare(bytes + n * by.len())?;
            for &(_, start, end) in &found[..n] {
                if some {
                    out.extend_from_slice(by);
                }
                some = true;
                out.extend_from_slice(&data[start..end]);
            }
        }
        Ok(some)
    }

    /// `array_agg`: every value, null or not. False if there is none.
    fn array(&self, rows: &[u32], writer: &mut ArrayWriter<'_>, out: &mut Out<'_>) -> Result<bool> {
        let c = &self.columns[0];
        if rows.is_empty() {
            return Ok(false);
        }
        if let TypeKind::Array(_) = c.ty.kind {
            return stack(c, rows, out);
        }
        array::items(&[Dim {
            len: rows.len() as i32,
            lower: 1,
        }])?;
        let width = packed::width(c.ty.kind);
        let data = out.spare(rows.len() * width.unwrap_or(4))?;
        writer.start(data);
        macro_rules! fixed {
            ($v:expr) => {{
                let bytes = rows.iter().map(|&r| $v[r as usize].to_le_bytes());
                bytes.for_each(|b| data.extend_from_slice(&b));
                writer.fixed(rows.len(), data)?;
            }};
        }
        match &c.values {
            _ if c.validity.is_some() => all(c, rows, writer, data)?,
            Values::I16(v) => fixed!(v),
            Values::I32(v) => fixed!(v),
            Values::I64(v) if width == Some(8) => fixed!(v),
            Values::F32(v) => fixed!(v),
            Values::F64(v) => fixed!(v),
            _ => all(c, rows, writer, data)?,
        }
        let len = writer.len() as i32;
        let tail = writer.tail(1);
        writer.finish(&[Dim { len, lower: 1 }], out.spare(tail)?);
        Ok(true)
    }
}

/// Adds every row's value, or null.
fn all(c: &Column, rows: &[u32], writer: &mut ArrayWriter<'_>, data: &mut Vec<u8>) -> Result<()> {
    for r in rows.iter().map(|&r| r as usize) {
        if c.is_valid(r) {
            c.pack(r, data);
            writer.item(data)?;
        } else {
            writer.null(data)?;
        }
    }
    Ok(())
}

/// `array_agg` of arrays, which must all have the same dimensions: the parts
/// of one with another in front.
fn stack(c: &Column, rows: &[u32], out: &mut Out<'_>) -> Result<bool> {
    let refuse = |what: &str| {
        let message = format!("cannot accumulate {what}");
        Err(ExecError::new(SqlState::ArraySubscriptError, message))
    };
    let mut writer: Option<ArrayWriter<'_>> = None;
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    let mut ndim = 0;
    let budget = out.budget();
    for r in rows.iter().map(|&r| r as usize) {
        if !c.is_valid(r) {
            let message = "cannot accumulate null arrays";
            return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
        }
        let a = ArrayRef::of(c.values.bytes(r));
        let data = out.spare(c.values.bytes(r).len())?;
        let writer = match &mut writer {
            Some(w) => {
                if !a.dims().eq(dims[1..ndim].iter().copied()) {
                    return refuse("arrays of different dimensionality");
                }
                w
            }
            _ if a.len() == 0 => return refuse("empty arrays"),
            none => {
                ndim = 1 + a.ndim();
                if ndim > MAX_DIMS {
                    return Err(array::too_deep(ndim));
                }
                for (d, of) in dims[1..].iter_mut().zip(a.dims()) {
                    *d = of;
                }
                let w = none.insert(ArrayWriter::new(a.element(), budget));
                w.start(data);
                w
            }
        };
        writer.extend(&a, 0..a.len(), data)?;
        dims[0].len += 1;
    }
    let Some(mut writer) = writer else {
        return Ok(false);
    };
    array::items(&dims[..ndim])?;
    let tail = writer.tail(ndim);
    writer.finish(&dims[..ndim], out.spare(tail)?);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A delimiter that is one for the first rows and a column for others.
    #[test]
    fn a_delimiter_may_become_a_column() {
        let texts = |t: &[&str]| {
            let t: Vec<Datum> = t.iter().map(|t| Datum::Text((*t).into())).collect();
            Column::from_datums(SqlType::TEXT, &t).unwrap()
        };
        let mut a = AggExpr::new(AggFunc::StringAgg, Some(Expr::Column(0)));
        a.second = Some(Expr::Column(1));
        let mut all = Gathered::new(&a, &inputs(&a), &[SqlType::TEXT; 2]).unwrap();
        let free = &mut |_| Ok(());
        let comma = Val::Const(Datum::Text(",".into()), SqlType::TEXT);
        assert!(all.keeps_once(1, &comma) && !all.keeps_once(0, &comma));
        let (one, two) = (texts(&["a", "b", "c"]), texts(&["d", "e"]));
        all.add(&[Some(&one), None], &[0, 1, 2], &[0, 1, 0], free)
            .unwrap();
        assert!(!all.keeps_once(1, &Val::Const(Datum::Null, SqlType::TEXT)));
        all.add(
            &[Some(&two), Some(&texts(&["-", "+"]))],
            &[0, 1],
            &[1, 0],
            free,
        )
        .unwrap();
        assert!(!all.keeps_once(1, &comma));
        all.seal(2, free).unwrap();
        let budget = MemoryBudget::new(1 << 20);
        let c = all
            .finish(0, 2, SqlType::TEXT, &Env::default(), &budget)
            .unwrap()
            .unwrap();
        let got: Vec<Datum> = (0..2).map(|i| c.datum(i)).collect();
        assert_eq!(got, ["a,c+e", "b-d"].map(|t| Datum::Text(t.into())));
    }
}
