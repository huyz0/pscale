//! Joins whose right side reads the left: a plain join where what it reads is only in conditions, which
//! move into the join's own, and otherwise a subquery that runs for each row of the left.

use pscale_exec::plan::Gives;

use super::inits::Init;
use super::semi::{and, conjuncts, decorrelate, holds_subquery};
use super::subquery::{Inits, hoist_rel, outer};
use crate::bind::{keep_only, one_row};
use crate::ir::{ColId, Expr, Form, JoinKind, Rel, Value};
use crate::types::{BOOL, SqlType};

fn ids(rel: &Rel) -> Vec<ColId> {
    rel.output().into_iter().map(|(id, _)| id).collect()
}

fn reads(e: &Expr, of: &[ColId]) -> bool {
    let mut read = Vec::new();
    e.columns(&mut read);
    read.iter().any(|id| of.contains(id))
}

fn column(&(id, ty): &(ColId, SqlType)) -> Expr {
    Expr::Col { id, ty }
}

/// Whether `rel` is a join whose right side reads its left.
fn is_lateral(rel: &Rel) -> bool {
    let Rel::Join {
        kind: JoinKind::Inner | JoinKind::Left,
        left,
        right,
        ..
    } = rel
    else {
        return false;
    };
    let mut free = Vec::new();
    right.free_columns(&mut free);
    !free.is_empty() && left.output().iter().any(|(id, _)| free.contains(id))
}

/// The right side of a `LEFT JOIN` without what it computes of the left's columns, to be computed above
/// the join instead.
struct Bare {
    right: Rel,
    /// What the right side gave, by the columns that it gives now.
    exprs: Vec<(ColId, Expr)>,
}

/// `right`, a projection, as [`Bare`], and `conds` as said by it. A row of the left without any on the
/// right has nulls: a column that no row of the right has null tells it apart (Postgres's
/// `PlaceHolderVar`).
fn bare(right: &Rel, left: &[ColId], conds: &mut [Expr], init: &mut Inits) -> Option<Bare> {
    let Rel::Project { input, exprs } = right else {
        return None;
    };
    let of_left = |e: &Expr| reads(e, left);
    if exprs.iter().any(|(_, e)| of_left(e) && holds_subquery(e)) {
        return None;
    }
    let (moved, stay): (Vec<_>, Vec<_>) = exprs.iter().cloned().partition(|(_, e)| of_left(e));
    if moved.is_empty() {
        return None;
    }
    let there = (init.new_col(), SqlType::new(BOOL));
    let mut below = stay;
    for (id, ty) in input.output() {
        let read = moved.iter().any(|(_, e)| reads(e, &[id]));
        if read && !below.iter().any(|(i, _)| *i == id) {
            below.push((id, column(&(id, ty))));
        }
    }
    let yes = Expr::Const {
        value: Value::Bool(true),
        ty: SqlType::new(BOOL),
        slot: None,
    };
    below.push((there.0, yes));
    conds.iter_mut().for_each(|c| replace(c, &moved));
    let given = exprs.iter().map(|(id, e)| {
        let ty = e.ty();
        let of_row = Expr::Case {
            operand: None,
            whens: vec![(column(&there), e.clone())],
            otherwise: None,
            ty,
            form: Form::default(),
        };
        let is_moved = moved.iter().any(|(i, _)| i == id);
        (*id, if is_moved { of_row } else { column(&(*id, ty)) })
    });
    Some(Bare {
        exprs: given.collect(),
        right: Rel::Project {
            input: input.clone(),
            exprs: below,
        },
    })
}

/// Puts expressions in the place of the columns that are theirs.
fn replace(e: &mut Expr, by: &[(ColId, Expr)]) {
    match e {
        Expr::Col { id, .. } => {
            if let Some((_, new)) = by.iter().find(|(i, _)| i == id) {
                *e = new.clone();
            }
        }
        e => e.children_mut().into_iter().for_each(|c| replace(c, by)),
    }
}

/// The join of `left` and `right`, which reads it: a plain one if `taken`, the right without its
/// conditions on the left and these, could be had.
fn beside(
    taken: Option<(Rel, Vec<Expr>)>,
    (left, right): (Rel, Rel),
    kind: JoinKind,
    mut conds: Vec<Expr>,
    init: &mut Inits,
) -> Rel {
    let (of_left, of_right) = (ids(&left), ids(&right));
    match taken {
        Some((right, pulled)) => {
            conds.extend(pulled);
            let joined = Rel::Join {
                kind,
                left: Box::new(left),
                right: Box::new(right),
                on: and(conds),
            };
            keep_only(joined, &[of_left, of_right].concat())
        }
        None => {
            let mut right = match and(conds) {
                Some(pred) => Rel::Filter {
                    input: Box::new(right),
                    pred,
                },
                None => right,
            };
            let first = init.all.len();
            let args = outer(&mut right, init);
            hoist_rel(&mut right, init);
            // Under numbers of its own: which of its columns are read is said by them.
            let cols = right.output();
            let from: Vec<ColId> = cols.iter().map(|_| init.new_col()).collect();
            let right = Rel::Project {
                exprs: from.iter().copied().zip(cols.iter().map(column)).collect(),
                input: Box::new(right),
            };
            let index = init.push(Init::Subplan {
                first,
                outer: args.len(),
                rel: right,
                gives: Gives::Rows,
                known: None,
            });
            Rel::Lateral {
                input: Box::new(left),
                index,
                args,
                outer: kind == JoinKind::Left,
                cols,
                from,
                rows: 1.0,
            }
        }
    }
}

/// `rel` without a right side that reads its left, if it is such a join or a filter over one.
pub(super) fn hoist(rel: &mut Rel, init: &mut Inits) {
    let mut above = Vec::new();
    match rel {
        Rel::Filter { input, .. } if is_lateral(input) => {
            let Rel::Filter { input, pred } = std::mem::replace(rel, one_row()) else {
                return;
            };
            conjuncts(pred, &mut above);
            *rel = *input;
        }
        _ if is_lateral(rel) => {}
        _ => return,
    }
    let Rel::Join {
        kind,
        left,
        right,
        on,
    } = std::mem::replace(rel, one_row())
    else {
        return;
    };
    let (of_left, of_right) = (ids(&left), ids(&right));
    let mut conds = Vec::new();
    on.into_iter().for_each(|e| conjuncts(e, &mut conds));
    let always = |e: &Expr| matches!(e, Expr::Const { value, .. } if *value == Value::Bool(true));
    conds.retain(|e| !always(e));
    if kind == JoinKind::Inner {
        above.append(&mut conds);
        // Those that ask something of the right are part of it.
        let within = |e: &Expr| reads(e, &of_right) && !holds_subquery(e) && !e.is_volatile();
        (conds, above) = above.into_iter().partition(within);
    }
    // What gives other values on every call does so for each row of the left.
    let can = !right.draws();
    let mut said = conds.clone();
    let apart = (can && kind == JoinKind::Left && !conds.iter().any(holds_subquery))
        .then(|| bare(&right, &of_left, &mut said, init))
        .flatten()
        .and_then(|b| Some((decorrelate(b.right, &of_left)?, b.exprs)));
    let joined = if let Some(((right, pulled), exprs)) = apart {
        said.extend(pulled);
        let kept = left.output();
        let kept = kept.iter().map(|c| (c.0, column(c)));
        Rel::Project {
            exprs: kept.chain(exprs).collect(),
            input: Box::new(Rel::Join {
                kind,
                left,
                right: Box::new(right),
                on: and(said),
            }),
        }
    } else {
        let taken = can.then(|| decorrelate((*right).clone(), &of_left));
        beside(taken.flatten(), (*left, *right), kind, conds, init)
    };
    *rel = match and(above) {
        Some(pred) => Rel::Filter {
            input: Box::new(joined),
            pred,
        },
        None => joined,
    };
}
