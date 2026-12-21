//! Access-path choice among indexes, operators flipped to the column's side, and literals as
//! the executor receives them.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{KeyBound, PhysicalPlan as P};
use pscale_exec::types::Datum;

use super::PlanSettings;
use super::lower::literal;
use super::tests::body;
use crate::ir::Value;
use crate::types::SqlType;

fn bound(v: i32, inclusive: bool) -> Option<KeyBound> {
    Some(KeyBound {
        values: vec![X::lit(Datum::Int4(v))],
        inclusive,
    })
}

#[test]
fn a_constant_on_the_left_bounds_the_index_from_the_column_side() {
    for (sql, lo, hi) in [
        ("select a from t where 9 >= b", None, bound(9, true)),
        ("select a from t where 9 > b", None, bound(9, false)),
        ("select a from t where 5 <= b", bound(5, true), None),
        (
            "select a from t where 5 = b",
            bound(5, true),
            bound(5, true),
        ),
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(&p, P::IndexScan { lo: l, hi: h, .. } if *l == lo && *h == hi),
            "{sql}: {p:?}"
        );
    }
}

#[test]
fn the_index_binding_most_columns_wins_and_ties_keep_the_first() {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table m (a int4, b int4, c int4); create index m_a on m (a);
         create index m_b on m (b)",
    )
    .expect("ddl");
    let index = |sql: &str| {
        let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
        match super::plan_with(&b, &PlanSettings::default())
            .expect("plans")
            .root
        {
            P::Project { input, .. } => match *input {
                P::IndexScan { index, .. } => index.name,
                p => panic!("{sql}: {p:?}"),
            },
            p => panic!("{sql}: {p:?}"),
        }
    };
    assert_eq!(index("select c from m where a = 1 and b = 2"), "m_a");
    assert_eq!(index("select c from m where b = 1 and a > 0"), "m_b");
    assert_eq!(index("select c from m where a = 1 and b > 0"), "m_a");
    // One conjunct left over is the filter itself, not a conjunction of one.
    let p = body(
        "select a from t where b = 5 and c = 'x'",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { filter: Some(f), .. } if !matches!(f, X::And(_))),
        "{p:?}"
    );
}

#[test]
fn integer_literals_are_values_and_others_cast_from_text() {
    for (oid, want) in [
        (21, Datum::Int2(7)),
        (23, Datum::Int4(7)),
        (20, Datum::Int8(7)),
    ] {
        let x = literal(&Value::Int(7), SqlType::new(oid)).expect("lowers");
        assert!(
            matches!(&x, X::Literal { value, .. } if *value == want),
            "{x:?}"
        );
    }
    // Out of range for the type: cast from text, so the overflow is Postgres's error.
    let x = literal(&Value::Int(70_000), SqlType::new(21)).expect("lowers");
    assert!(matches!(x, X::Cast { .. }), "{x:?}");
    // Unlimited text is the literal itself; a length-limited string is cast to its limit.
    let x = literal(&Value::Str("ab".into()), SqlType::new(25)).expect("lowers");
    assert!(
        matches!(&x, X::Literal { value: Datum::Text(s), .. } if &**s == "ab"),
        "{x:?}"
    );
    let x = literal(&Value::Str("ab".into()), SqlType::with_typmod(1043, 7)).expect("lowers");
    assert!(matches!(x, X::Cast { .. }), "{x:?}");
}

#[test]
fn an_equality_hashes_whichever_side_each_column_is_written() {
    for sql in [
        "select a, y from t join u on a = x",
        "select a, y from t join u on x = a",
    ] {
        for order in [vec![0, 1], vec![1, 0]] {
            let settings = PlanSettings {
                join_order: Some(order.clone()),
                ..PlanSettings::default()
            };
            let p = body(sql, settings);
            assert!(
                matches!(&p, P::HashJoin { keys, residual: None, .. } if keys.len() == 1),
                "{sql} {order:?}: {p:?}"
            );
        }
    }
}
