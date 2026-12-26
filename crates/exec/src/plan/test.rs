//! What a scan by an index tests of its rows, as conditions over the table's columns: to test a row
//! that was found another way.

use super::{IndexRef, KeyBound, KeyPart, TableRef};
use crate::arrays::{ArrayOp, Test};
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::types::{SqlType, TypeKind};

/// Lists of so many values are as good as comparisons with each.
const SHORT: usize = 16;

/// The column `c` as what its key is compared with: a `cidr` as an `inet`.
fn key_column(table: &TableRef, c: usize, key: &Expr) -> Expr {
    let inet = SqlType::of(TypeKind::Inet);
    let of = table.columns.get(c).map(|f| f.ty.kind);
    match (of, key.ty(&[])) {
        (Some(TypeKind::Cidr), Ok(k)) if k == inet => Expr::Column(c).cast(inet),
        _ => Expr::Column(c),
    }
}

/// The column `c` as what the elements of `array` are compared with.
fn array_column(table: &TableRef, c: usize, array: &Expr) -> Expr {
    let element = array.ty(&[]).ok().and_then(|t| t.kind.element());
    let of = table.columns.get(c).map(|f| f.ty.kind);
    match element {
        Some(k) if Some(k) != of => Expr::Column(c).cast(SqlType::of(k)),
        _ => Expr::Column(c),
    }
}

impl KeyPart {
    /// That column `c` equals what this says.
    pub fn test(&self, table: &TableRef, c: usize) -> Expr {
        match self {
            KeyPart::One(v) => key_column(table, c, v).binary(BinaryOp::Eq, v.clone()),
            // As the planner writes a short one, which is tested a column at a time.
            KeyPart::List(vs) if (1..=SHORT).contains(&vs.len()) => {
                let one = |v: &Expr| key_column(table, c, v).binary(BinaryOp::Eq, v.clone());
                let first = one(&vs[0]);
                match vs.len() {
                    1 => first,
                    _ => Expr::Or(vs.iter().map(one).collect()),
                }
            }
            KeyPart::List(vs) => Expr::InList {
                arg: Box::new(
                    vs.first()
                        .map_or(Expr::Column(c), |v| key_column(table, c, v)),
                ),
                list: vs.clone(),
                negated: false,
            },
            KeyPart::Array(a) => Expr::Array {
                op: ArrayOp::Any {
                    test: Test::Op(BinaryOp::Eq),
                    all: false,
                },
                args: vec![array_column(table, c, a), a.clone()],
                ty: SqlType::of(TypeKind::Bool),
            },
        }
    }
}

/// That a row is in a range of `index`. Its two ends fix all columns before the last that either has a
/// value for.
pub fn range_tests(
    (table, index): (&TableRef, &IndexRef),
    (lo, hi): (Option<&KeyBound>, Option<&KeyBound>),
    not_null: bool,
) -> Vec<Expr> {
    let mut all = Vec::new();
    let depth = |b: Option<&KeyBound>| b.map_or(0, |b| b.values.len());
    let last = depth(lo).max(depth(hi)).saturating_sub(1);
    // An end that tests a column leaves its nulls out by itself.
    let whole = |b: Option<&KeyBound>| b.is_none_or(|b| b.inclusive);
    let not_null = not_null && depth(lo) == depth(hi) && whole(lo) && whole(hi);
    if let Some(c) = index.columns.get(depth(hi)).filter(|_| not_null) {
        all.push(Expr::Column(*c).unary(UnaryOp::IsNotNull));
    }
    let one = matches!((lo, hi), (Some(l), Some(h)) if l == h && l.inclusive);
    for (bound, exact, open) in [
        (lo, BinaryOp::Ge, BinaryOp::Gt),
        (hi, BinaryOp::Le, BinaryOp::Lt),
    ] {
        let Some(b) = bound else { continue };
        for (i, (c, v)) in index.columns.iter().zip(&b.values).enumerate() {
            let op = match (i == last && !one, b.inclusive) {
                (false, _) => BinaryOp::Eq,
                (true, true) => exact,
                (true, false) => open,
            };
            let test = key_column(table, *c, v).binary(op, v.clone());
            // Both ends say it of the columns that they fix.
            if !all.contains(&test) {
                all.push(test);
            }
        }
    }
    all
}
