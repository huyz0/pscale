//! Conditions on the columns that a search index has beside its words or vectors (`INCLUDE`), which it
//! can test before anybody reads a row.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::{Beside, KeyPart, Test};
use pscale_exec::types::{Datum, Field, TypeKind};

use super::paths::key_test;
use super::probes::any_of;

/// Whether an index has the values of this type in their order.
fn is_ordered(kind: TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Bool
            | TypeKind::Int2
            | TypeKind::Int4
            | TypeKind::Int8
            | TypeKind::Date
            | TypeKind::Timestamp
            | TypeKind::TimestampTz
            | TypeKind::Float4
            | TypeKind::Float8
    )
}

/// Whether equal values of this type are equal bytes.
fn is_equal(kind: TypeKind) -> bool {
    matches!(kind, TypeKind::Text | TypeKind::Varchar | TypeKind::Uuid)
}

/// `e` as a condition on one of the columns `included`, if an index that has them can tell whether it holds.
pub(super) fn beside(e: &X, included: &[usize], cols: &[Field]) -> Option<Beside> {
    if included.is_empty() {
        return None;
    }
    let (column, test) = of(e, cols)?;
    let kind = cols.get(column)?.ty.kind;
    let tells = match &test {
        Test::Is(BinaryOp::Eq, _) => is_ordered(kind) || is_equal(kind),
        Test::Is(..) => is_ordered(kind),
        Test::IsNull | Test::IsNotNull => true,
    };
    (tells && included.contains(&column)).then_some(Beside { column, test })
}

fn of(e: &X, cols: &[Field]) -> Option<(usize, Test<KeyPart>)> {
    if let Some((c, op, value)) = key_test(e, cols) {
        return Some((c, Test::Is(op, KeyPart::One(value.clone()))));
    }
    if let Some((c, any)) = any_of(e, cols) {
        return Some((c, Test::Is(BinaryOp::Eq, any)));
    }
    let is = |c: &usize, value| {
        let is_bool = cols.get(*c)?.ty.kind == TypeKind::Bool;
        let value = KeyPart::One(X::lit(Datum::Bool(value)));
        is_bool.then_some((*c, Test::Is(BinaryOp::Eq, value)))
    };
    match e {
        X::Column(c) => is(c, true),
        X::Unary { op, arg } => match (op, &**arg) {
            (UnaryOp::Not, X::Column(c)) => is(c, false),
            (UnaryOp::IsNull, X::Column(c)) => Some((*c, Test::IsNull)),
            (UnaryOp::IsNotNull, X::Column(c)) => Some((*c, Test::IsNotNull)),
            _ => None,
        },
        _ => None,
    }
}

/// All that `filter` asks of `included`.
pub(super) fn all(filter: Option<&X>, included: &[usize], cols: &[Field]) -> Vec<Beside> {
    let parts = match filter {
        None => &[],
        Some(X::And(all)) => &all[..],
        Some(one) => std::slice::from_ref(one),
    };
    let of = |e| beside(e, included, cols);
    parts.iter().filter_map(of).collect()
}
