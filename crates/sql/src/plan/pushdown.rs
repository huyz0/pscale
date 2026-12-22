//! Filter pushdown and outer-join reduction over the logical plan, as Postgres's
//! `deconstruct_jointree` and `reduce_outer_joins` do: a conjunct moves down to the join input
//! whose columns it reads, never into the nullable side of an outer join; a conjunct that is
//! strict on an outer join's nullable side (it cannot be true when that side's columns are all
//! null) turns the join inner first; an inner join's conjuncts reading both sides join its
//! condition.

use crate::ir::{BoolTest, ColId, Expr, JoinKind, Rel};

fn conjuncts(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::And(v) => v.into_iter().for_each(|e| conjuncts(e, out)),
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

fn filter(input: Rel, preds: Vec<Expr>) -> Rel {
    match and(preds) {
        None => input,
        Some(pred) => Rel::Filter {
            input: Box::new(input),
            pred,
        },
    }
}

fn cols(e: &Expr) -> Vec<ColId> {
    let mut v = Vec::new();
    e.columns(&mut v);
    v
}

fn ids(r: &Rel) -> Vec<ColId> {
    r.output().into_iter().map(|(id, _)| id).collect()
}

/// Whether `e` is null whenever every column of `side` is null: built-in operators and casts
/// are strict; anything else is assumed not to be.
fn nulls_with(e: &Expr, side: &[ColId]) -> bool {
    match e {
        Expr::Col { id, .. } => side.contains(id),
        Expr::Op { args, .. } => args.iter().any(|a| nulls_with(a, side)),
        Expr::Cast { arg, .. } => nulls_with(arg, side),
        _ => false,
    }
}

/// Whether `e`, as a filter, keeps no row whose `side` columns are all null.
fn strict_on(e: &Expr, side: &[ColId]) -> bool {
    match e {
        Expr::And(v) => v.iter().any(|e| strict_on(e, side)),
        Expr::Or(v) => v.iter().all(|e| strict_on(e, side)),
        Expr::Not(x) => nulls_with(x, side),
        Expr::IsNull { arg, negated: true } => nulls_with(arg, side),
        // `x IS TRUE` keeps only rows where `x` is true, so whatever rejects them as a filter
        // rejects them here; `x IS FALSE` keeps rows where `x` is false, which a filter `x`
        // rejects too, so only a null `x` rejects them. Postgres's find_nonnullable_rels also
        // looks through AND and OR below `IS FALSE`; this reduces fewer joins, never more.
        Expr::BoolTest {
            arg,
            test: BoolTest::IsTrue,
        } => strict_on(arg, side) || nulls_with(arg, side),
        Expr::BoolTest {
            arg,
            test: BoolTest::IsFalse,
        } => nulls_with(arg, side),
        e => nulls_with(e, side),
    }
}

/// Pushes filters down through `rel`.
pub(crate) fn push(rel: Rel) -> Rel {
    match rel {
        Rel::Filter { input, pred } => {
            let mut preds = Vec::new();
            conjuncts(pred, &mut preds);
            push_filter(*input, preds)
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => join(kind, *left, *right, on, Vec::new()),
        mut r => {
            for i in r.inputs_mut() {
                let taken = std::mem::replace(
                    i,
                    Rel::Values {
                        rows: Vec::new(),
                        cols: Vec::new(),
                    },
                );
                *i = push(taken);
            }
            r
        }
    }
}

/// `preds` over `input`, moved as far down as each may go.
fn push_filter(input: Rel, mut preds: Vec<Expr>) -> Rel {
    match input {
        Rel::Filter { input, pred } => {
            let mut inner = Vec::new();
            conjuncts(pred, &mut inner);
            inner.append(&mut preds);
            push_filter(*input, inner)
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => join(kind, *left, *right, on, preds),
        // What reads only the input's columns holds for all of a row's rows or for none.
        Rel::Expand {
            input,
            sets,
            ordinality,
            outer,
            on,
        } => {
            let own = ids(&input);
            let (below, above) = preds.into_iter().partition(|p| {
                let read = cols(p);
                !read.is_empty() && read.iter().all(|c| own.contains(c)) && !p.is_volatile()
            });
            let rel = Rel::Expand {
                input: Box::new(push_filter(*input, below)),
                sets,
                ordinality,
                outer,
                on,
            };
            filter(rel, above)
        }
        other => filter(push(other), preds),
    }
}

/// A join with `above` filtering its result, conjuncts moved down where they may go.
fn join(mut kind: JoinKind, left: Rel, right: Rel, on: Option<Expr>, above: Vec<Expr>) -> Rel {
    let (l, r) = (ids(&left), ids(&right));
    // Outer-join reduction: a filter above that rejects the nullable side's all-null rows.
    let rejects = |side: &[ColId]| above.iter().any(|p| strict_on(p, side));
    kind = match kind {
        JoinKind::Left if rejects(&r) => JoinKind::Inner,
        JoinKind::Right if rejects(&l) => JoinKind::Inner,
        JoinKind::Full => match (rejects(&l), rejects(&r)) {
            (true, true) => JoinKind::Inner,
            (true, false) => JoinKind::Left,
            (false, true) => JoinKind::Right,
            (false, false) => JoinKind::Full,
        },
        k => k,
    };
    let within = |c: &[ColId], side: &[ColId]| !c.is_empty() && c.iter().all(|x| side.contains(x));
    let (mut to_left, mut to_right, mut cond, mut stay) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // The condition: an inner join's is a filter like any other; an outer or semi join's
    // conjuncts reading only its inner side filter that side first.
    let mut on_parts = Vec::new();
    if let Some(on) = on {
        conjuncts(on, &mut on_parts);
    }
    let mut above = above;
    if kind == JoinKind::Inner {
        above.append(&mut on_parts);
    }
    for p in on_parts {
        let c = cols(&p);
        match kind {
            JoinKind::Left | JoinKind::Semi | JoinKind::Anti if within(&c, &r) => to_right.push(p),
            JoinKind::Right if within(&c, &l) => to_left.push(p),
            _ => cond.push(p),
        }
    }
    for p in above {
        let c = cols(&p);
        let preserved_left = matches!(
            kind,
            JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti
        );
        let preserved_right = matches!(kind, JoinKind::Inner | JoinKind::Right);
        if preserved_left && within(&c, &l) {
            to_left.push(p);
        } else if preserved_right && within(&c, &r) {
            to_right.push(p);
        } else if kind == JoinKind::Inner && !c.is_empty() {
            cond.push(p);
        } else {
            stay.push(p);
        }
    }
    let joined = Rel::Join {
        kind,
        left: Box::new(push_filter(left, to_left)),
        right: Box::new(push_filter(right, to_right)),
        on: and(cond),
    };
    filter(joined, stay)
}
