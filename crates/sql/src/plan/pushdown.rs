//! Filter pushdown and outer-join reduction over the logical plan, as Postgres's
//! `deconstruct_jointree` and `reduce_outer_joins` do: a conjunct moves down to the join input
//! whose columns it reads, never into the nullable side of an outer join; a conjunct that is
//! strict on an outer join's nullable side (it cannot be true when that side's columns are all
//! null) turns the join inner first; an inner join's conjuncts reading both sides join its
//! condition; a conjunct over the keys of a grouping, a `HAVING` without aggregates, moves below it
//! as in `subquery_planner`, so that no aggregate sees the rows of a group that is not asked for; one
//! over a subquery's columns moves into it, and into each member of a union or `INTERSECT`
//! (`subquery_push_qual`).

use super::first::first;
use super::semi::holds_subquery;
use crate::ir::{AggCall, BoolTest, ColId, Expr, JoinKind, Rel};
use crate::types::SqlType;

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

/// How many nodes the conditions of a statement may get more, all together, by moving down.
const MOST_ADDED: usize = 1 << 17;

/// Pushes filters down through `rel`, and adds those that they imply.
pub(crate) fn push(rel: Rel) -> Rel {
    let mut room = MOST_ADDED;
    let rel = push_within(rel, &mut room);
    super::implied::imply(rel, &mut room)
}

fn push_within(rel: Rel, room: &mut usize) -> Rel {
    match rel {
        Rel::Filter { input, pred } => {
            let mut preds = Vec::new();
            conjuncts(pred, &mut preds);
            push_filter(*input, preds, room)
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => join(kind, *left, *right, (on, Vec::new()), room),
        Rel::First { input, on } => first(Box::new(push_within(*input, room)), on),
        mut r => {
            for i in r.inputs_mut() {
                let taken = std::mem::replace(
                    i,
                    Rel::Values {
                        rows: Vec::new(),
                        cols: Vec::new(),
                    },
                );
                *i = push_within(taken, room);
            }
            r
        }
    }
}

/// `preds` over `input`, moved as far down as each may go.
pub(super) fn push_filter(input: Rel, mut preds: Vec<Expr>, room: &mut usize) -> Rel {
    match input {
        Rel::Filter { input, pred } => {
            let mut inner = Vec::new();
            conjuncts(pred, &mut inner);
            inner.append(&mut preds);
            push_filter(*input, inner, room)
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => join(kind, *left, *right, (on, preds), room),
        Rel::Lateral {
            input,
            index,
            args,
            outer,
            cols,
            from,
            rows,
        } => {
            let (below, above) = of_row(preds, &input);
            let rel = Rel::Lateral {
                input: Box::new(push_filter(*input, below, room)),
                index,
                args,
                outer,
                cols,
                from,
                rows,
            };
            filter(rel, above)
        }
        Rel::Expand {
            input,
            sets,
            ordinality,
            outer,
            on,
        } => {
            let (below, above) = of_row(preds, &input);
            let rel = Rel::Expand {
                input: Box::new(push_filter(*input, below, room)),
                sets,
                ordinality,
                outer,
                on,
            };
            filter(rel, above)
        }
        Rel::Aggregate {
            input,
            groups,
            aggs,
        } => {
            let (mut below, mut above) = (Vec::new(), Vec::new());
            // `EXCEPT` compares what the condition may tell apart (`recurse_pushdown_safe`).
            let whole = matches!(*input, Rel::Append { whole: true, .. });
            for p in preds {
                match over_input(&p, &groups, &aggs, room).filter(|_| !whole) {
                    Some(b) => {
                        below.push(b);
                        // Without `GROUP BY` there is a group even of no rows.
                        if groups.is_empty() {
                            above.push(p);
                        }
                    }
                    None => above.push(p),
                }
            }
            let rel = Rel::Aggregate {
                input: Box::new(push_filter(*input, below, room)),
                groups,
                aggs,
            };
            filter(rel, above)
        }
        // What a filter reads of a projection is computed below it instead.
        Rel::Project { input, exprs } => {
            let (below, above) = through(
                preds,
                |id| exprs.iter().find(|(c, _)| *c == id).map(|(_, e)| e),
                room,
            );
            let rel = Rel::Project {
                input: Box::new(push_filter(*input, below, room)),
                exprs,
            };
            filter(rel, above)
        }
        // Of partitions, whole ones may go (`subquery_is_pushdown_safe`).
        Rel::Window {
            input,
            partition,
            order,
            frame,
            calls,
        } => {
            let key = |id: &ColId| {
                let mut all = partition.iter();
                all.any(|k| matches!(k, Expr::Col { id: k, .. } if k == id))
            };
            let (below, above) = preds.into_iter().partition(|p| {
                let read = cols(p);
                !read.is_empty() && read.iter().all(key) && moves(p)
            });
            let rel = Rel::Window {
                input: Box::new(push_filter(*input, below, room)),
                partition,
                order,
                frame,
                calls,
            };
            filter(rel, above)
        }
        Rel::Sort { input, keys } => {
            let (below, above) = preds.into_iter().partition(|p| !p.is_volatile());
            let rel = Rel::Sort {
                input: Box::new(push_filter(*input, below, room)),
                keys,
            };
            filter(rel, above)
        }
        // Rows that are equal in its columns come or go together.
        Rel::First { input, on } => {
            let own: Vec<_> = input.output();
            let on_of = |id: &ColId| {
                on.iter()
                    .any(|e| matches!(e, Expr::Col { id: x, .. } if x == id))
            };
            let of: Vec<_> = own.into_iter().filter(|(id, _)| on_of(id)).collect();
            let (below, above) = preds
                .into_iter()
                .partition(|p| moves(p) && reads_only(p, &of));
            filter(first(Box::new(push_filter(*input, below, room)), on), above)
        }
        // A row that is looked at again has to pass too.
        Rel::LockRows {
            input,
            marks,
            leaves,
            again,
        } => {
            let of = input.output();
            let (below, above): (Vec<Expr>, _) = preds
                .into_iter()
                .partition(|p| moves(p) && reads_only(p, &of));
            let rel = Rel::LockRows {
                input: Box::new(push_filter(*input, below.clone(), room)),
                marks,
                leaves,
                again: again.map(|again| Box::new(push_filter(*again, below, room))),
            };
            filter(rel, above)
        }
        Rel::Append {
            inputs,
            whole: false,
            cols,
        } => {
            let (mut below, mut above): (Vec<Expr>, Vec<Expr>) = preds
                .into_iter()
                .partition(|p| moves(p) && reads_only(p, &cols));
            // Each member after the first takes a copy.
            let one: usize = below.iter().map(|p| p.nodes(*room + 1)).sum();
            match room.checked_sub(one.saturating_mul(inputs.len().saturating_sub(1))) {
                Some(left) => *room = left,
                None => above.append(&mut below),
            }
            let each = |input: Rel| {
                let own = input.output();
                let own: Vec<Expr> = { own.into_iter() }
                    .map(|(id, ty)| Expr::Col { id, ty })
                    .collect();
                let column = |id| own.get(cols.iter().position(|(c, _)| *c == id)?);
                let (below, _) = through(below.clone(), column, room);
                push_filter(input, below, room)
            };
            let rel = Rel::Append {
                inputs: inputs.into_iter().map(each).collect(),
                whole: false,
                cols: cols.clone(),
            };
            filter(rel, above)
        }
        other => filter(push_within(other, room), preds),
    }
}

/// Those of `preds` that read only columns of `input`, which hold for all that is made of one of its
/// rows or for none, and the others.
fn of_row(preds: Vec<Expr>, input: &Rel) -> (Vec<Expr>, Vec<Expr>) {
    let own = ids(input);
    preds.into_iter().partition(|p| {
        let read = cols(p);
        !read.is_empty() && read.iter().all(|c| own.contains(c)) && !p.is_volatile()
    })
}

/// Whether `e` has the same value wherever it is computed, and is not a subquery's.
fn moves(e: &Expr) -> bool {
    !e.is_volatile() && !holds_subquery(e)
}

/// Whether `e` reads columns, and none but `of`.
fn reads_only(e: &Expr, of: &[(ColId, SqlType)]) -> bool {
    let read = cols(e);
    !read.is_empty() && read.iter().all(|c| of.iter().any(|(id, _)| id == c))
}

/// Those of `preds` that can be computed below a node, with what `column` says in place of each of
/// its columns, and the others.
fn through<'a>(
    preds: Vec<Expr>,
    column: impl Fn(ColId) -> Option<&'a Expr>,
    room: &mut usize,
) -> (Vec<Expr>, Vec<Expr>) {
    let (mut below, mut above) = (Vec::new(), Vec::new());
    for p in preds {
        let b = if cols(&p).is_empty() {
            None
        } else {
            put(&p, &|id| column(id).map(Some).ok_or(()), room)
        };
        match b.filter(moves) {
            Some(b) => below.push(b),
            None => above.push(p),
        }
    }
    (below, above)
}

/// `e` with what `column` says in place of each of its columns ([`Expr::put`]), if the whole does not
/// get too long.
fn put<'a>(
    e: &Expr,
    column: &impl Fn(ColId) -> Result<Option<&'a Expr>, ()>,
    room: &mut usize,
) -> Option<Expr> {
    let mut e = e.clone();
    e.put_within(column, room).then_some(e)
}

/// `pred`, which filters a grouping, over the grouping's input: with each key in place of its
/// column. `None` if it has to stay: it reads an aggregate, or its value or cost is not that of
/// one evaluation for each row (a volatile function, a subquery that
/// is not computed once before).
fn over_input(
    pred: &Expr,
    groups: &[(ColId, Expr)],
    aggs: &[(ColId, AggCall)],
    room: &mut usize,
) -> Option<Expr> {
    if cols(pred).iter().any(|c| aggs.iter().any(|(a, _)| a == c)) {
        return None;
    }
    // What is no key is a column of a query around this one.
    let key = |id| Ok({ groups.iter() }.find(|(k, _)| *k == id).map(|(_, e)| e));
    put(pred, &key, room).filter(moves)
}

/// `rel` with its outer joins reduced by `above`, which filter its rows once they are joined to others.
fn reduce(rel: Rel, above: &[Expr]) -> Rel {
    let Rel::Join {
        kind,
        left,
        right,
        on,
    } = rel
    else {
        return rel;
    };
    let kind = reduced(kind, &ids(&left), &ids(&right), above);
    let mut each = [(*left, true), (*right, true)];
    each[0].1 = matches!(
        kind,
        JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti
    );
    each[1].1 = matches!(kind, JoinKind::Inner | JoinKind::Right);
    let [left, right] = each.map(|(rel, kept)| match kept {
        true => Box::new(reduce(rel, above)),
        false => Box::new(rel),
    });
    Rel::Join {
        kind,
        left,
        right,
        on,
    }
}

/// What a join of kind `kind` is under filters `above`: one that rejects the rows with nulls for a side
/// makes that side one that has a row (`reduce_outer_joins`).
fn reduced(kind: JoinKind, l: &[ColId], r: &[ColId], above: &[Expr]) -> JoinKind {
    let rejects = |side: &[ColId]| above.iter().any(|p| strict_on(p, side));
    match kind {
        JoinKind::Left if rejects(r) => JoinKind::Inner,
        JoinKind::Right if rejects(l) => JoinKind::Inner,
        JoinKind::Full => match (rejects(l), rejects(r)) {
            (true, true) => JoinKind::Inner,
            (true, false) => JoinKind::Left,
            (false, true) => JoinKind::Right,
            (false, false) => JoinKind::Full,
        },
        k => k,
    }
}

/// A join with `above` filtering its result, conjuncts moved down where they may go.
fn join(
    mut kind: JoinKind,
    left: Rel,
    right: Rel,
    (on, mut above): (Option<Expr>, Vec<Expr>),
    room: &mut usize,
) -> Rel {
    let (l, r) = (ids(&left), ids(&right));
    kind = reduced(kind, &l, &r, &above);
    let within = |c: &[ColId], side: &[ColId]| !c.is_empty() && c.iter().all(|x| side.contains(x));
    let (mut to_left, mut to_right, mut cond, mut stay) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // The condition: an inner join's is a filter like any other; an outer or semi join's
    // conjuncts reading only its inner side filter that side first.
    let mut on_parts = Vec::new();
    if let Some(on) = on {
        conjuncts(on, &mut on_parts);
    }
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
    // What an inner join's condition rejects makes the outer joins below it inner too.
    let (mut left, mut right) = (left, right);
    if kind == JoinKind::Inner {
        left = reduce(left, &above);
        right = reduce(right, &above);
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
        left: Box::new(push_filter(left, to_left, room)),
        right: Box::new(push_filter(right, to_right, room)),
        on: and(cond),
    };
    filter(joined, stay)
}
