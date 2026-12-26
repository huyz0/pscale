//! Expressions that take each row's value from one of several: `CASE`,
//! `COALESCE`, `NULLIF`, `GREATEST` and `LEAST`. An arm is evaluated over
//! the rows that take it and no others, so it raises for none of the rest.

use std::borrow::Cow;

use super::room::Room;
use super::{Val, broadcast, cmp, eval, typed};
use crate::batch::{Batch, Bitmap, Column, Sel, Values, offset};
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::func::Func;
use crate::scalar::eval::Env;
use crate::types::{Datum, SqlType};

/// How many rows are counted before they are taken: one or a few mostly go one way together, which
/// needs no list of them.
const FEW: usize = 8;

/// The rows no arm has taken yet: those of a selection, until some have.
struct Open<'s> {
    all: Sel<'s>,
    left: Option<Vec<u32>>,
}

impl<'s> Open<'s> {
    fn new(all: Sel<'s>) -> Open<'s> {
        Open { all, left: None }
    }

    fn rows(&self) -> Sel<'_> {
        match &self.left {
            Some(rows) => Sel::Some(rows),
            None => self.all,
        }
    }

    /// Takes out the rows where `is` and returns them.
    fn take(&mut self, is: impl Fn(usize) -> bool) -> Vec<u32> {
        let n = self.rows().len();
        if n <= FEW {
            let mut hits = 0;
            self.rows().for_each(|i| hits += usize::from(is(i)));
            if hits == 0 {
                return Vec::new();
            }
            if hits == n {
                let mut yes = Vec::with_capacity(n);
                self.rows().for_each(|i| yes.push(i as u32));
                self.left = Some(Vec::new());
                return yes;
            }
        }
        let (mut yes, mut no) = (vec![0; n], vec![0; n]);
        let (mut y, mut o) = (0, 0);
        // Without a branch: each row is written to both, and counts in one.
        self.rows().for_each(|i| {
            let hit = is(i);
            (yes[y], no[o]) = (i as u32, i as u32);
            y += usize::from(hit);
            o += usize::from(!hit);
        });
        yes.truncate(y);
        no.truncate(o);
        self.left = Some(no);
        yes
    }

    /// Takes out the rows where a condition is true.
    fn take_true(&mut self, cond: &Val<'_>) -> Vec<u32> {
        match cond {
            Val::Const(d, _) => {
                let is = *d == Datum::Bool(true);
                self.take(|_| is)
            }
            Val::Col(c) => {
                let Values::Bool(v) = &c.values else {
                    unreachable!("a condition is boolean")
                };
                match &c.validity {
                    None => self.take(|i| v[i] != 0),
                    Some(valid) => self.take(|i| v[i] != 0 && valid.get(i)),
                }
            }
        }
    }
}

/// A column put together from rows of others.
struct Merge<'b, 'e> {
    out: Column,
    n: usize,
    /// How many rows there are to put.
    rows: usize,
    env: &'e Env<'e>,
    /// Strings are copied at the end, in the order of the rows: the arms,
    /// and which of them a row takes, from 1.
    arms: Vec<Val<'b>>,
    from: Vec<u32>,
}

impl<'b, 'e> Merge<'b, 'e> {
    fn new(ty: SqlType, n: usize, rows: usize, env: &'e Env<'e>) -> Result<Merge<'b, 'e>> {
        Ok(Merge {
            out: Column::with_capacity(ty, 0)?,
            n,
            rows,
            env,
            arms: Vec::new(),
            from: Vec::new(),
        })
    }

    /// `v` for each of `rows`. The value of all rows comes back as it is.
    fn put(&mut self, v: Val<'b>, rows: Sel<'_>) -> Result<Option<Val<'b>>> {
        if rows.len() == self.rows {
            return Ok(Some(typed(v, self.out.ty)));
        }
        let strings = matches!(self.out.values, Values::Bytes { .. });
        if self.out.validity.is_none() {
            self.out.validity = Some(Bitmap::all_clear(self.n));
            if strings {
                self.from = vec![0; self.n];
            }
        }
        let valid = self.out.validity.as_mut().expect("just made");
        match &v {
            Val::Const(Datum::Null, _) => {}
            Val::Col(Cow::Borrowed(Column {
                validity: Some(own),
                ..
            }))
            | Val::Col(Cow::Owned(Column {
                validity: Some(own),
                ..
            })) => rows.for_each(|i| valid.set(i, own.get(i))),
            _ => rows.for_each(|i| valid.set(i, true)),
        }
        if strings {
            self.arms.push(v);
            let arm = self.arms.len() as u32;
            rows.for_each(|i| self.from[i] = arm);
            return Ok(None);
        }
        match v {
            Val::Const(Datum::Null, _) => {}
            Val::Const(d, ty) => {
                let one = broadcast(&d, ty, 1, Sel::All(1), None)?;
                scatter(&mut self.out.values, &one.values, self.n, rows, |_| 0);
            }
            Val::Col(c) => scatter(&mut self.out.values, &c.values, self.n, rows, |i| i),
        }
        Ok(None)
    }

    /// The column; a row nothing was put in is null.
    fn done(mut self) -> Result<Val<'b>> {
        if self.out.validity.is_none() {
            return Ok(Val::Const(Datum::Null, self.out.ty));
        }
        if let Values::Bytes { offsets, data } = &mut self.out.values {
            let valid = self.out.validity.as_ref().expect("checked");
            let bytes = |i: usize| match self.from[i] {
                arm if arm == 0 || !valid.get(i) => &[][..],
                arm => match &self.arms[arm as usize - 1] {
                    Val::Col(c) => c.values.bytes(i),
                    Val::Const(d, _) => d.bytes().unwrap_or_default(),
                },
            };
            let mut end = 0usize;
            offsets.clear();
            offsets.push(0);
            for i in 0..self.n {
                end += bytes(i).len();
                offsets.push(offset(end)?);
            }
            let mut room = Room::new(self.env.budget);
            room.fit(end)?;
            data.reserve_exact(end);
            (0..self.n).for_each(|i| data.extend_from_slice(bytes(i)));
            self.out.charge = room.charge();
        } else if self.out.values.is_empty() {
            // Nulls alone.
            return Ok(Val::Const(Datum::Null, self.out.ty));
        }
        if self.out.validity.as_ref().is_some_and(Bitmap::all) {
            self.out.validity = None;
        }
        Ok(Val::Col(Cow::Owned(self.out)))
    }
}

/// `out[i] = from[at(i)]` for each row, of values of one width.
fn scatter(out: &mut Values, from: &Values, n: usize, rows: Sel<'_>, at: impl Fn(usize) -> usize) {
    macro_rules! each {
        ($($kind:ident)*) => {
            match (out, from) {
                $((Values::$kind(out), Values::$kind(from)) => {
                    if out.is_empty() {
                        out.resize(n, from[at(0)]);
                    }
                    rows.for_each(|i| out[i] = from[at(i)]);
                })*
                _ => unreachable!("arms of one type"),
            }
        };
    }
    each!(Bool I16 I32 I64 F32 F64 U128 Interval Numeric)
}

/// The operand again, for another reader.
fn view<'v>(v: &'v Val<'_>) -> Val<'v> {
    match v {
        Val::Col(c) => Val::Col(Cow::Borrowed(c)),
        Val::Const(d, ty) => Val::Const(d.clone(), *ty),
    }
}

/// `CASE`: each condition over the rows that no earlier one took.
pub(super) fn case<'b>(
    (operand, whens, otherwise): (Option<&Expr>, &[(Expr, Expr)], Option<&Expr>),
    ty: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let subject = operand.map(|o| eval(o, batch, sel, env)).transpose()?;
    let mut open = Open::new(sel);
    let mut merge = Merge::new(ty, batch.len, sel.len(), env)?;
    for (when, then) in whens {
        if open.rows().is_empty() {
            break;
        }
        let mut cond = eval(when, batch, open.rows(), env)?;
        if let Some(s) = &subject {
            cond = cmp::compare(BinaryOp::Eq, view(s), cond, batch.len, open.rows())?;
        }
        let hit = open.take_true(&cond);
        if !hit.is_empty() {
            let v = eval(then, batch, Sel::Some(&hit), env)?;
            if let Some(whole) = merge.put(v, Sel::Some(&hit))? {
                return Ok(whole);
            }
        }
    }
    if let Some(e) = otherwise
        && !open.rows().is_empty()
    {
        let v = eval(e, batch, open.rows(), env)?;
        if let Some(whole) = merge.put(v, open.rows())? {
            return Ok(whole);
        }
    }
    merge.done()
}

/// `COALESCE`: each argument over the rows where all before it are null.
pub(super) fn coalesce<'b>(
    args: &[Expr],
    ty: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let mut open = Open::new(sel);
    let mut merge = Merge::new(ty, batch.len, sel.len(), env)?;
    for a in args {
        if open.rows().is_empty() {
            break;
        }
        let v = eval(a, batch, open.rows(), env)?;
        let validity = match &v {
            Val::Const(Datum::Null, _) => continue,
            Val::Const(..) => None,
            Val::Col(c) => c.validity.as_ref(),
        };
        let hit = match validity {
            Some(valid) => open.take(|i| valid.get(i)),
            None => {
                if let Some(whole) = merge.put(v, open.rows())? {
                    return Ok(whole);
                }
                break;
            }
        };
        if !hit.is_empty()
            && let Some(whole) = merge.put(v, Sel::Some(&hit))?
        {
            return Ok(whole);
        }
    }
    merge.done()
}

/// `GREATEST` or `LEAST`: the first of the largest or smallest that are not
/// null.
pub(super) fn extreme<'b>(
    greatest: bool,
    args: &[Expr],
    ty: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let n = batch.len;
    let op = if greatest { BinaryOp::Gt } else { BinaryOp::Lt };
    let mut best = Val::Const(Datum::Null, ty);
    for a in args {
        let v = eval(a, batch, sel, env)?;
        if let Val::Const(Datum::Null, _) = best {
            best = typed(v, ty);
            continue;
        }
        if let Val::Const(Datum::Null, _) = v {
            continue;
        }
        if let Some(v) = whole_numbers(greatest, &best, &v, n) {
            best = Val::Col(Cow::Owned(v));
            continue;
        }
        let better = cmp::compare(op, view(&v), view(&best), n, sel)?;
        let mut open = Open::new(sel);
        // A null is worse than anything.
        let hit = match (&better, valid(&v), valid(&best)) {
            (_, None, None) | (Val::Const(..), ..) => open.take_true(&better),
            (Val::Col(c), new, old) => {
                let Values::Bool(is) = &c.values else {
                    unreachable!("a comparison is boolean")
                };
                let set = |m: Option<&Bitmap>, i| m.is_none_or(|m| m.get(i));
                open.take(|i| set(new, i) && (!set(old, i) || is[i] != 0))
            }
        };
        let mut merge = Merge::new(ty, n, sel.len(), env)?;
        best = match merge.put(v, Sel::Some(&hit))? {
            Some(whole) => whole,
            None => match merge.put(best, open.rows())? {
                Some(whole) => whole,
                None => merge.done()?,
            },
        };
    }
    Ok(best)
}

fn valid<'v>(v: &'v Val<'_>) -> Option<&'v Bitmap> {
    match v {
        Val::Col(c) => c.validity.as_ref(),
        Val::Const(..) => None,
    }
}

/// [`extreme`] of two columns of integers without nulls, or of one and a
/// constant: a loop the compiler vectorizes.
fn whole_numbers(greatest: bool, a: &Val<'_>, b: &Val<'_>, n: usize) -> Option<Column> {
    let (first, second) = match (a, b) {
        (Val::Col(c), o) | (o, Val::Col(c)) => (c, o),
        _ => return None,
    };
    if valid(a).or(valid(b)).is_some() {
        return None;
    }
    macro_rules! each {
        ($($kind:ident)*) => {
            match &first.values {
                $(Values::$kind(x) => {
                    let one;
                    let y = match second {
                        Val::Col(c) => &c.values,
                        Val::Const(d, ty) => {
                            one = broadcast(d, *ty, n, Sel::All(n), None).ok()?;
                            &one.values
                        }
                    };
                    let Values::$kind(y) = y else { return None };
                    let pairs = x[..n].iter().zip(&y[..n]);
                    Values::$kind(if greatest {
                        pairs.map(|(x, y)| *x.max(y)).collect()
                    } else {
                        pairs.map(|(x, y)| *x.min(y)).collect()
                    })
                })*
                _ => return None,
            }
        };
    }
    let values = each!(I16 I32 I64);
    Some(Column {
        ty: a.ty(),
        values,
        validity: None,
        charge: None,
    })
}

/// `NULLIF`: compared as the right's type, and given as the left is.
pub(super) fn null_if<'b>(
    (left, right): (&Expr, &Expr),
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let l = match eval(left, batch, sel, env)? {
        l @ Val::Const(..) => Val::Col(Cow::Owned(l.into_column(batch.len, sel, env)?)),
        l => l,
    };
    let r = eval(right, batch, sel, env)?;
    let as_right = match Func::comparable(l.ty().kind, r.ty().kind) {
        Some(f) => f.kernel(&[view(&l)], batch.len, sel, env)?,
        None => view(&l),
    };
    let equal = cmp::compare(BinaryOp::Eq, as_right, r, batch.len, sel)?;
    let hit = Open::new(sel).take_true(&equal);
    if hit.is_empty() {
        return Ok(l);
    }
    let mut out = l.into_column(batch.len, sel, env)?;
    let valid = out
        .validity
        .get_or_insert_with(|| Bitmap::all_set(batch.len));
    hit.iter().for_each(|&i| valid.set(i as usize, false));
    Ok(Val::Col(Cow::Owned(out)))
}
