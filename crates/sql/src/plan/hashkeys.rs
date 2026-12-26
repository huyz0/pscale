//! The keys of a hash join: the conjuncts of a join's condition that equate an expression over
//! one side with an expression over the other, as Postgres's `hash_inner_and_outer` finds them.
//! What is left of the condition is tested on the pairs with equal keys.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::{JoinKind, PhysicalPlan as P};
use pscale_exec::types::{Field, TypeKind};

use super::generic::children_mut;
use super::paths::{and, column, conjuncts, keep};

/// Which input of a join an expression reads.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Right,
}

/// The one side whose columns `e` reads, the first `width` being the left's; none if it reads
/// both or neither, or gives another value each time.
fn side(e: &X, width: usize) -> Option<Side> {
    let (mut left, mut right) = (false, false);
    e.visit(&mut |x| {
        if let X::Column(c) = x {
            left |= *c < width;
            right |= *c >= width;
        }
    });
    match (left, right) {
        _ if e.is_volatile() => None,
        (true, false) => Some(Side::Left),
        (false, true) => Some(Side::Right),
        _ => None,
    }
}

/// `e`, over both sides' columns, over the right's own.
fn from_right(e: &mut X, width: usize) {
    if let X::Column(c) = e {
        *c -= width;
    }
    children_mut(e, &mut |x| from_right(x, width));
}

/// `e` as a key: the column itself where it has the same values.
fn key(e: &X, cols: &[Field]) -> X {
    column(e, cols).map_or_else(|| e.clone(), X::Column)
}

/// Whether keys of these kinds are equal where their values are. A `char(n)` is compared
/// without its padding, so only with another.
fn alike(a: TypeKind, b: TypeKind) -> bool {
    let text = |k| matches!(k, TypeKind::Text | TypeKind::Varchar | TypeKind::Name);
    a == b || (text(a) && text(b))
}

/// The left and the right key of a conjunct that equates a value of each side, over the
/// columns of its own side.
pub(super) fn keys_of(e: &X, both: &[Field], width: usize) -> Option<(X, X)> {
    let X::Binary {
        op: BinaryOp::Eq,
        left: a,
        right: b,
    } = e
    else {
        return None;
    };
    let (l, r) = match (side(a, width)?, side(b, width)?) {
        (Side::Left, Side::Right) => (a, b),
        (Side::Right, Side::Left) => (b, a),
        _ => return None,
    };
    let (l, mut r) = (key(l, both), key(r, both));
    let kinds = (l.ty(both).ok()?.kind, r.ty(both).ok()?.kind);
    from_right(&mut r, width);
    alike(kinds.0, kinds.1).then_some((l, r))
}

/// `a = b` of `(a = b) IS NOT FALSE`, the condition that `a NOT IN (SELECT b ..)` is an anti
/// join on.
fn not_in(pred: &X) -> Option<&X> {
    match pred {
        X::Unary {
            op: UnaryOp::IsNotFalse,
            arg,
        } => Some(arg),
        _ => None,
    }
}

/// A nested-loop join whose condition equates a value of each side, as a hash join.
pub(super) fn hashed(p: P) -> P {
    let P::NestedLoopJoin {
        left,
        right,
        kind:
            kind @ (JoinKind::Inner | JoinKind::Left | JoinKind::Full | JoinKind::Semi | JoinKind::Anti),
        predicate: Some(pred),
    } = p
    else {
        return p;
    };
    let parts = conjuncts(pred);
    let (mut keys, mut used) = (Vec::new(), Vec::new());
    let (mut both, mut width) = (Vec::<Field>::new(), 0);
    if let (Ok(l), Ok(r)) = (left.schema(), right.schema()) {
        width = l.len();
        both.extend(l.iter().chain(r.iter()).cloned());
    }
    for (i, e) in parts.iter().enumerate() {
        if let Some(k) = keys_of(e, &both, width) {
            keys.push(k);
            used.push(i);
        }
    }
    if let (JoinKind::Anti, [only]) = (kind, &parts[..])
        && let Some(k) = not_in(only).and_then(|e| keys_of(e, &both, width))
    {
        return P::HashJoin {
            left,
            right,
            kind: JoinKind::NotIn,
            keys: vec![k],
            residual: None,
        };
    }
    if keys.is_empty() {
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
