//! Pseudoconstant quals: the conjuncts of a `WHERE` that read no column and
//! call no volatile function, which Postgres moves into a gating `Result` evaluated once before its
//! input (`create_gating_plan`).

use crate::expr::Expr;

/// Whether `e` may differ from row to row.
fn by_row(e: &Expr) -> bool {
    let mut varies = e.is_volatile();
    e.visit(&mut |x| varies |= matches!(x, Expr::Column(_)));
    varies
}

fn and(mut args: Vec<Expr>) -> Option<Expr> {
    match args.len() {
        0 => None,
        1 => args.pop(),
        _ => Some(Expr::And(args)),
    }
}

/// Splits `predicate` into the conjuncts that are one value (the gate, a list
/// tested in order like `ExecQual`, closed at the first that is not true)
/// and the rest, each in its original order.
pub(super) fn split(predicate: Expr) -> (Vec<Expr>, Option<Expr>) {
    let args = match predicate {
        Expr::And(args) => args,
        e if by_row(&e) => return (Vec::new(), Some(e)),
        e => return (vec![e], None),
    };
    let (rows, gate): (Vec<Expr>, Vec<Expr>) = args.into_iter().partition(by_row);
    (gate, and(rows))
}

#[cfg(test)]
mod tests {
    use super::split;
    use crate::expr::{BinaryOp, Expr};
    use crate::types::Datum;

    /// The row conjuncts come back as the plain predicate when one is
    /// left and as nothing when none is, never as a one-arm `AND`.
    #[test]
    fn split_leaves_no_one_arm_and() {
        let row = || Expr::col(0).binary(BinaryOp::Gt, Expr::lit(Datum::Int4(1)));
        let gate = || Expr::lit(Datum::Bool(true));
        assert_eq!(
            split(Expr::And(vec![row(), gate()])),
            (vec![gate()], Some(row()))
        );
        assert_eq!(
            split(Expr::And(vec![gate(), gate()])),
            (vec![gate(), gate()], None)
        );
        let both = Expr::And(vec![row(), gate(), row()]);
        assert_eq!(
            split(both),
            (vec![gate()], Some(Expr::And(vec![row(), row()])))
        );
        assert_eq!(split(row()), (vec![], Some(row())));
        assert_eq!(split(gate()), (vec![gate()], None));
    }
}
