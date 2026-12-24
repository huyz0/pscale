//! What the sides of a set operation become once their columns have the same types.

use pscale_exec::sets::SetFunc;

use super::{Column, Part, Rows, Union};
use crate::bind::{Binder, keep_only, one_row};
use crate::error::{SqlError, SqlResult};
use crate::ir::{AggCall, ColId, Expr, Rel, SetCall, Value};
use crate::types::{BOOL, INT4, INT8, SqlType};

/// `count()` and `generate_series(bigint, bigint)` in `pg_proc`.
const COUNT: u32 = 2803;
const SERIES: u32 = 1069;

fn number(value: i64, ty: u32) -> Expr {
    Expr::Const {
        value: Value::Int(value),
        ty: SqlType::new(ty),
        slot: None,
    }
}

/// `l op r` of two `bigint`s.
fn compare(op: &str, l: Expr, r: Expr) -> SqlResult<Expr> {
    let found = crate::resolve::oper(op, Some(INT8), INT8)?;
    Ok(Expr::Op {
        oid: found.oid,
        args: vec![l, r],
        ty: SqlType::new(found.result),
    })
}

/// `count(*) FILTER (WHERE side = n)`.
fn count_of(side: ColId, n: i64) -> SqlResult<AggCall> {
    let equal = crate::resolve::oper("=", Some(INT4), INT4)?;
    let side = Expr::Col {
        id: side,
        ty: SqlType::new(INT4),
    };
    Ok(AggCall {
        oid: COUNT,
        name: "count",
        arg: None,
        second: None,
        distinct: false,
        order: Vec::new(),
        filter: Some(Expr::Op {
            oid: equal.oid,
            args: vec![side, number(n, INT4)],
            ty: SqlType::new(BOOL),
        }),
        direct: Vec::new(),
        ty: SqlType::new(INT8),
    })
}

/// Which of its rows an `INTERSECT` or `EXCEPT` keeps.
pub(super) struct Kept {
    pub except: bool,
    pub all: bool,
}

impl Binder<'_> {
    /// `part` with those of its columns that `casts` has a value for replaced by it.
    pub(super) fn cast(&mut self, part: &mut Part, casts: Vec<Option<Expr>>) {
        if casts.iter().all(Option::is_none) {
            return;
        }
        let rows = std::mem::replace(&mut part.rows, Rows::One(one_row()));
        let old: Vec<ColId> = part.cols.iter().map(|c| c.id).collect();
        let input = self.seal(rows, &mut part.cols);
        let mut exprs = Vec::with_capacity(casts.len());
        for ((c, cast), old) in part.cols.iter_mut().zip(casts).zip(old) {
            let mut e = cast.unwrap_or(Expr::Col { id: old, ty: c.ty });
            rename(&mut e, old, c.id);
            c.id = self.new_col("", &c.name);
            c.ty = e.ty();
            c.bare = None;
            exprs.push((c.id, e));
        }
        part.rows = Rows::One(project(input, exprs));
    }

    /// The rows of both sides, and of the unions that they are, if one grouping does for all
    /// (`plan_union_children`).
    pub(super) fn union(
        &mut self,
        left: Part,
        right: Part,
        cols: &mut [Column],
        distinct: bool,
    ) -> Union {
        let mut out = Union {
            distinct,
            members: Vec::new(),
            cols: Vec::new(),
        };
        for mut side in [left, right] {
            match side.rows {
                Rows::Union(u) if distinct || !u.distinct => {
                    if out.members.is_empty() {
                        // A long chain leans to the left: it is not copied at each step.
                        out.members = u.members;
                        out.cols = u.cols;
                    } else {
                        out.members.extend(u.members);
                    }
                }
                rows => {
                    let rel = self.seal(rows, &mut side.cols);
                    let ids: Vec<ColId> = side.cols.iter().map(|c| c.id).collect();
                    out.members.push(keep_only(rel, &ids));
                }
            }
        }
        if out.cols.is_empty() {
            let new = cols.iter().map(|c| (self.new_col("", &c.name), c.ty));
            out.cols = new.collect();
        }
        for (c, (id, ty)) in cols.iter_mut().zip(&mut out.cols) {
            c.id = *id;
            *ty = c.ty;
        }
        out
    }

    /// The relation of `rows`, whose columns become `cols`.
    pub(in crate::bind) fn seal(&mut self, rows: Rows, cols: &mut [Column]) -> Rel {
        let u = match rows {
            Rows::One(rel) => return rel,
            Rows::Union(u) => u,
        };
        let rel = Rel::Append {
            inputs: u.members,
            whole: false,
            cols: u.cols,
        };
        match u.distinct {
            false => rel,
            // All rows without columns are equal.
            true if cols.is_empty() => Rel::Limit {
                input: Box::new(rel),
                limit: Some(number(1, INT8)),
                offset: None,
            },
            true => Rel::Aggregate {
                input: Box::new(rel),
                groups: self.regrouped(cols),
                aggs: Vec::new(),
            },
        }
    }

    /// `cols` as the keys of a grouping, whose columns they then are.
    fn regrouped(&mut self, cols: &mut [Column]) -> Vec<(ColId, Expr)> {
        let mut groups = Vec::with_capacity(cols.len());
        for c in cols {
            let old = Expr::Col { id: c.id, ty: c.ty };
            c.id = self.new_col("", &c.name);
            groups.push((c.id, old));
        }
        groups
    }

    /// `INTERSECT` and `EXCEPT`: a row that the left side has `l` times and the right side `r`
    /// times.
    pub(super) fn kept(
        &mut self,
        left: Part,
        right: Part,
        cols: &mut [Column],
        how: &Kept,
    ) -> SqlResult<Rel> {
        let mut inputs = Vec::with_capacity(2);
        for (n, mut side) in [(0, left), (1, right)] {
            let rel = self.seal(side.rows, &mut side.cols);
            let mut exprs = Vec::with_capacity(side.cols.len() + 1);
            for c in &side.cols {
                let id = self.new_col("", &c.name);
                exprs.push((id, Expr::Col { id: c.id, ty: c.ty }));
            }
            exprs.push((self.new_col("", ""), number(n, INT4)));
            inputs.push(project(rel, exprs));
        }
        let mut both = Vec::with_capacity(cols.len() + 1);
        for c in cols.iter_mut() {
            c.id = self.new_col("", &c.name);
            both.push((c.id, c.ty));
        }
        let side = self.new_col("", "");
        both.push((side, SqlType::new(INT4)));
        let groups = self.regrouped(cols);
        let (l, r) = (self.new_col("", ""), self.new_col("", ""));
        let grouped = Rel::Aggregate {
            input: Box::new(Rel::Append {
                inputs,
                whole: how.except,
                cols: both,
            }),
            groups,
            aggs: vec![(l, count_of(side, 0)?), (r, count_of(side, 1)?)],
        };
        let ty = SqlType::new(INT8);
        let (l, r) = (Expr::Col { id: l, ty }, Expr::Col { id: r, ty });
        let rel = if how.all {
            let times = match how.except {
                true => compare("-", l, r)?,
                false => Expr::Extreme {
                    greatest: false,
                    args: vec![l, r],
                    ty,
                },
            };
            let func = SetFunc::by_oid(SERIES)
                .ok_or_else(|| SqlError::internal("generate_series is not known"))?;
            Rel::Expand {
                input: Box::new(grouped),
                sets: vec![SetCall {
                    func,
                    args: vec![number(1, INT8), times],
                    cols: vec![(self.new_col("", ""), ty)],
                }],
                ordinality: None,
                outer: false,
                on: None,
            }
        } else {
            let other = if how.except { "=" } else { ">" };
            Rel::Filter {
                input: Box::new(grouped),
                pred: Expr::And(vec![
                    compare(">", l, number(0, INT8))?,
                    compare(other, r, number(0, INT8))?,
                ]),
            }
        };
        let ids: Vec<ColId> = cols.iter().map(|c| c.id).collect();
        Ok(keep_only(rel, &ids))
    }
}

/// `exprs` over `input`, computed by its own projection if that is what it is: `exprs` read each
/// of its columns once at most.
fn project(input: Rel, mut exprs: Vec<(ColId, Expr)>) -> Rel {
    let input = match input {
        Rel::Project {
            input,
            exprs: inner,
        } if !inner.iter().any(|(_, e)| e.is_volatile()) => {
            for (_, e) in &mut exprs {
                put(e, &inner);
            }
            input
        }
        rel => Box::new(rel),
    };
    Rel::Project { input, exprs }
}

/// Replaces the columns of `e` that `by` computes by what computes them.
fn put(e: &mut Expr, by: &[(ColId, Expr)]) {
    if let Expr::Col { id, .. } = e {
        if let Some((_, x)) = by.iter().find(|(c, _)| c == id) {
            *e = x.clone();
        }
        return;
    }
    e.children_mut().into_iter().for_each(|c| put(c, by));
}

/// Has `e` read column `new` for `old`.
fn rename(e: &mut Expr, old: ColId, new: ColId) {
    if let Expr::Col { id, .. } = e
        && *id == old
    {
        *id = new;
    }
    e.children_mut()
        .into_iter()
        .for_each(|c| rename(c, old, new));
}
