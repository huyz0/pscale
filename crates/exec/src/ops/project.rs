//! Projection: columns passed on, and expressions computed over a batch.

use std::sync::Arc;

use super::basic::{only_take_numbers, set};
use super::prefix::{Stop, first_failure};
use super::{BoxedOp, Context, Cut, Known, Lacked, Operator, Part, Told, Wanted};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{Val, eval, per_row};
use crate::expr::Expr;
use crate::plan::SortKey;
use crate::scalar::eval::Env;
use crate::types::{Datum, Schema};

/// A select list and what is known of it, made once for a plan that is run many times.
#[derive(Debug)]
pub(crate) struct List {
    exprs: Vec<Expr>,
    /// Per output column: the input column it moves, or `usize::MAX` for
    /// a computed one.
    picks: Vec<usize>,
    /// Per output column: whether its input column is picked again, so it
    /// is cloned rather than moved.
    shared: Vec<bool>,
    /// The expressions computed together, row by row: with several calls
    /// that draw random numbers, the order they draw in is the rows'.
    together: Vec<usize>,
    /// Whether one of them acts: then each row is a batch, computed once, in the list's order,
    /// so that nothing is done for a row that a `LIMIT` above does not ask for.
    acts: bool,
}

impl List {
    pub(super) fn new(exprs: Vec<Expr>) -> List {
        let picks: Vec<usize> = exprs
            .iter()
            .map(|e| match e {
                Expr::Column(i) => *i,
                _ => usize::MAX,
            })
            .collect();
        let shared = picks
            .iter()
            .map(|&i| i != usize::MAX && picks.iter().filter(|&&p| p == i).count() > 1)
            .collect();
        let calls: Vec<usize> = exprs.iter().map(Expr::volatile_calls).collect();
        let acts = exprs.iter().any(Expr::acts);
        let together = if acts {
            (0..picks.len())
                .filter(|&k| picks[k] == usize::MAX)
                .collect()
        } else if calls.iter().sum::<usize>() > 1 {
            (0..calls.len()).filter(|&k| calls[k] > 0).collect()
        } else {
            Vec::new()
        };
        List {
            exprs,
            picks,
            shared,
            together,
            acts,
        }
    }

    /// What is computed, and which of it row by row: nothing that acts if `apart`, when each may be
    /// computed for all rows before the next.
    fn computed(&self, apart: bool) -> (&[Expr], &[usize]) {
        let together = match self.acts && apart {
            true => &[],
            false => &self.together[..],
        };
        (&self.exprs, together)
    }

    pub(super) fn exprs(&self) -> &[Expr] {
        &self.exprs
    }
}

/// The select list: one column per expression over the input's columns.
pub struct Project {
    input: BoxedOp,
    list: Arc<List>,
    schema: Arc<Schema>,
    batch: Batch,
    /// Computed columns, refilled per batch.
    computed: Vec<Option<Column>>,
    /// An error held back until more rows are asked for.
    pending: Option<ExecError>,
    /// Rows of `batch` still to compute, `piece` at a time, where they did
    /// not fit in the query's memory together.
    rest: Vec<u32>,
    piece: usize,
    /// Whether an expression acts and is not known to do so whatever the order of the rows.
    acts: bool,
}

impl Project {
    /// `exprs` over `input`'s columns.
    pub fn new(input: BoxedOp, exprs: Vec<Expr>, schema: impl Into<Arc<Schema>>) -> Project {
        Project::of(input, Arc::new(List::new(exprs)), schema.into())
    }

    /// `list` over `input`'s columns.
    pub(super) fn of(input: BoxedOp, list: Arc<List>, schema: Arc<Schema>) -> Project {
        Project {
            input,
            computed: Vec::with_capacity(list.exprs.len()),
            acts: list.acts,
            list,
            schema,
            batch: Batch::empty(),
            pending: None,
            rest: Vec::new(),
            piece: 0,
        }
    }
}

impl Project {
    /// The next row alone, where an expression acts.
    fn one(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        while self.rest.is_empty() {
            if !self.input.next(cx, &mut self.batch)? {
                return Ok(false);
            }
            let rest = &mut self.rest;
            self.batch.live().for_each(|i| rest.push(i as u32));
            rest.reverse();
        }
        let row: Vec<u32> = self.rest.pop().into_iter().collect();
        let columns = self.batch.columns.iter().map(|c| c.gather(&row));
        let row = Batch::new(columns.collect(), 1);
        let exprs = self.list.computed(!self.acts);
        compute(exprs, &row, Sel::All(1), &cx.env, &mut self.computed)?;
        let columns = self.computed.drain(..).zip(&self.list.picks);
        let columns = columns.map(|(c, &i)| c.unwrap_or_else(|| row.columns[i].clone()));
        *out = Batch::new(columns.collect(), 1);
        Ok(true)
    }
}

impl Project {
    /// The input's columns that these output columns are.
    fn below(&self, columns: &[Option<usize>]) -> Vec<Option<usize>> {
        let below = |c: &Option<usize>| match self.list.exprs.get((*c)?) {
            Some(Expr::Column(i)) => Some(*i),
            _ => None,
        };
        columns.iter().map(below).collect()
    }
}

impl Operator for Project {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn bound(&mut self, rows: u64) {
        self.input.bound(rows);
    }

    fn cut(&mut self, mut cut: Cut) {
        // An expression could fail on a row that is not wanted, and has to.
        if self.list.exprs.iter().all(|e| matches!(e, Expr::Column(_))) {
            cut.column = self.list.picks[cut.column];
            self.input.cut(cut);
        }
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        // The batch handed out before is not read again: what it holds is
        // free for this one.
        for c in &mut out.columns {
            if c.charge.is_some() {
                *c = Column::with_capacity(c.ty, 0)?;
            }
        }
        if self.acts {
            return self.one(cx, out);
        }
        if !self.rest.is_empty() {
            let rest = self.rest.split_off(self.piece.min(self.rest.len()));
            self.batch.sel = Some(std::mem::replace(&mut self.rest, rest));
        } else if !self.input.next(cx, &mut self.batch)? {
            return Ok(false);
        }
        let n = self.batch.len;
        // Plain column references move (or, read twice, clone); the rest
        // evaluate over the live rows, all before any column moves.
        let (exprs, batch, env) = (self.list.computed(!self.acts), &self.batch, &cx.env);
        if let Err(e) = compute(exprs, batch, batch.live(), env, &mut self.computed) {
            // The columns before the one that failed hold their memory.
            self.computed.clear();
            let mut scratch = Vec::new();
            let (mut rows, stop) = first_failure(batch.live(), e, |s| {
                compute(exprs, batch, s, env, &mut scratch)
            });
            scratch.clear();
            match stop {
                Stop::Row(e) => {
                    self.pending = Some(e);
                    self.rest.clear();
                }
                Stop::Memory(_) => {
                    // Half of what fits, so that the operators above have
                    // room too.
                    self.piece = rows.len().div_ceil(2).max(1);
                    let mut rest = Vec::with_capacity(batch.rows());
                    batch.live().for_each(|i| rest.push(i as u32));
                    rows = rest.drain(..self.piece.min(batch.rows())).collect();
                    rest.append(&mut self.rest);
                    self.rest = rest;
                }
            }
            compute(exprs, batch, Sel::Some(&rows), env, &mut self.computed)?;
            self.batch.sel = Some(rows);
        }
        // The input columns are read again for the rows that are left.
        let last = self.rest.is_empty();
        out.columns.truncate(self.list.exprs.len());
        for k in 0..self.list.exprs.len() {
            match self.computed[k].take() {
                Some(c) => set(out, k, c),
                None => {
                    let i = self.list.picks[k];
                    if self.list.shared[k] || !last {
                        let c = self.batch.columns[i].clone();
                        set(out, k, c);
                    } else if k < out.columns.len()
                        && out.columns[k].ty.kind == self.batch.columns[i].ty.kind
                    {
                        std::mem::swap(&mut out.columns[k], &mut self.batch.columns[i]);
                    } else {
                        // `out` has no column to give for it.
                        let c = &mut self.batch.columns[i];
                        let empty = Column::with_capacity(c.ty, 0)?;
                        set(out, k, std::mem::replace(c, empty));
                    }
                }
            }
        }
        out.len = n;
        std::mem::swap(&mut out.sel, &mut self.batch.sel);
        Ok(true)
    }

    fn again(&mut self) -> bool {
        self.pending = None;
        self.rest.clear();
        self.input.again()
    }

    fn told(&self) -> Told {
        Told {
            by_key: self.input.told().by_key,
            ..Told::default()
        }
    }

    fn expect(&mut self, rows: usize) {
        self.input.expect(rows);
    }

    fn all(&mut self) {
        if self.acts {
            if !takes_apart(&self.list.exprs) {
                return;
            }
            self.acts = false;
        }
        self.input.all();
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        // Each row makes such a call, whether it is wanted or not.
        !self.list.exprs.iter().any(Expr::is_volatile) && self.input.finds(&self.below(columns))
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        self.pending = None;
        self.rest.clear();
        self.input.only(&Wanted {
            columns: self.below(&keys.columns),
            keys: Arc::clone(&keys.keys),
        })
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        if !self.list.exprs.iter().any(Expr::is_volatile) {
            self.input.lacks(&self.below(columns), keys);
        }
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        let below = |k: &SortKey| {
            let Expr::Column(c) = k.expr else {
                return None;
            };
            let expr = self.list.exprs.get(c)?;
            matches!(expr, Expr::Column(_)).then(|| SortKey {
                expr: expr.clone(),
                ..k.clone()
            })
        };
        if let Some(keys) = keys.iter().map(below).collect::<Option<Vec<_>>>() {
            self.input.first(&keys, rows);
        }
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        if !self.list.exprs.iter().all(|e| known.allows(e)) {
            return None;
        }
        let input = self.input.fork(known)?;
        let schema = Arc::clone(&self.schema);
        Some(Box::new(Project::of(input, Arc::clone(&self.list), schema)))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        self.input.split()
    }

    fn feed(&mut self, part: Part) {
        self.input.feed(part);
    }
}

/// Whether each of `exprs` may be computed for all rows before the next: what acts are `nextval`s,
/// each of another sequence, and nothing else is volatile.
pub(super) fn takes_apart(exprs: &[Expr]) -> bool {
    let mut of: Vec<u64> = Vec::new(); // ALLOC: the calls of a select list
    let mut calls = 0;
    for e in exprs {
        calls += e.volatile_calls();
        e.visit(&mut |e| {
            if let Expr::Func { func, args } = e
                && func.takes_numbers()
                && let Some(id) = args.first().and_then(relation)
                && !of.contains(&id)
            {
                of.push(id);
            }
        });
    }
    calls == of.len() || (calls == 1 && only_take_numbers(exprs.iter()))
}

/// The number of a relation that is written as one, as in a default.
fn relation(e: &Expr) -> Option<u64> {
    match e {
        Expr::Literal { value, .. } => match value {
            Datum::Word(_, id) => u64::try_from(*id).ok(),
            Datum::Text(id) => id.parse().ok(),
            _ => None,
        },
        Expr::Cast { arg, .. } => relation(arg),
        _ => None,
    }
}

/// Evaluates every expression that is not a plain column over `sel`, those
/// numbered by the second list row by row.
fn compute(
    (exprs, together): (&[Expr], &[usize]),
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<Option<Column>>,
) -> Result<()> {
    out.clear();
    for (k, e) in exprs.iter().enumerate() {
        out.push(match e {
            Expr::Column(_) => None,
            _ if together.contains(&k) => None,
            _ => Some(match eval(e, batch, sel, env)? {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, ty) => crate::eval::broadcast(&d, ty, batch.len, sel, env.budget)?,
            }),
        });
    }
    if !together.is_empty() {
        let each: Vec<&Expr> = together.iter().map(|&k| &exprs[k]).collect();
        for (k, c) in together.iter().zip(per_row(&each, batch, sel, env)?) {
            out[*k] = Some(c);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testgen::call;
    use crate::types::{SqlType, TypeKind};

    #[test]
    fn numbers_of_one_sequence_are_taken_row_by_row() {
        let of = |name, id| {
            let id = Expr::Literal {
                value: Datum::Word(TypeKind::Regclass, id),
                ty: SqlType::of(TypeKind::Regclass),
            };
            call(name, &[TypeKind::Regclass], vec![id])
        };
        let next = |id| of("nextval", id);
        let each = call("nextval", &[TypeKind::Regclass], vec![Expr::Column(0)]);
        let named = |s: &str| {
            let name = Expr::lit(Datum::Text(s.into())).cast(SqlType::of(TypeKind::Regclass));
            call("nextval", &[TypeKind::Regclass], vec![name])
        };
        let random = call("random", &[], vec![]);
        for (exprs, together) in [
            (vec![next(1), Expr::Column(0)], true),
            (vec![next(1), next(2)], true),
            (vec![next(1), Expr::Column(0), next(1)], false),
            (vec![next(1), of("currval", 1)], false),
            (vec![next(1), of("currval", 2)], false),
            (vec![each.clone()], true),
            (vec![each, next(1)], false),
            (vec![next(1), named("2")], true),
            (vec![next(1), named("1")], false),
            (vec![named("s")], true),
            (vec![named("s"), named("t")], false),
            (vec![next(1), random], false),
        ] {
            assert_eq!(takes_apart(&exprs), together, "{exprs:?}");
        }
    }
}
