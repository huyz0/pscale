//! Which pieces of a plan run where the rows of their tables are (decision OQ-108), in a database that is spread
//! over several groups. The largest that need no rows of two groups together do; an aggregate and the first rows
//! of a sort above one are made in part there and finished here.

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::pins::is_held;
use pscale_exec::plan::{InitValue, JoinKind, PhysicalPlan as P, Query, code};
use pscale_exec::types::Datum;

use super::paths::map_children;
use crate::catalog::TableDef;
use crate::division::{Division, Place};

mod parts;

use parts::in_parts;

/// Where the rows of a table are.
#[derive(Clone, Debug)]
pub(crate) enum Lies {
    /// In this group.
    In(u64),
    /// In those of its partitions.
    Divided(Arc<Division>),
    /// In every group.
    Everywhere,
}

/// Of the tables that a plan reads, by id; none for one that is where the statement runs.
pub(crate) type Places = BTreeMap<u64, Lies>;

impl Lies {
    fn of(place: Place, divided: Option<&Arc<Division>>) -> Option<Lies> {
        match (divided, place) {
            (Some(by), _) => (!by.groups.is_empty()).then(|| Lies::Divided(Arc::clone(by))),
            (None, Place::Home) => None,
            (None, Place::Group(g)) => Some(Lies::In(g)),
            (None, Place::Everywhere) => Some(Lies::Everywhere),
        }
    }

    /// Whether what is made of the rows of both in each group, joined by equal partition keys if they are
    /// divided, is all there is.
    fn is_like(&self, other: &Lies) -> bool {
        match (self, other) {
            (Lies::In(a), Lies::In(b)) => a == b,
            (Lies::Divided(a), Lies::Divided(b)) => {
                Arc::ptr_eq(a, b) || a.shares == b.shares && a.groups == b.groups
            }
            _ => false,
        }
    }
}

/// Notes where the rows of `table` are.
pub(super) fn note(places: &mut Places, table: &TableDef) {
    let lies = Lies::of(table.place, table.divided.as_ref());
    places.extend(lies.map(|l| (u64::from(table.id), l)));
}

/// What a plan gives if each group runs it over its own rows.
#[derive(Clone)]
struct Apart {
    lies: Lies,
    /// For each column of the partition key, where it is among the plan's: rows that differ there may be of two
    /// groups. Empty for one whose rows are not divided.
    keys: Vec<Vec<usize>>,
    /// It is more than to look up some rows of one partition, which costs less from afar.
    is_work: bool,
}

/// How pieces are sent.
struct Way<'a> {
    places: &'a Places,
    /// Which init values are not to be computed before a row asks for them: those that do something, and those after,
    /// which may read them. What is sent has the values themselves.
    late: Vec<bool>,
}

impl code::Constants for Way<'_> {
    fn param(&self, _: u32) -> Option<Datum> {
        Some(Datum::Null)
    }

    fn init(&self, index: usize) -> Option<Datum> {
        (!self.late.get(index)?).then_some(Datum::Null)
    }
}

/// Puts the pieces of a query that run elsewhere under [`P::Gather`]: of `root`, and of the init values `init` that
/// are computed once. A subquery that runs for each row, with those that it has of its own, and the steps of a
/// recursion read what they need from here.
pub(super) fn gather(root: &mut P, init: &mut [InitValue], places: &Places) {
    let far = |l: &Lies| matches!(l, Lies::In(_) | Lies::Divided(_));
    if !places.values().any(far) {
        return;
    }
    let mut acts = false;
    let late = init.iter().map(|v| {
        acts |= v.acts();
        acts
    });
    let way = Way {
        places,
        late: late.collect(),
    };
    let mut again = vec![false; init.len()];
    for (i, v) in init.iter().enumerate() {
        match v {
            InitValue::Subplan(s) => again[s.first..i].fill(true),
            InitValue::Recursion(r) => again[r.work..i].fill(true),
            _ => {}
        }
    }
    let one = |p: &mut P| *p = split(std::mem::replace(p, nothing()), &way);
    for (v, again) in init.iter_mut().zip(again) {
        if let (false, InitValue::Subquery(p) | InitValue::Rows(p) | InitValue::Set(p)) = (again, v)
        {
            one(p);
        }
    }
    one(root);
}

/// Whether pieces of `query` run elsewhere.
pub(super) fn is_in(query: &Query) -> bool {
    fn below(p: &P) -> bool {
        matches!(p, P::Gather { .. }) || p.children().into_iter().any(below)
    }
    let init = query.init.iter().flat_map(InitValue::plans);
    init.chain([&query.root]).any(below)
}

pub(super) fn nothing() -> P {
    P::Values {
        schema: Vec::new(),
        rows: Vec::new(),
    }
}

fn boxed(p: P) -> Box<P> {
    Box::new(p)
}

/// Whether the rows of `p` are made elsewhere: some of them, and with some work if it is only to give `p` itself.
fn is_far(p: &P, alone: bool, places: &Places) -> bool {
    apart(p, places).is_some_and(|a| (a.is_work || !alone) && !matches!(a.lies, Lies::Everywhere))
}

/// `p` under a [`P::Gather`], if it has a code.
fn sent(p: P, way: &Way<'_>) -> Result<P, Box<P>> {
    match code::encode(&p, way, &mut Vec::new()) {
        true => Ok(P::Gather { input: boxed(p) }),
        false => Err(boxed(p)),
    }
}

fn split(p: P, way: &Way<'_>) -> P {
    let places = way.places;
    let p = match is_far(&p, true, places) {
        true => match sent(p, way) {
            Ok(p) => return p,
            Err(p) => *p,
        },
        false => p,
    };
    let below = |p: Box<P>| boxed(split(*p, way));
    match p {
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let parts = match is_far(&input, false, places) {
                true => in_parts(&input, &group_by, &aggs),
                false => None,
            };
            let input =
                match parts.map(|p| (sent(p.first(*input.clone(), group_by.clone()), way), p)) {
                    Some((Ok(first), parts)) => return parts.last(first, group_by),
                    _ => below(input),
                };
            P::HashAggregate {
                input,
                group_by,
                aggs,
            }
        }
        P::Limit {
            input,
            limit: Some(limit),
            offset: None,
        } => first_rows(*input, limit, way),
        P::HashJoin {
            left,
            right,
            kind,
            keys,
            residual,
        } => {
            // A side that the join asks for a few keys is asked here.
            let side = |p: Box<P>| if is_keyed(&p) { p } else { below(p) };
            P::HashJoin {
                left: side(left),
                right: side(right),
                kind,
                keys,
                residual,
            }
        }
        P::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => P::NestedLoopJoin {
            left: below(left),
            // Read again for each row of the left.
            right,
            kind,
            predicate,
        },
        p @ (P::Filter { .. }
        | P::Project { .. }
        | P::Sort { .. }
        | P::First { .. }
        | P::Limit { .. }
        | P::Window { .. }
        | P::Expand { .. }
        | P::Lateral { .. }
        | P::Append { .. }
        | P::Insert { .. }) => map_children(p, &mut |p| split(p, way)),
        // The others read rows as they are asked for, or to change them.
        p => p,
    }
}

fn is_keyed(p: &P) -> bool {
    match p {
        P::Keyed { .. } => true,
        P::Filter { input, .. } | P::Project { input, .. } => is_keyed(input),
        _ => false,
    }
}

/// The first `limit` rows of `input`: they are among the first of each group.
fn first_rows(input: P, limit: X, way: &Way<'_>) -> P {
    let some = |p: P| P::Limit {
        input: boxed(p),
        limit: Some(limit.clone()),
        offset: None,
    };
    let (below, keys) = match &input {
        P::Sort { input, keys } => (&**input, Some(keys.clone())),
        input => (input, None),
    };
    if !is_far(below, keys.is_none(), way.places) {
        return some(split(input, way));
    }
    match (sent(some(input), way), keys) {
        (Ok(first), Some(keys)) => some(P::Sort {
            input: boxed(first),
            keys,
        }),
        (Ok(first), None) => some(first),
        (Err(p), _) => match *p {
            P::Limit { input, .. } => some(split(*input, way)),
            p => p,
        },
    }
}

/// How `p` runs if each group has its own rows: none if what comes of that is not what `p` gives, in any order.
fn apart(p: &P, places: &Places) -> Option<Apart> {
    match p {
        P::SeqScan {
            table, projection, ..
        } => scan(p, table.id, projection, true, places),
        // What reads the rows in the order of an index merges those of the partitions.
        P::IndexScan {
            table,
            projection,
            ordered: false,
            ..
        }
        | P::IndexProbe {
            table,
            projection,
            ordered: false,
            ..
        } => scan(p, table.id, projection, false, places),
        P::PkGet {
            table, projection, ..
        } => scan(p, table.id, projection, false, places),
        P::Values { .. } => Some(Apart {
            lies: Lies::Everywhere,
            keys: Vec::new(),
            is_work: false,
        }),
        P::Keyed { input, .. } | P::Filter { input, .. } => apart(input, places),
        P::Project { input, exprs } => {
            let below = apart(input, places)?;
            let of = |c: &usize| {
                let made = exprs.iter().enumerate();
                let c = *c;
                made.filter_map(move |(i, (e, _))| (*e == X::Column(c)).then_some(i))
            };
            let keys = below.keys.iter();
            Some(Apart {
                keys: keys.map(|k| k.iter().flat_map(of).collect()).collect(),
                ..below
            })
        }
        P::HashAggregate {
            input, group_by, ..
        } => {
            let below = apart(input, places)?;
            let of = |c: usize| group_by.iter().position(|(e, _)| *e == X::Column(c));
            let keys = below.keys.iter();
            let keys = keys.map(|k| k.iter().filter_map(|c| of(*c)).collect());
            let keys: Vec<Vec<usize>> = keys.collect();
            // A group is made of the rows of one partition.
            let is_whole = match below.lies {
                Lies::Divided(_) => keys.iter().all(|k| !k.is_empty()),
                _ => true,
            };
            is_whole.then_some(Apart {
                lies: below.lies,
                keys,
                is_work: true,
            })
        }
        P::HashJoin {
            left,
            right,
            kind,
            keys,
            ..
        } => {
            let (l, r) = (apart(left, places)?, apart(right, places)?);
            let is_aligned = || aligned((left, &l), (right, &r), keys);
            join(&l, &r, *kind, is_aligned, left)
        }
        P::NestedLoopJoin {
            left, right, kind, ..
        } => {
            let (l, r) = (apart(left, places)?, apart(right, places)?);
            join(&l, &r, *kind, || false, left)
        }
        _ => None,
    }
}

fn scan(p: &P, id: u64, projection: &[usize], all: bool, places: &Places) -> Option<Apart> {
    let lies = places.get(&id)?.clone();
    let (keys, is_work) = match &lies {
        Lies::Divided(by) => {
            let of = |c: &usize| {
                let c = *c;
                let kept = projection.iter().enumerate();
                kept.filter(move |(_, p)| **p == c)
                    .map(|(i, _)| i)
                    .collect()
            };
            let keys = by.columns.iter().map(of).collect();
            (keys, all || !is_held(p, &by.columns))
        }
        _ => (Vec::new(), all),
    };
    Some(Apart {
        lies,
        keys,
        is_work,
    })
}

/// A join of rows that are made apart. `is_aligned` says whether the two that a pair has are of one partition.
fn join(
    l: &Apart,
    r: &Apart,
    kind: JoinKind,
    is_aligned: impl Fn() -> bool,
    left: &P,
) -> Option<Apart> {
    use JoinKind::{Full, Inner, NotIn};
    let shifted = || -> Option<Vec<Vec<usize>>> {
        let width = left.schema().ok()?.len();
        let keys = r.keys.iter();
        Some(
            keys.map(|k| k.iter().map(|c| c + width).collect())
                .collect(),
        )
    };
    let (lies, keys) = match (&l.lies, &r.lies) {
        // Every group would have those that match nothing.
        (Lies::In(_) | Lies::Divided(_), Lies::Everywhere) if kind == Full => return None,
        (_, Lies::Everywhere) => (&l.lies, l.keys.clone()),
        (Lies::Everywhere, _) if kind == Inner => (&r.lies, shifted()?),
        (Lies::In(_), _) if l.lies.is_like(&r.lies) => (&l.lies, Vec::new()),
        // `NOT IN` is about all rows of the right.
        (Lies::Divided(_), _) if kind != NotIn && l.lies.is_like(&r.lies) && is_aligned() => {
            let mut keys = l.keys.clone();
            if kind == Inner {
                let more = shifted()?;
                keys.iter_mut()
                    .zip(more)
                    .for_each(|(k, more)| k.extend(more));
            }
            // Rows of any group may have no left side.
            if kind == Full {
                keys.iter_mut().for_each(Vec::clear);
            }
            (&l.lies, keys)
        }
        _ => return None,
    };
    Some(Apart {
        lies: lies.clone(),
        keys,
        is_work: true,
    })
}

/// Whether `keys` hold each column of the partition key of the one equal to that of the other.
fn aligned((left, l): (&P, &Apart), (right, r): (&P, &Apart), keys: &[(X, X)]) -> bool {
    let (Ok(ls), Ok(rs)) = (left.schema(), right.schema()) else {
        return false;
    };
    let pairs = l.keys.iter().zip(&r.keys);
    pairs.into_iter().all(|(a, b)| {
        keys.iter().any(|(x, y)| match (x, y) {
            // Equal values of two types may have different hashes.
            (X::Column(x), X::Column(y)) => {
                a.contains(x) && b.contains(y) && ls[*x].ty.kind == rs[*y].ty.kind
            }
            _ => false,
        })
    })
}
