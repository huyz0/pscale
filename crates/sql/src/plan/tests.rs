//! Plan shapes: the access path, join method and folding each rule promises (AC-40, AC-43).

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{JoinKind, KeyBound, PhysicalPlan as P};
use pscale_exec::types::Datum;

use super::{PlanSettings, plan_with};
use crate::{MemCatalog, Settings, bind_sql};

const DDL: &str = "create table t (a int4 primary key, b int4, c text);
    create index t_b on t (b);
    create table u (x int4, y text);
    create table k (p int4, q int4, r int4, primary key (p, q));
    create index k_rq on k (r, q);
    create table s (v varchar(3));";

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

/// The join under the output projection and any filter left above it.
fn join_of(p: &P) -> (&P, bool) {
    match p {
        P::Filter { input, .. } => (join_of(input).0, true),
        p => (p, false),
    }
}

#[test]
fn filters_move_below_joins_to_the_side_they_read() {
    let p = body(
        "select a from t, u where a = x and b > 3 and y = 'q'",
        PlanSettings::default(),
    );
    let (j, above) = join_of(&p);
    assert!(!above, "{p:?}");
    let P::HashJoin {
        left,
        right,
        kind: JoinKind::Inner,
        residual: None,
        ..
    } = j
    else {
        panic!("{p:?}")
    };
    assert!(matches!(**left, P::IndexScan { .. }), "{left:?}");
    assert!(
        matches!(
            **right,
            P::SeqScan {
                filter: Some(_),
                ..
            }
        ),
        "{right:?}"
    );
}

#[test]
fn outer_joins_keep_the_nullable_side_and_reduce_when_strict() {
    // Strict on the nullable side: the left join is inner.
    let p = body(
        "select a from t left join u on a = x where y = 'q'",
        PlanSettings::default(),
    );
    assert!(
        matches!(
            join_of(&p),
            (
                P::HashJoin {
                    kind: JoinKind::Inner,
                    ..
                },
                false
            )
        ),
        "{p:?}"
    );
    // Not strict: stays left, the filter above.
    let p = body(
        "select a from t left join u on a = x where y is null",
        PlanSettings::default(),
    );
    assert!(
        matches!(
            join_of(&p),
            (
                P::HashJoin {
                    kind: JoinKind::Left,
                    ..
                },
                true
            )
        ),
        "{p:?}"
    );
    // A condition on the preserved side stays in the condition; one on the nullable side
    // filters that side first.
    let p = body(
        "select a from t left join u on a = x and b = 1 and y = 'q'",
        PlanSettings::default(),
    );
    let (j, above) = join_of(&p);
    assert!(!above, "{p:?}");
    assert!(
        matches!(j, P::HashJoin { kind: JoinKind::Left, residual: Some(_), right, .. }
            if matches!(**right, P::SeqScan { filter: Some(_), .. })),
        "{p:?}"
    );
    // A filter on the preserved side moves below.
    let p = body(
        "select a from t left join u on a = x where b = 1",
        PlanSettings::default(),
    );
    assert!(
        matches!(join_of(&p), (P::HashJoin { left, .. }, false) if matches!(**left, P::IndexScan { .. })),
        "{p:?}"
    );
}

#[test]
fn scans_read_only_the_columns_used() {
    let proj = |sql: &str| {
        let mut found = None;
        fn walk<'p>(p: &'p P, found: &mut Option<&'p [usize]>) {
            match p {
                P::SeqScan { projection, .. }
                | P::IndexScan { projection, .. }
                | P::PkGet { projection, .. } => {
                    found.get_or_insert(projection);
                }
                p => p.children().into_iter().for_each(|c| walk(c, found)),
            }
        }
        let p = root(sql, PlanSettings::default()).expect("plans");
        walk(&p, &mut found);
        found.map(<[usize]>::to_vec).expect("a scan")
    };
    assert_eq!(proj("select c from t where b = 1 and a > 0"), [2]);
    assert_eq!(proj("select y from t join u on a = x where c = 'q'"), [0]);
    assert_eq!(proj("select c from t where b = 1"), [2]);
    assert_eq!(proj("select count(*) from t"), [0]);
    assert_eq!(proj("select a from t order by c"), [0, 2]);
}

#[test]
fn assignment_to_a_length_limited_string_raises_or_drops_spaces() {
    let e = root("insert into s values ('abcd')", PlanSettings::default()).expect_err("22001");
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("22001", "value too long for type character varying(3)")
    );
    root("insert into s values ('abc   ')", PlanSettings::default()).expect("excess spaces drop");
    root(
        "insert into s values ('ab'), (null)",
        PlanSettings::default(),
    )
    .expect("fits");
    root("insert into s select v from s", PlanSettings::default()).expect("same type");
    let e = root("update s set v = v || 'x'", PlanSettings::default()).expect_err("0A000");
    assert_eq!(e.code.as_str(), "0A000", "{e:?}");
}
