//! Plan shapes: the access path, join method and folding each rule promises (AC-40, AC-43).

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{KeyBound, PhysicalPlan as P};
use pscale_exec::types::Datum;

use super::{PlanSettings, plan_with};
use crate::{MemCatalog, Settings, bind_sql};

const DDL: &str = "create table t (a int4 primary key, b int4, c text);
    create index t_b on t (b);
    create table u (x int4, y text);
    create table k (p int4, q int4, r int4, primary key (p, q));
    create index k_rq on k (r, q);";

fn root(sql: &str, settings: PlanSettings) -> Result<P, crate::SqlError> {
    let mut c = MemCatalog::new();
    c.apply_ddl(DDL).expect("ddl");
    let b = bind_sql(&c, &Settings::default(), sql, &[]).expect("binds");
    Ok(plan_with(&b, &settings)?.root)
}

/// The node under the output projection.
fn body(sql: &str, settings: PlanSettings) -> P {
    match root(sql, settings).expect("plans") {
        P::Project { input, .. } => *input,
        other => panic!("no output projection: {other:?}"),
    }
}

fn int(v: i32) -> X {
    X::lit(Datum::Int4(v))
}

fn off(indexscan: bool, hashjoin: bool) -> PlanSettings {
    PlanSettings {
        indexscan,
        hashjoin,
        ..PlanSettings::default()
    }
}

#[test]
fn whole_primary_key_by_equality_is_a_point_get() {
    let p = body("select * from t where a = 3", PlanSettings::default());
    assert!(
        matches!(&p, P::PkGet { key, filter: None, .. } if key == &[int(3)]),
        "{p:?}"
    );
    // Reversed operands, a residual conjunct, and a composite key in any conjunct order.
    let p = body(
        "select * from t where 3 = a and c = 'x'",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::PkGet { key, filter: Some(_), .. } if key == &[int(3)]),
        "{p:?}"
    );
    let p = body(
        "select * from k where q = 2 and p = 1",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::PkGet { key, .. } if key == &[int(1), int(2)]),
        "{p:?}"
    );
}

#[test]
fn index_prefix_equality_and_range_give_exact_bounds() {
    let b = |v: Vec<X>, inclusive| {
        Some(KeyBound {
            values: v,
            inclusive,
        })
    };
    let p = body("select a from t where b = 5", PlanSettings::default());
    assert!(
        matches!(&p, P::IndexScan { lo, hi, filter: None, .. } if *lo == b(vec![int(5)], true) && *hi == b(vec![int(5)], true)),
        "{p:?}"
    );
    let p = body(
        "select a from t where b > 5 and b <= 9",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { lo, hi, filter: None, .. } if *lo == b(vec![int(5)], false) && *hi == b(vec![int(9)], true)),
        "{p:?}"
    );
    let p = body("select a from t where 5 < b", PlanSettings::default());
    assert!(
        matches!(&p, P::IndexScan { lo, hi: None, .. } if *lo == b(vec![int(5)], false)),
        "{p:?}"
    );
    // Equality on the leading column, then a range on the next.
    let p = body(
        "select p from k where r = 1 and q < 4",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { lo, hi, .. } if *lo == b(vec![int(1)], true) && *hi == b(vec![int(1), int(4)], false)),
        "{p:?}"
    );
}

#[test]
fn otherwise_a_scan_with_the_filter_pushed_in() {
    for sql in [
        "select a from t where c = 'x'",
        "select a from t where b = a",
        "select a from t where b + 1 = 5",
        "select p from k where q = 1",
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(
                &p,
                P::SeqScan {
                    filter: Some(_),
                    ..
                }
            ),
            "{sql}: {p:?}"
        );
    }
    let p = body("select a from t where a = 3", off(false, true));
    assert!(
        matches!(
            &p,
            P::SeqScan {
                filter: Some(_),
                ..
            }
        ),
        "{p:?}"
    );
    // Both scans off: the index path is still the cheaper last resort.
    let both = PlanSettings {
        indexscan: false,
        seqscan: false,
        ..PlanSettings::default()
    };
    let p = body("select a from t where a = 3", both);
    assert!(matches!(&p, P::PkGet { .. }), "{p:?}");
}

#[test]
fn equi_joins_hash_unless_turned_off() {
    let sql = "select a, y from t join u on a = x and y <> c";
    let p = body(sql, PlanSettings::default());
    assert!(
        matches!(&p, P::HashJoin { keys, residual: Some(_), .. } if keys == &[(X::col(0), X::col(0))]),
        "{p:?}"
    );
    let p = body(sql, off(true, false));
    assert!(matches!(&p, P::NestedLoopJoin { .. }), "{p:?}");
    let p = body("select a from t join u on a < x", PlanSettings::default());
    assert!(matches!(&p, P::NestedLoopJoin { .. }), "{p:?}");
}

#[test]
fn constants_fold_at_plan_time() {
    let e = root("select 1 / 0", PlanSettings::default()).expect_err("22012");
    assert_eq!(e.code.as_str(), "22012");
    let e = root("select a from t where b = 1 / 0", PlanSettings::default()).expect_err("22012");
    assert_eq!(e.code.as_str(), "22012");
    for sql in [
        "select a from t where false",
        "select a from t where 1 = 2",
        "select a from t where null",
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(&p, P::Values { rows, .. } if rows.is_empty()),
            "{sql}: {p:?}"
        );
    }
    let p = root("select a + (2 * 3) from t", PlanSettings::default()).expect("plans");
    let P::Project { exprs, .. } = &p else {
        panic!("{p:?}")
    };
    assert_eq!(
        exprs[0].0,
        X::col(0).binary(pscale_exec::expr::BinaryOp::Add, int(6))
    );
}
