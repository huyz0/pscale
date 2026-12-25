//! Joins whose right side reads the left. Functions run over the left's rows, and simple subqueries
//! are taken apart, so that what reads the left stands above it; where that cannot be, the join's
//! right side goes on reading its left, and the planner makes of it what it can.

use crate::error::{SqlError, SqlResult};
use crate::ir::{Expr, JoinKind, Rel};

/// The join of two `FROM` items.
pub(super) fn beside(kind: JoinKind, left: Rel, right: Rel, cond: Option<Expr>) -> SqlResult<Rel> {
    let joined = |left, right, on| Rel::Join {
        kind,
        left: Box::new(left),
        right: Box::new(right),
        on,
    };
    if !reads(&right, &left) {
        return Ok(joined(left, right, cond));
    }
    match kind {
        JoinKind::Inner if !is_simple(&right) => Ok(joined(left, right, cond)),
        JoinKind::Inner => {
            let rel = under(left, right)?;
            Ok(match cond {
                Some(pred) => Rel::Filter {
                    input: Box::new(rel),
                    pred,
                },
                None => rel,
            })
        }
        JoinKind::Left => match right {
            Rel::Expand {
                input,
                sets,
                ordinality,
                outer: false,
                ..
            } if is_one_row(&input) => Ok(Rel::Expand {
                input: Box::new(left),
                sets,
                ordinality,
                outer: true,
                on: cond,
            }),
            right => Ok(joined(left, right, cond)),
        },
        _ => Err(refused()),
    }
}

fn refused() -> SqlError {
    SqlError::unsupported("a function in a join that is outer to what it reads")
}

/// Whether `rel` can be taken apart (`is_simple_subquery`).
fn is_simple(rel: &Rel) -> bool {
    match rel {
        Rel::Filter { input, .. } => is_simple(input),
        Rel::Project { input, exprs } => {
            !exprs.iter().any(|(_, e)| e.is_volatile()) && is_simple(input)
        }
        Rel::Aggregate { .. }
        | Rel::Window { .. }
        | Rel::First { .. }
        | Rel::Limit { .. }
        | Rel::Sort { .. }
        | Rel::Append { .. }
        | Rel::With { .. } => false,
        _ => true,
    }
}

/// `rel`, a subquery that is not one with the query around it. If it reads that, a `LIMIT` of all rows says
/// so: what it found for a row that is locked stays as it was.
pub(super) fn kept_apart(rel: Rel) -> Rel {
    let mut read = Vec::new();
    rel.free_columns(&mut read);
    match rel {
        rel if read.is_empty() => rel,
        rel @ Rel::Limit { .. } => rel,
        rel => Rel::Limit {
            input: Box::new(rel),
            limit: None,
            offset: None,
        },
    }
}

fn is_one_row(rel: &Rel) -> bool {
    matches!(rel, Rel::Values { rows, cols } if rows.len() == 1 && cols.is_empty())
}

/// Every row of `left` beside each of those `right` has for it.
fn under(left: Rel, right: Rel) -> SqlResult<Rel> {
    Ok(match right {
        Rel::Expand {
            input,
            sets,
            ordinality,
            outer,
            on,
        } => Rel::Expand {
            input: Box::new(over(left, *input)?),
            sets,
            ordinality,
            outer,
            on,
        },
        Rel::Filter { input, pred } => Rel::Filter {
            input: Box::new(over(left, *input)?),
            pred,
        },
        // The merged columns of `USING`.
        Rel::Project { input, exprs } => {
            let kept = left.output().into_iter();
            let kept = kept.map(|(id, ty)| (id, Expr::Col { id, ty }));
            Rel::Project {
                exprs: kept.chain(exprs).collect(),
                input: Box::new(over(left, *input)?),
            }
        }
        // Only what the left's rows are read by comes first, or the rest would cross them.
        Rel::Join {
            kind: JoinKind::Inner,
            left: a,
            right: b,
            on,
        } if !reads(&a, &left) && !reads(&b, &a) => {
            let kept = beside(JoinKind::Inner, left, *b, None)?;
            beside(JoinKind::Inner, kept, *a, on)?
        }
        Rel::Join {
            kind: kind @ (JoinKind::Inner | JoinKind::Left),
            left: a,
            right: b,
            on,
        } => beside(kind, beside(JoinKind::Inner, left, *a, None)?, *b, on)?,
        Rel::Join {
            kind: JoinKind::Right,
            left: a,
            right: b,
            on,
        } => {
            let kept = beside(JoinKind::Inner, left, *b, None)?;
            beside(JoinKind::Left, kept, *a, on)?
        }
        right => Rel::Join {
            kind: JoinKind::Inner,
            left: Box::new(left),
            right: Box::new(right),
            on: None,
        },
    })
}

/// Every row of `left` beside each of `right`.
fn over(left: Rel, right: Rel) -> SqlResult<Rel> {
    match is_one_row(&right) {
        true => Ok(left),
        false => beside(JoinKind::Inner, left, right, None),
    }
}

/// Whether `right` reads a column of `left`.
fn reads(right: &Rel, left: &Rel) -> bool {
    let mut read = Vec::new();
    right.free_columns(&mut read);
    !read.is_empty() && left.output().iter().any(|(id, _)| read.contains(id))
}
