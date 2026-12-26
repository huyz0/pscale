//! Access paths and join methods, chosen over the finished plan as Postgres's
//! `create_index_paths` and `hash_inner_and_outer` would offer them: a scan whose filter fixes
//! the whole primary key by equality reads one row by key; one whose filter fixes a prefix of an
//! index's columns by equality, optionally followed by a range on the next column, reads that
//! index range, or the ranges of several values of one such column; a join whose condition equates
//! a value of each side hashes the inner side (`super::hashkeys`). The conjuncts used as keys or
//! bounds leave the filter; the rest keep their order.

use std::collections::BTreeMap;

use pscale_exec::expr::{BinaryOp, Expr as X};
use pscale_exec::plan::{IndexRef, PhysicalPlan as P};
use pscale_exec::types::{Field, TypeKind};

use super::PlanSettings;
use super::hashkeys::hashed;
use super::keyed::keyed;
use super::matching::{Words, matching};
use super::nearest::{Near, nearest};
use super::order::{members_first, ordered, sorted_below};
use super::scans::scan_path;

/// The indexes of each table, the primary key's first, the plan scans, by table id.
pub(crate) type Indexes = BTreeMap<u64, Vec<IndexRef>>;

/// The indexes of all tables that a plan scans.
#[derive(Clone, Copy)]
pub(crate) struct Ways<'a> {
    pub indexes: &'a Indexes,
    /// Over vectors.
    pub near: &'a Near,
    /// Over words.
    pub words: &'a Words,
}

/// The conjuncts of a predicate, in order.
pub(super) fn conjuncts(e: X) -> Vec<X> {
    match e {
        X::And(v) => v,
        e => vec![e],
    }
}

/// The predicate of the remaining conjuncts, or none.
pub(super) fn and(mut v: Vec<X>) -> Option<X> {
    match v.len() {
        0 => None,
        1 => v.pop(),
        _ => Some(X::And(v)),
    }
}

/// Whether `e` is one value for the whole scan.
pub(super) fn fixed(e: &X) -> bool {
    let mut any = e.is_volatile();
    e.visit(&mut |x| any |= matches!(x, X::Column(_)));
    !any
}

/// The operator with its sides swapped.
fn flip(op: BinaryOp) -> Option<BinaryOp> {
    Some(match op {
        BinaryOp::Eq => BinaryOp::Eq,
        BinaryOp::Lt => BinaryOp::Gt,
        BinaryOp::Le => BinaryOp::Ge,
        BinaryOp::Gt => BinaryOp::Lt,
        BinaryOp::Ge => BinaryOp::Le,
        _ => return None,
    })
}

/// The column whose values `e` has, and orders as: the column itself, or it as the type whose
/// operators its own has: a `cidr` as an `inet`, a `varchar` or a `name` as `text`; also without
/// the modifier of its type, which its values keep to all the same.
pub(super) fn column(e: &X, cols: &[Field]) -> Option<usize> {
    read_as(e, cols).map(|(c, _)| c)
}

/// The column that `e` has the values of, and the kind it reads them as.
fn read_as(e: &X, cols: &[Field]) -> Option<(usize, TypeKind)> {
    let (arg, to) = match e {
        X::Column(c) => return Some((*c, cols.get(*c)?.ty.kind)),
        X::Cast { arg, to } => (arg, to),
        _ => return None,
    };
    let (c, from) = read_as(arg, cols)?;
    let alike = matches!(
        (from, to.kind),
        (TypeKind::Cidr, TypeKind::Inet) | (TypeKind::Varchar | TypeKind::Name, TypeKind::Text)
    );
    (to.typmod < 0 && (alike || from == to.kind)).then_some((c, to.kind))
}

/// `column op value`, where the value is the same for every row and has the column's type, so it can be
/// an index key: the column's ordinal, the operator as seen from the column, and the value.
pub(super) fn key_test<'e>(e: &'e X, cols: &[Field]) -> Option<(usize, BinaryOp, &'e X)> {
    let X::Binary { op, left, right } = e else {
        return None;
    };
    let (key, c, op, v) = match (column(left, cols), column(right, cols)) {
        (Some(c), _) if fixed(right) => (left, c, flip(*op).map(|_| *op)?, right.as_ref()),
        (_, Some(c)) if fixed(left) => (right, c, flip(*op)?, left.as_ref()),
        _ => return None,
    };
    let key = key.ty(cols).ok()?;
    let same = v.ty(cols).is_ok_and(|t| t.same_kind(key));
    same.then_some((c, op, v))
}

/// The conjuncts not in `used`, in order.
pub(super) fn keep(parts: Vec<X>, used: &[usize]) -> Vec<X> {
    parts
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !used.contains(i))
        .map(|(_, e)| e)
        .collect()
}

/// Chooses access paths and join methods throughout `p`, inputs first.
pub(crate) fn choose(p: P, ways: Ways<'_>, settings: &PlanSettings) -> P {
    let p = match has_locks(&p) {
        true => look_again(p, ways, settings),
        false => p,
    };
    pick(p, ways, settings)
}

fn has_locks(p: &P) -> bool {
    matches!(p, P::LockRows { .. }) || p.children().into_iter().any(has_locks)
}

/// The same for what looks at locked rows again, which is a plan of its own.
fn look_again(p: P, ways: Ways<'_>, settings: &PlanSettings) -> P {
    let mut p = map_children(p, &mut |c| look_again(c, ways, settings));
    if let P::LockRows { again, .. } = &mut p {
        again.plan = choose(again.plan.clone(), ways, settings);
    }
    p
}

fn pick(p: P, ways: Ways<'_>, settings: &PlanSettings) -> P {
    let Ways {
        indexes,
        near,
        words,
    } = ways;
    let p = sorted_below(p);
    let indexed = settings.indexscan || !settings.seqscan;
    if indexed {
        let none = Ways {
            words: &Words::new(),
            ..ways
        };
        if let Some(p) = matching(&p, words, |p| pick(p, none, settings)) {
            return p;
        }
        let near = || nearest(&p, near, |p| pick(p, ways, settings));
        if let Some(p) = ordered(&p, indexes).or_else(near) {
            return p;
        }
    }
    let p = if indexed {
        members_first(p, indexes)
    } else {
        p
    };
    let p = map_children(p, &mut |c| pick(c, ways, settings));
    // An index path is the only alternative to a scan here, so only turning index scans off
    // while sequential scans stay on removes it; turning both off leaves the index path.
    let p = match indexed {
        true if settings.seqscan => scan_path(p, indexes, None).0,
        true => no_whole(scan_path(p, indexes, None).0),
        false => p,
    };
    if settings.hashjoin || !settings.nestloop {
        match hashed(p) {
            p if indexed => keyed(p, indexes, !settings.seqscan),
            p => p,
        }
    } else {
        p
    }
}

/// `p`, if it is a scan by an index, as one that never reads the whole table.
fn no_whole(mut p: P) -> P {
    if let P::IndexScan { ordered, .. } | P::IndexProbe { ordered, .. } = &mut p {
        *ordered = true;
    }
    p
}

/// `p` with each input replaced by `f` of it; called before its inputs are rewritten, so no
/// hash join is among them yet.
pub(super) fn map_children(p: P, f: &mut impl FnMut(P) -> P) -> P {
    let mut g = |b: Box<P>| Box::new(f(*b));
    match p {
        P::Filter { input, predicate } => P::Filter {
            input: g(input),
            predicate,
        },
        P::Project { input, exprs } => P::Project {
            input: g(input),
            exprs,
        },
        P::Expand {
            input,
            carry,
            sets,
            ordinality,
            outer,
            on,
        } => P::Expand {
            input: g(input),
            carry,
            sets,
            ordinality,
            outer,
            on,
        },
        P::Lateral {
            input,
            index,
            args,
            outer,
            schema,
        } => P::Lateral {
            input: g(input),
            index,
            args,
            outer,
            schema,
        },
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => P::HashAggregate {
            input: g(input),
            group_by,
            aggs,
        },
        P::Window {
            input,
            partition,
            order,
            frame,
            calls,
        } => P::Window {
            input: g(input),
            partition,
            order,
            frame,
            calls,
        },
        P::Sort { input, keys } => P::Sort {
            input: g(input),
            keys,
        },
        P::First { input, on } => P::First {
            input: g(input),
            on,
        },
        P::LockRows {
            input,
            locks,
            again,
        } => P::LockRows {
            input: g(input),
            locks,
            again,
        },
        P::Limit {
            input,
            limit,
            offset,
        } => P::Limit {
            input: g(input),
            limit,
            offset,
        },
        P::Append { inputs, schema } => P::Append {
            inputs: inputs.into_iter().map(f).collect(),
            schema,
        },
        P::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => P::NestedLoopJoin {
            left: g(left),
            right: g(right),
            kind,
            predicate,
        },
        P::Insert {
            table,
            columns,
            source,
            returning,
            check,
            conflict,
        } => P::Insert {
            table,
            columns,
            source: g(source),
            returning,
            check,
            conflict,
        },
        P::Update {
            table,
            assignments,
            source,
            returning,
            check,
            joined,
            merge,
        } => P::Update {
            table,
            assignments,
            source: g(source),
            returning,
            check,
            joined,
            merge,
        },
        P::Delete {
            table,
            source,
            returning,
            joined,
        } => P::Delete {
            table,
            source: g(source),
            returning,
            joined,
        },
        leaf => leaf,
    }
}
