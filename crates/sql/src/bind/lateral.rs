//! Joins whose right side holds functions that read the left: each such function runs over the
//! left's rows, so none is left to read a relation it is not above.

use crate::error::{SqlError, SqlResult};
use crate::ir::{Expr, JoinKind, Rel};

/// The join of two `FROM` items.
pub(super) fn beside(kind: JoinKind, left: Rel, right: Rel, cond: Option<Expr>) -> SqlResult<Rel> {
    if !reads(&right, &left) {
        return Ok(Rel::Join {
            kind,
            left: Box::new(left),
            right: Box::new(right),
            on: cond,
        });
    }
    match kind {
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
            _ => Err(refused()),
        },
        _ => Err(refused()),
    }
}

fn refused() -> SqlError {
    SqlError::unsupported("a function in a join that is outer to what it reads")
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
            input: Box::new(if is_one_row(&input) {
                left
            } else {
                beside(JoinKind::Inner, left, *input, None)?
            }),
            sets,
            ordinality,
            outer,
            on,
        },
        Rel::Filter { input, pred } => Rel::Filter {
            input: Box::new(beside(JoinKind::Inner, left, *input, None)?),
            pred,
        },
        // The merged columns of `USING`.
        Rel::Project { input, exprs } => {
            let kept = left.output().into_iter();
            let kept = kept.map(|(id, ty)| (id, Expr::Col { id, ty }));
            Rel::Project {
                exprs: kept.chain(exprs).collect(),
                input: Box::new(beside(JoinKind::Inner, left, *input, None)?),
            }
        }
        // Only what the left's rows are read by comes first, or the rest would cross them.
        Rel::Join {
            kind: JoinKind::Inner,
            left: a,
            right: b,
            on,
        } if !reads(&a, &left) => {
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
        _ => return Err(refused()),
    })
}

/// Whether `right` reads a column of `left`.
fn reads(right: &Rel, left: &Rel) -> bool {
    let mut read = Vec::new();
    right.free_columns(&mut read);
    !read.is_empty() && left.output().iter().any(|(id, _)| read.contains(id))
}
