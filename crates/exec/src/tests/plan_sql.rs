//! Plans as SQL (`testgen::plan_sql`), the shapes the oracle and the
//! fuzzer do not reach: literal rows, and the nodes it refuses.

use super::ops::table;
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::plan::PhysicalPlan;
use crate::testgen::plan_sql::plan;
use crate::types::{Datum, Field, SqlType};

fn values(rows: Vec<Vec<Expr>>) -> PhysicalPlan {
    PhysicalPlan::Values {
        schema: vec![
            Field::new("a", SqlType::INT4, true),
            Field::new("b", SqlType::TEXT, true),
        ],
        rows,
    }
}

#[test]
fn literal_rows_keep_their_types_and_no_rows_is_a_false_where() {
    assert_eq!(
        plan(&values(vec![])).unwrap(),
        "SELECT NULL::integer AS c0, NULL::text AS c1 WHERE false"
    );
    let one = plan(&values(vec![vec![
        Expr::lit(Datum::Int4(1)),
        Expr::null(SqlType::TEXT),
    ]]))
    .unwrap();
    assert!(one.starts_with("SELECT * FROM (VALUES (CAST("), "{one}");
    assert!(one.ends_with(" AS text))) v(c0, c1)"), "{one}");
}

#[test]
fn writes_are_refused() {
    let t = table(vec![Field::new("a", SqlType::INT4, false)]);
    let insert = PhysicalPlan::Insert {
        table: t,
        columns: vec![0],
        source: Box::new(values(vec![])),
        returning: vec![],
        check: None,
        conflict: None,
    };
    assert_eq!(
        plan(&insert).unwrap_err().state,
        SqlState::FeatureNotSupported
    );
}

#[test]
fn a_filter_nests_its_column_conjuncts_in_order_after_its_gates() {
    let input = values(vec![]);
    let gt = |c: usize| Expr::col(c).binary(BinaryOp::Gt, Expr::lit(Datum::Int4(0)));
    let p = PhysicalPlan::Filter {
        input: Box::new(input),
        predicate: Expr::And(vec![
            gt(0),
            Expr::lit(Datum::Bool(true)),
            Expr::col(1).binary(BinaryOp::Eq, Expr::lit(Datum::Text("x".into()))),
        ]),
    };
    let sql = plan(&p).unwrap();
    let wher = sql.rsplit_once(" WHERE ").unwrap().1;
    assert!(
        wher.starts_with("'t'::boolean AND (CASE WHEN (\"c0\" > "),
        "{wher}"
    );
    assert!(sql.contains(" OFFSET 0) s WHERE "), "{sql}");
}
