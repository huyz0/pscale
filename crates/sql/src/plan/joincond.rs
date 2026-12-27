//! The conditions of a group of joined relations: what each reads.

use super::estimate::is_eq;
use crate::ir::{ColId, Expr};

/// A condition among the relations of a join.
pub(super) struct Cond {
    pub expr: Expr,
    /// The relations it reads, as a bit set.
    pub rels: u64,
    /// The relations each side of an equality reads, if it is one a hash join can use.
    pub sides: Option<(u64, u64)>,
    /// The columns that such an equality compares, where a side is one.
    pub cols: [Option<ColId>; 2],
    pub sel: f64,
}

/// The relations, by their columns, that `e` reads, as a bit set.
pub(super) fn reads(e: &Expr, cols: &[Vec<ColId>]) -> u64 {
    let mut read = Vec::new();
    e.columns(&mut read);
    let of = |(i, c): (usize, &Vec<ColId>)| u64::from(read.iter().any(|x| c.contains(x))) << i;
    cols.iter().enumerate().map(of).sum()
}

/// The relations each side of an equality reads, if both read some and neither gives another
/// value each time.
pub(super) fn sides(e: &Expr, cols: &[Vec<ColId>]) -> Option<(u64, u64)> {
    match e {
        Expr::Op { oid, args, .. } if is_eq(*oid) && !e.is_volatile() => {
            let [a, b] = args.as_slice() else { return None };
            let (a, b) = (reads(a, cols), reads(b, cols));
            (a != 0 && b != 0).then_some((a, b))
        }
        _ => None,
    }
}

/// The columns that `e` compares, where a side is one.
pub(super) fn columns(e: &Expr) -> [Option<ColId>; 2] {
    let col = |e: Option<&Expr>| match e {
        Some(Expr::Col { id, .. }) => Some(*id),
        _ => None,
    };
    match e {
        Expr::Op { args, .. } => [col(args.first()), col(args.get(1))],
        _ => [None; 2],
    }
}
