//! Subqueries: an uncorrelated scalar subquery becomes an init value computed once, as does an
//! uncorrelated `EXISTS` (Postgres's initplan, which gates the query before its input is read);
//! an `EXISTS`, `IN` or `= ANY` conjunct of a `WHERE` that reads the outer query becomes a semi
//! join (its negation an anti join), with the subquery's correlated conjuncts moved into the
//! join's condition.

use super::inits::Init;
use crate::bind::Statement;
use crate::error::{SqlError, SqlResult};
use crate::ir::{BoolTest, ColId, Expr, JoinKind, Rel, SubqueryKind, Value};
use crate::types::{self, SqlType};

/// Where hoisted subqueries go: the inits, and the next unused column id.
pub(crate) struct Inits {
    pub all: Vec<Init>,
    pub next_col: ColId,
    /// Which init each query of a `WITH` met so far is.
    with: std::collections::BTreeMap<u32, usize>,
}

impl Inits {
    pub fn new(next_col: ColId) -> Self {
        let (all, with) = Default::default();
        Inits {
            all,
            next_col,
            with,
        }
    }

    fn push(&mut self, init: Init) -> usize {
        self.all.push(init);
        self.all.len() - 1
    }
}

/// Makes the queries of a `WITH`, taken out of `rel`, inits.
fn hoist_with(rel: &mut Rel, init: &mut Inits) {
    let Rel::With {
        queries,
        defs,
        input,
    } = std::mem::replace(rel, crate::bind::one_row())
    else {
        return;
    };
    let mut defs = defs.into_iter();
    for (id, work) in queries {
        let mut def = || {
            let mut r = defs.next()?;
            hoist_rel(&mut r, init);
            Some(r)
        };
        let Some(start) = def() else { continue };
        let at = match work {
            None => init.push(Init::Rows(start)),
            Some((work, distinct)) => {
                let Some(mut step) = defs.next() else {
                    continue;
                };
                // Under numbers of its own: nothing but the step's references reads them.
                let cols = start.output().into_iter().map(|(_, ty)| {
                    init.next_col += 1;
                    (init.next_col - 1, ty)
                });
                let cols = cols.collect();
                let work_at = init.push(Init::Work(cols));
                init.with.insert(work, work_at);
                hoist_rel(&mut step, init);
                init.push(Init::Recursion {
                    start,
                    step,
                    distinct,
                    work: work_at,
                })
            }
        };
        init.with.insert(id, at);
    }
    *rel = *input;
}

/// Replaces every uncorrelated scalar or `EXISTS` subquery in `rel` with [`Expr::Init`],
/// pushing its relation to the inits (inner ones first, so an init value reads only earlier
/// ones).
fn hoist_rel(rel: &mut Rel, init: &mut Inits) {
    while matches!(rel, Rel::With { .. }) {
        hoist_with(rel, init);
    }
    if let Rel::Common(c) = rel {
        let at = init.with.get(&c.id).copied().unwrap_or(usize::MAX);
        if let Some(Init::Work(cols)) = init.all.get(at) {
            c.from = cols.iter().map(|(id, _)| *id).collect();
        }
        c.id = u32::try_from(at).unwrap_or(u32::MAX);
        return;
    }
    rel.each_expr_mut(|e| hoist_expr(e, init));
    for i in rel.inputs_mut() {
        hoist_rel(i, init);
    }
}

fn hoist_expr(e: &mut Expr, init: &mut Inits) {
    if let Expr::Subquery {
        kind: kind @ (SubqueryKind::Scalar | SubqueryKind::Exists),
        rel,
        ty,
        correlated: false,
    } = e
    {
        let mut r = (**rel).clone();
        hoist_rel(&mut r, init);
        let exists = matches!(kind, SubqueryKind::Exists);
        if exists {
            // `true` from the first row, if any: null when there is none, so `IS TRUE`.
            let id = init.next_col;
            init.next_col += 1;
            r = Rel::Project {
                input: Box::new(Rel::Limit {
                    input: Box::new(r),
                    limit: Some(Expr::Const {
                        value: Value::Int(1),
                        ty: SqlType::new(types::INT8),
                        slot: None,
                    }),
                    offset: None,
                }),
                exprs: vec![(
                    id,
                    Expr::Const {
                        value: Value::Bool(true),
                        ty: SqlType::new(types::BOOL),
                        slot: None,
                    },
                )],
            };
        }
        let value = Expr::Init {
            index: init.push(Init::Value(r)),
            ty: *ty,
        };
        *e = if exists {
            Expr::BoolTest {
                arg: Box::new(value),
                test: BoolTest::IsTrue,
            }
        } else {
            value
        };
        return;
    }
    if let Expr::Subquery { rel, .. } = e {
        hoist_rel(rel, init);
    }
    for c in e.children_mut() {
        hoist_expr(c, init);
    }
}

/// Hoists the scalar subqueries of every relation and expression of `stmt`.
pub(crate) fn hoist(stmt: &mut Statement, init: &mut Inits) {
    let (rel, exprs): (&mut Rel, Vec<&mut Expr>) = match stmt {
        Statement::Select { rel, .. } => (rel, Vec::new()),
        Statement::Insert {
            source, returning, ..
        }
        | Statement::Delete {
            source, returning, ..
        } => (source, returning.iter_mut().map(|(_, e)| e).collect()),
        Statement::Update {
            source,
            assignments,
            returning,
            ..
        } => (
            source,
            assignments
                .iter_mut()
                .map(|(_, e)| e)
                .chain(returning.iter_mut().map(|(_, e)| e))
                .collect(),
        ),
    };
    hoist_rel(rel, init);
    for e in exprs {
        hoist_expr(e, init);
    }
}

fn conjuncts(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::And(args) => args.into_iter().for_each(|a| conjuncts(a, out)),
        e => out.push(e),
    }
}

fn and(mut v: Vec<Expr>) -> Option<Expr> {
    match v.len() {
        0 => None,
        1 => v.pop(),
        _ => Some(Expr::And(v)),
    }
}

fn reads_any(e: &Expr, ids: &[ColId]) -> bool {
    let mut cols = Vec::new();
    e.columns(&mut cols);
    cols.iter().any(|c| ids.contains(c))
}

/// `rel` with the conjuncts that read `outer` columns taken out of its top filters, which
/// pass through projections; `None` when an outer reference remains anywhere else.
fn decorrelate(rel: Rel, outer: &[ColId]) -> Option<(Rel, Vec<Expr>)> {
    match rel {
        Rel::Filter { input, pred } => {
            let (input, mut pulled) = decorrelate(*input, outer)?;
            let mut cs = Vec::new();
            conjuncts(pred, &mut cs);
            let (up, keep): (Vec<Expr>, Vec<Expr>) =
                cs.into_iter().partition(|c| reads_any(c, outer));
            pulled.extend(up);
            let rel = match and(keep) {
                Some(pred) => Rel::Filter {
                    input: Box::new(input),
                    pred,
                },
                None => input,
            };
            Some((rel, pulled))
        }
        Rel::Project { input, mut exprs } => {
            if exprs.iter().any(|(_, e)| reads_any(e, outer)) {
                return None;
            }
            let (input, pulled) = decorrelate(*input, outer)?;
            // The pulled conjuncts read the input's columns: keep those visible above.
            let mut need = Vec::new();
            for p in &pulled {
                p.columns(&mut need);
            }
            for (id, ty) in input.output() {
                if need.contains(&id) && !exprs.iter().any(|(e_id, _)| *e_id == id) {
                    exprs.push((id, Expr::Col { id, ty }));
                }
            }
            Some((
                Rel::Project {
                    input: Box::new(input),
                    exprs,
                },
                pulled,
            ))
        }
        other => {
            let mut free = Vec::new();
            other.free_columns(&mut free);
            (!free.iter().any(|c| outer.contains(c))).then_some((other, Vec::new()))
        }
    }
}

/// Whether `e`, over `r`'s rows, is never null: a non-null constant, or a column that cannot
/// be null in `r`, through casts.
fn non_null(e: &Expr, r: &Rel) -> bool {
    match e {
        Expr::Const { value, .. } => !matches!(value, crate::ir::Value::Null),
        Expr::Col { id, .. } => col_non_null(*id, r),
        Expr::Cast { arg, .. } => non_null(arg, r),
        _ => false,
    }
}

/// Whether column `id` of `r` is never null: a `NOT NULL` table column not on the nullable
/// side of an outer join, or one a filter tests `IS NOT NULL`, or `count`.
fn col_non_null(id: ColId, r: &Rel) -> bool {
    let has = |r: &Rel| r.output().iter().any(|(c, _)| *c == id);
    match r {
        Rel::Scan { table, cols } => cols
            .iter()
            .position(|c| *c == id)
            .is_some_and(|i| table.columns[i].not_null),
        Rel::Filter { input, pred } => {
            let mut cs = Vec::new();
            conjuncts(pred.clone(), &mut cs);
            cs.iter().any(|c| {
                matches!(c, Expr::IsNull { arg, negated: true }
                    if matches!(**arg, Expr::Col { id: x, .. } if x == id))
            }) || col_non_null(id, input)
        }
        Rel::Sort { input, .. } | Rel::Limit { input, .. } | Rel::With { input, .. } => {
            col_non_null(id, input)
        }
        Rel::Project { input, exprs } => exprs
            .iter()
            .find(|(c, _)| *c == id)
            .is_some_and(|(_, e)| non_null(e, input)),
        Rel::Join {
            kind, left, right, ..
        } => {
            if has(left) {
                matches!(
                    kind,
                    JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti
                ) && col_non_null(id, left)
            } else {
                *kind == JoinKind::Inner && col_non_null(id, right)
            }
        }
        Rel::Aggregate {
            input,
            groups,
            aggs,
        } => {
            groups
                .iter()
                .find(|(c, _)| *c == id)
                .is_some_and(|(_, e)| non_null(e, input))
                || aggs.iter().any(|(c, a)| *c == id && a.name == "count")
        }
        Rel::Expand { input, .. } => has(input) && col_non_null(id, input),
        Rel::Window { input, calls, .. } => match calls.iter().find(|(c, _)| *c == id) {
            Some((_, c)) => c.never_null(),
            None => col_non_null(id, input),
        },
        // Its columns are the inputs' by place.
        Rel::Append { inputs, cols, .. } => {
            let at = cols.iter().position(|(c, _)| *c == id);
            at.is_some_and(|at| {
                let mut each = inputs.iter();
                each.all(|i| col_non_null(i.output()[at].0, i))
            })
        }
        Rel::Values { .. } | Rel::Common(_) => false,
    }
}

/// The semi or anti join a `WHERE` conjunct stands for, if it is a subquery test.
fn as_join(c: &Expr, left: &Rel) -> SqlResult<Option<(JoinKind, Rel, Option<Expr>)>> {
    let (negated, sub) = match c {
        Expr::Not(inner) => (true, &**inner),
        e => (false, e),
    };
    let Expr::Subquery { kind, rel, .. } = sub else {
        return Ok(None);
    };
    let outer: Vec<ColId> = left.output().iter().map(|(id, _)| *id).collect();
    let mut free = Vec::new();
    rel.free_columns(&mut free);
    let Some((right, pulled)) = decorrelate((**rel).clone(), &free) else {
        return Err(SqlError::unsupported("this correlated subquery"));
    };
    if free.iter().any(|c| !outer.contains(c)) {
        return Err(SqlError::unsupported(
            "a subquery correlated beyond its query level",
        ));
    }
    let mut on = pulled;
    let kind = match kind {
        SubqueryKind::Exists => {
            if negated {
                JoinKind::Anti
            } else {
                JoinKind::Semi
            }
        }
        // The join would compute it anew for every row it is compared with.
        SubqueryKind::Any { arg, .. } if arg.is_volatile() => {
            return Err(SqlError::unsupported(
                "IN (SELECT ...) of a volatile function",
            ));
        }
        SubqueryKind::Any { arg, op } => {
            let (id, ty) = right
                .output()
                .first()
                .copied()
                .ok_or_else(|| SqlError::internal("a subquery without a column"))?;
            let ret = crate::pgcat::pg()
                .op_by_oid
                .get(op)
                .map(|&i| crate::pgcat::pg().operators[i].result)
                .unwrap_or(crate::types::BOOL);
            let test = Expr::Op {
                oid: *op,
                args: vec![(**arg).clone(), Expr::Col { id, ty }],
                ty: crate::types::SqlType::new(ret),
            };
            if negated {
                // `x NOT IN (s)` in a `WHERE` keeps a row only when no row of `s` makes the
                // test true or null: an anti join on `test IS NOT FALSE`, or on the test itself
                // when neither side can be null (then it can hash).
                if non_null(arg, left) && col_non_null(id, &right) {
                    on.push(test);
                } else {
                    on.push(Expr::BoolTest {
                        arg: Box::new(test),
                        test: BoolTest::IsNotFalse,
                    });
                }
                JoinKind::Anti
            } else {
                on.push(test);
                JoinKind::Semi
            }
        }
        SubqueryKind::Scalar => return Ok(None),
    };
    Ok(Some((kind, right, and(on))))
}

/// Whether `e` holds a subquery anywhere.
pub(super) fn holds_subquery(e: &Expr) -> bool {
    let mut found = false;
    e.visit(&mut |e| found |= matches!(e, Expr::Subquery { .. }));
    found
}

/// Rewrites every filter's subquery conjuncts into semi and anti joins under it.
pub(crate) fn semi_joins(rel: Rel) -> SqlResult<Rel> {
    Ok(match rel {
        // A filter with no subquery has no conjunct to turn into a join.
        Rel::Filter { input, pred } if !holds_subquery(&pred) => Rel::Filter {
            input: Box::new(semi_joins(*input)?),
            pred,
        },
        Rel::Filter { input, pred } => {
            let mut left = semi_joins(*input)?;
            let mut cs = Vec::new();
            conjuncts(pred, &mut cs);
            let mut rest = Vec::new();
            for c in cs {
                match as_join(&c, &left)? {
                    Some((kind, right, on)) => {
                        left = Rel::Join {
                            kind,
                            left: Box::new(left),
                            right: Box::new(semi_joins(right)?),
                            on,
                        };
                    }
                    None => rest.push(c),
                }
            }
            match and(rest) {
                Some(pred) => Rel::Filter {
                    input: Box::new(left),
                    pred,
                },
                None => left,
            }
        }
        mut other => {
            for i in other.inputs_mut() {
                let taken = std::mem::replace(
                    i,
                    Rel::Values {
                        rows: Vec::new(),
                        cols: Vec::new(),
                    },
                );
                *i = semi_joins(taken)?;
            }
            other
        }
    })
}
