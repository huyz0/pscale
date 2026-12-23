//! Init values are typed, and referred to in order.

use super::plan::{scan, t};
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::plan::{InitValue, PhysicalPlan, Query};
use crate::types::SqlType;

#[test]
fn init_values_are_typed_and_referenced_in_order() {
    let one_col = PhysicalPlan::SeqScan {
        table: t(),
        projection: vec![1],
        filter: None,
    };
    let filter_on = |index, ty| PhysicalPlan::Filter {
        input: Box::new(scan()),
        predicate: Expr::col(1).binary(BinaryOp::Eq, Expr::InitRef { index, ty }),
    };
    let q = Query {
        init: vec![
            InitValue::Subquery(Box::new(one_col.clone())),
            InitValue::Expr(
                Expr::InitRef {
                    index: 0,
                    ty: SqlType::INT4,
                }
                .binary(
                    BinaryOp::Div,
                    Expr::Param {
                        index: 1,
                        ty: SqlType::INT4,
                    },
                ),
            ),
        ],
        root: filter_on(1, SqlType::INT4),
    };
    assert_eq!(q.schema().unwrap().len(), 6);
    let forward = Query {
        init: vec![InitValue::Expr(Expr::InitRef {
            index: 0,
            ty: SqlType::INT4,
        })],
        root: scan(),
    };
    assert_eq!(
        forward.schema().unwrap_err().state,
        SqlState::DatatypeMismatch
    );
    let wrong_ty = Query {
        init: vec![InitValue::Subquery(Box::new(one_col))],
        root: filter_on(0, SqlType::INT8),
    };
    assert_eq!(
        wrong_ty.schema().unwrap_err().state,
        SqlState::DatatypeMismatch
    );
    let two_cols = Query {
        init: vec![InitValue::Subquery(Box::new(scan()))],
        root: scan(),
    };
    assert_eq!(two_cols.schema().unwrap_err().state, SqlState::SyntaxError);
    let reads_column = Query {
        init: vec![InitValue::Expr(Expr::col(0))],
        root: scan(),
    };
    assert_eq!(
        reads_column.schema().unwrap_err().state,
        SqlState::UndefinedColumn
    );
}
