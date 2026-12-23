//! Access paths and join methods, chosen over the finished plan as Postgres's
//! `create_index_paths` and `hash_inner_and_outer` would offer them: a scan whose filter fixes
//! the whole primary key by equality reads one row by key; one whose filter fixes a prefix of an
//! index's columns by equality, optionally followed by a range on the next column, reads that
//! index range; a join whose condition equates a column of each side hashes the inner side.
//! The conjuncts used as keys or bounds leave the filter; the rest keep their order.

use std::collections::BTreeMap;

use pscale_exec::expr::{BinaryOp, Expr as X};
use pscale_exec::plan::{IndexRef, JoinKind, KeyBound, PhysicalPlan as P};
use pscale_exec::types::{Field, TypeKind};

use super::PlanSettings;

/// The indexes of each table, the primary key's first, the plan scans, by table id.
pub(crate) type Indexes = BTreeMap<u64, Vec<IndexRef>>;

/// The conjuncts of a predicate, in order.
fn conjuncts(e: X) -> Vec<X> {
    match e {
        X::And(v) => v,
        e => vec![e],
    }
}

/// The predicate of the remaining conjuncts, or none.
fn and(mut v: Vec<X>) -> Option<X> {
    match v.len() {
        0 => None,
        1 => v.pop(),
        _ => Some(X::And(v)),
    }
}

/// Whether `e` is one value for the whole scan.
fn fixed(e: &X) -> bool {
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
/// operators its own has: a `cidr` as an `inet`, a `varchar` or a `name` as `text`.
fn column(e: &X, cols: &[Field]) -> Option<usize> {
    let (c, to) = match e {
        X::Column(c) => (*c, None),
        X::Cast { arg, to } => match arg.as_ref() {
            X::Column(c) => (*c, Some(to.kind)),
            _ => return None,
        },
        _ => return None,
    };
    let from = cols.get(c)?.ty.kind;
    let alike = matches!(
        (from, to),
        (_, None)
            | (TypeKind::Cidr, Some(TypeKind::Inet))
            | (TypeKind::Varchar | TypeKind::Name, Some(TypeKind::Text))
    );
    alike.then_some(c)
}

/// `column op value`, where the value is the same for every row and has the column's type, so it can be
/// an index key: the column's ordinal, the operator as seen from the column, and the value.
fn key_test<'e>(e: &'e X, cols: &[Field]) -> Option<(usize, BinaryOp, &'e X)> {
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

/// An index choice: its rank, the index, and the conjuncts giving its equalities, low and high
/// ends.
type Choice<'i> = (
    (bool, usize, bool, usize),
    &'i IndexRef,
    Vec<usize>,
    Option<usize>,
    Option<usize>,
);

/// The best path for a scan of `table` filtered by `filter`, or the scan unchanged.
fn scan_path(p: P, indexes: &Indexes) -> P {
    let P::SeqScan {
        table,
        projection,
        filter: Some(filter),
    } = p
    else {
        return p;
    };
    let parts = conjuncts(filter);
    let tests: Vec<Option<(usize, BinaryOp, &X)>> =
        parts.iter().map(|e| key_test(e, &table.columns)).collect();
    let eq_on = |c: usize| {
        tests
            .iter()
            .position(|t| matches!(t, Some((tc, BinaryOp::Eq, _)) if *tc == c))
    };
    // The whole primary key by equality: one row by key.
    let pk: Option<Vec<usize>> = (!table.primary_key.is_empty())
        .then(|| table.primary_key.iter().map(|&c| eq_on(c)).collect())
        .flatten();
    let value = |i: usize| tests[i].map(|(_, _, v)| v.clone());
    if let Some(used) = pk {
        let key = used.iter().filter_map(|&i| value(i)).collect();
        return P::PkGet {
            table,
            key,
            projection,
            filter: and(keep(parts, &used)),
        };
    }
    // The index whose leading columns the filter bounds most: equalities, then one range.
    let key = table.primary_key.iter().copied();
    let by_key: Vec<usize> = key.take_while(|&c| eq_on(c).is_some()).collect();
    let mut best: Option<Choice<'_>> = None;
    for index in indexes.get(&table.id).into_iter().flatten() {
        let mut eqs = Vec::new();
        for &c in &index.columns {
            match eq_on(c) {
                Some(i) => eqs.push(i),
                None => break,
            }
        }
        let next = index.columns.get(eqs.len());
        let range = |ops: &[BinaryOp]| {
            next.and_then(|&c| {
                tests
                    .iter()
                    .position(|t| matches!(t, Some((tc, op, _)) if *tc == c && ops.contains(op)))
            })
        };
        let lo = range(&[BinaryOp::Gt, BinaryOp::Ge]);
        let hi = range(&[BinaryOp::Lt, BinaryOp::Le]);
        // One row at most comes first, then the equalities, which narrow more than any range.
        // Of as many equalities, those with a column besides the primary key's come first: the
        // key's leading column is often the tenant, which keeps most rows. Else the primary key's
        // index wins a tie, as its entries are the rows. More equalities on the key win over
        // fewer elsewhere, as nothing here counts rows.
        let one = index.unique && eqs.len() == index.columns.len();
        let ends = usize::from(lo.is_some()) + usize::from(hi.is_some());
        let other = index.columns[..eqs.len()]
            .iter()
            .any(|c| !by_key.contains(c));
        let rank = (one, eqs.len(), other, ends);
        if (eqs.len(), ends) != (0, 0) && best.as_ref().is_none_or(|b| rank > b.0) {
            best = Some((rank, index, eqs, lo, hi));
        }
    }
    let Some((_, index, eqs, lo, hi)) = best else {
        return P::SeqScan {
            table,
            projection,
            filter: and(parts),
        };
    };
    let prefix: Vec<X> = eqs.iter().filter_map(|&i| value(i)).collect();
    let end = |at: Option<usize>, strict: BinaryOp| match at {
        Some(i) => {
            let mut values = prefix.clone();
            values.extend(value(i));
            Some(KeyBound {
                values,
                inclusive: tests[i].is_some_and(|(_, op, _)| op != strict),
            })
        }
        None if prefix.is_empty() => None,
        None => Some(KeyBound {
            values: prefix.clone(),
            inclusive: true,
        }),
    };
    let lo_b = end(lo, BinaryOp::Gt);
    let hi_b = end(hi, BinaryOp::Lt);
    let used: Vec<usize> = eqs.iter().copied().chain(lo).chain(hi).collect();
    let index = index.clone();
    P::IndexScan {
        table,
        index,
        lo: lo_b,
        hi: hi_b,
        projection,
        filter: and(keep(parts, &used)),
    }
}

/// The conjuncts not in `used`, in order.
fn keep(parts: Vec<X>, used: &[usize]) -> Vec<X> {
    parts
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !used.contains(i))
        .map(|(_, e)| e)
        .collect()
}

/// A nested-loop join whose condition equates a column of each side, as a hash join.
fn join_path(p: P) -> P {
    let P::NestedLoopJoin {
        left,
        right,
        kind,
        predicate: Some(pred),
    } = p
    else {
        return p;
    };
    let (Ok(l), Ok(r)) = (left.schema(), right.schema()) else {
        return P::NestedLoopJoin {
            left,
            right,
            kind,
            predicate: Some(pred),
        };
    };
    let lw = l.len();
    let both: Vec<Field> = l.iter().chain(r.iter()).cloned().collect();
    let parts = conjuncts(pred);
    let mut keys = Vec::new();
    let mut used = Vec::new();
    for (i, e) in parts.iter().enumerate() {
        if let X::Binary {
            op: BinaryOp::Eq,
            left: a,
            right: b,
        } = e
            && let (Some(a), Some(b)) = (column(a, &both), column(b, &both))
        {
            let (a, b) = if a < lw && b >= lw {
                (a, b - lw)
            } else if b < lw && a >= lw {
                (b, a - lw)
            } else {
                continue;
            };
            if l[a].ty.same_kind(r[b].ty) {
                keys.push((X::Column(a), X::Column(b)));
                used.push(i);
            }
        }
    }
    if keys.is_empty()
        || !matches!(
            kind,
            JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti
        )
    {
        return P::NestedLoopJoin {
            left,
            right,
            kind,
            predicate: and(parts),
        };
    }
    P::HashJoin {
        left,
        right,
        kind,
        keys,
        residual: and(keep(parts, &used)),
    }
}

/// Chooses access paths and join methods throughout `p`, inputs first.
pub(crate) fn choose(p: P, indexes: &Indexes, settings: &PlanSettings) -> P {
    let p = map_children(p, &mut |c| choose(c, indexes, settings));
    // An index path is the only alternative to a scan here, so only turning index scans off
    // while sequential scans stay on removes it; turning both off leaves the index path.
    let p = if settings.indexscan || !settings.seqscan {
        scan_path(p, indexes)
    } else {
        p
    };
    if settings.hashjoin || !settings.nestloop {
        join_path(p)
    } else {
        p
    }
}

/// `p` with each input replaced by `f` of it; called before its inputs are rewritten, so no
/// hash join is among them yet.
fn map_children(p: P, f: &mut impl FnMut(P) -> P) -> P {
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
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => P::HashAggregate {
            input: g(input),
            group_by,
            aggs,
        },
        P::Sort { input, keys } => P::Sort {
            input: g(input),
            keys,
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
        } => P::Insert {
            table,
            columns,
            source: g(source),
            returning,
        },
        P::Update {
            table,
            assignments,
            source,
            returning,
        } => P::Update {
            table,
            assignments,
            source: g(source),
            returning,
        },
        P::Delete {
            table,
            source,
            returning,
        } => P::Delete {
            table,
            source: g(source),
            returning,
        },
        leaf => leaf,
    }
}
