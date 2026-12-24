//! What window functions read: columns of the input, or computed beside them for every row as it
//! comes. A row whose value cannot be computed fails only the rows that read it, as Postgres
//! computes a value when a function asks for it.

use std::borrow::Cow;

use crate::batch::{Batch, Bitmap, Column, Sel, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::{Val, broadcast, eval};
use crate::expr::Expr;
use crate::scalar::eval::Env;
use crate::types::{Datum, Field, SqlType};

/// One value of each row.
struct Arg {
    /// None for whether the filter holds.
    expr: Option<Expr>,
    /// Null where it is not true.
    filter: Option<Expr>,
    ty: SqlType,
    /// Its column among the buffered ones.
    at: usize,
    /// The rows it could not be computed for, ascending.
    bad: Vec<(i64, ExecError)>,
    size: Size,
}

/// What the kept values of an argument take.
#[derive(Clone, Copy, Default)]
pub(super) struct Size {
    /// The longest of them, if they are strings.
    pub(super) longest: usize,
    /// All of them together, about, nulls aside.
    pub(super) held: usize,
    /// How many there are, nulls too.
    pub(super) rows: usize,
    /// How many are not null.
    pub(super) valued: usize,
}

impl Size {
    /// With rows `from..` of `c` too.
    fn and(&mut self, c: &Column, from: usize) {
        let rows = c.len() - from;
        let valued = match &c.validity {
            None => rows,
            Some(v) => (from..c.len()).filter(|&i| v.get(i)).count(),
        };
        self.held += valued * 16 + rows / 8;
        self.rows += rows;
        self.valued += valued;
        if let Values::Bytes { offsets, .. } = &c.values {
            let lengths = offsets[from..].windows(2).map(|w| (w[1] - w[0]) as usize);
            for n in lengths {
                self.longest = self.longest.max(n);
                self.held += n;
            }
        }
    }
}

/// All of them. The input's columns come first in the buffer, then the computed ones.
pub(super) struct Args {
    list: Vec<Arg>,
    /// The number of buffered columns.
    pub(super) width: usize,
}

impl Args {
    pub(super) fn new(inputs: usize) -> Args {
        Args {
            list: Vec::new(),
            width: inputs,
        }
    }

    /// Adds `expr` where `filter` is true, and returns its number: the same one for the same.
    pub(super) fn add(
        &mut self,
        expr: Option<&Expr>,
        filter: Option<&Expr>,
        input: &[Field],
    ) -> Result<usize> {
        let same = |a: &Arg| (a.expr.as_ref(), a.filter.as_ref()) == (expr, filter);
        let draws = expr.into_iter().chain(filter).any(Expr::is_volatile);
        if let Some(i) = self.list.iter().position(same)
            && !draws
        {
            return Ok(i);
        }
        let at = match (expr, filter) {
            (Some(Expr::Column(i)), None) => *i,
            _ => {
                self.width += 1;
                self.width - 1
            }
        };
        self.list.push(Arg {
            expr: expr.cloned(),
            filter: filter.cloned(),
            ty: expr.map_or(Ok(SqlType::BOOL), |e| e.ty(input))?,
            at,
            bad: Vec::new(),
            size: Size::default(),
        });
        Ok(self.list.len() - 1)
    }

    /// Where argument `i` is among the buffered columns, and its type.
    pub(super) fn place(&self, i: usize) -> (usize, SqlType) {
        (self.list[i].at, self.list[i].ty)
    }

    /// The first row of `from..to` that argument `i` could not be computed for.
    pub(super) fn bad(&self, i: usize, from: i64, to: i64) -> Option<(i64, &ExecError)> {
        let bad = &self.list[i].bad;
        let at = bad.partition_point(|(row, _)| *row < from);
        bad.get(at).filter(|b| b.0 < to).map(|(row, e)| (*row, e))
    }

    /// Whether every row of argument `i` has a value.
    pub(super) fn good(&self, i: usize) -> bool {
        self.list[i].bad.is_empty()
    }

    /// Bytes that the errors take, about.
    pub(super) fn bytes(&self) -> usize {
        let bad = self.list.iter().map(|a| a.bad.len());
        bad.sum::<usize>() * (size_of::<(i64, ExecError)>() + 128)
    }

    /// Forgets the errors of the rows before `row`.
    pub(super) fn forget(&mut self, row: i64) {
        for a in &mut self.list {
            a.bad.retain(|(r, _)| *r >= row);
        }
    }

    /// What argument `i` takes.
    pub(super) fn size(&self, i: usize) -> Size {
        self.list[i].size
    }

    /// Takes in the sizes of the rows of `columns` from the one at `from` on; all anew if that is 0.
    pub(super) fn weigh(&mut self, columns: &[Column], from: usize) {
        for a in &mut self.list {
            if from == 0 {
                a.size = Size::default();
            }
            a.size.and(&columns[a.at], from);
        }
    }

    /// Computes those that are computed for the live rows of `b`, the first of which is number
    /// `first`; `give` gets each with its place. They have a row for each of `b`'s.
    pub(super) fn compute(
        &mut self,
        b: &Batch,
        first: i64,
        inputs: usize,
        env: &Env<'_>,
        give: &mut dyn FnMut(usize, &Column) -> Result<()>,
    ) -> Result<()> {
        for a in self.list.iter_mut().filter(|a| a.at >= inputs) {
            let live = b.live();
            let mut held: Option<Vec<u32>> = None;
            if let Some(f) = &a.filter {
                let test = column(f, b, live, first, env, &mut a.bad)?;
                let mut rows = Vec::with_capacity(live.len());
                live.for_each(|i| {
                    if test.datum(i) == Datum::Bool(true) {
                        rows.push(i as u32);
                    }
                });
                if a.expr.is_none() {
                    let mut test = test.into_owned();
                    test.validity = Some(only(b.len, &rows, None));
                    give(a.at, &test)?;
                    continue;
                }
                held = Some(rows);
            }
            let Some(e) = &a.expr else { continue };
            let Some(rows) = held else {
                give(a.at, &*column(e, b, live, first, env, &mut a.bad)?)?;
                continue;
            };
            let mut bad = Vec::new();
            let mut c = column(e, b, Sel::Some(&rows), 0, env, &mut bad)?.into_owned();
            // They are numbered by the rows that passed.
            let mut number = 0;
            let mut numbers = vec![0; b.len];
            live.for_each(|i| {
                numbers[i] = number;
                number += 1;
            });
            let of = |n: i64| first + numbers[rows[n as usize] as usize];
            a.bad.extend(bad.into_iter().map(|(n, e)| (of(n), e)));
            a.bad.sort_by_key(|(row, _)| *row);
            c.validity = Some(only(b.len, &rows, c.validity.as_ref()));
            give(a.at, &c)?;
        }
        Ok(())
    }
}

/// The bits of `rows` alone, those that `also` has if there is such.
fn only(len: usize, rows: &[u32], also: Option<&Bitmap>) -> Bitmap {
    let mut bits = Bitmap::all_clear(len);
    for r in rows.iter().map(|&r| r as usize) {
        bits.set(r, also.is_none_or(|b| b.get(r)));
    }
    bits
}

/// The values of `e` for the rows `sel` of `b`, null for those that fail, which go to `bad`: the
/// `n`th of `sel` as `first + n`.
fn column<'b>(
    e: &Expr,
    b: &'b Batch,
    sel: Sel<'_>,
    first: i64,
    env: &Env<'_>,
    bad: &mut Vec<(i64, ExecError)>,
) -> Result<Cow<'b, Column>> {
    let whole = match eval(e, b, sel, env) {
        Ok(Val::Col(c)) => return Ok(c),
        Ok(Val::Const(d, ty)) => broadcast(&d, ty, b.len, sel, env.budget),
        Err(e) => Err(e),
    };
    match whole {
        Ok(c) => return Ok(Cow::Owned(c)),
        Err(e) if e.state == SqlState::OutOfMemory => return Err(e),
        Err(_) => {}
    }
    let mut values = vec![Datum::Null; b.len];
    let mut ty = None;
    let mut n = first;
    let mut fatal = None;
    sel.for_each(|i| {
        match eval(e, b, Sel::Some(&[i as u32]), env) {
            Ok(v) => {
                ty = Some(v.ty());
                values[i] = match v {
                    Val::Col(c) => c.datum(i),
                    Val::Const(d, _) => d,
                };
            }
            Err(e) if e.state == SqlState::OutOfMemory => fatal = Some(e),
            Err(e) => bad.push((n, e)),
        }
        n += 1;
    });
    if let Some(e) = fatal {
        return Err(e);
    }
    let ty = match ty {
        Some(ty) => ty,
        None => {
            let fields: Vec<_> = (b.columns.iter())
                .map(|c| Field::new("", c.ty, true))
                .collect();
            e.ty(&fields)?
        }
    };
    Ok(Cow::Owned(Column::from_datums(ty, &values)?))
}

/// A number that a function is told: the same for all rows, or each row's own.
pub(super) enum Told {
    /// None for null.
    Once(Option<i64>),
    Each(usize),
}

impl Told {
    /// What `e`, over the input's columns, says.
    pub(super) fn of(e: &Expr, args: &mut Args, input: &[Field], env: &Env<'_>) -> Result<Told> {
        Ok(match e {
            Expr::Literal { .. } | Expr::Param { .. } | Expr::InitRef { .. } => {
                let d = crate::scalar::eval::eval_row(e, &[], env)?;
                Told::Once(crate::scalar::ops::int_value(&d))
            }
            _ => Told::Each(args.add(Some(e), None, input)?),
        })
    }
}
