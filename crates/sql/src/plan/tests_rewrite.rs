//! Rewrites: outer joins kept or reduced by the filters above them, and filters moved through
//! the nodes between them and their inputs (AC-41).

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{JoinKind, PhysicalPlan as P};

use super::PlanSettings;
use super::tests::{body, join_of, root};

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
fn every_strict_form_reduces_an_outer_join() {
    let kind = |sql: &str| match join_of(&body(sql, PlanSettings::default())).0 {
        P::HashJoin { kind, .. } | P::NestedLoopJoin { kind, .. } => *kind,
        p => panic!("{sql}: {p:?}"),
    };
    for w in [
        "y = 'q' and b > 0",
        "y = 'q' or y = 'r'",
        "not (y = 'q')",
        "y is not null",
        "(y = 'q') is true",
        "(y = 'q') is false",
        "y::text = 'q'",
        "x::int8 > 5",
        "(y = 'q' and b > 0) is true",
    ] {
        let sql = format!("select a from t left join u on a = x where {w}");
        assert_eq!(kind(&sql), JoinKind::Inner, "{sql}");
    }
    for w in [
        "y = 'q' or b > 0",
        "(y = 'q') is not true",
        "coalesce(y, 'q') = 'q'",
        "(y is not null) is false",
        "(x = 1 and a = 5) is false",
    ] {
        let sql = format!("select a from t left join u on a = x where {w}");
        assert_eq!(kind(&sql), JoinKind::Left, "{sql}");
    }
    // A full join filtered strictly on one side keeps only the other side's nulls.
    for (w, want) in [
        ("b > 0 and y = 'q'", JoinKind::Inner),
        ("b > 0", JoinKind::Left),
    ] {
        let sql = format!("select a from t full join u on a = x where {w}");
        assert_eq!(kind(&sql), want, "{sql}");
    }
    // Strict on u only: the join becomes a right join, planned as a left join with the sides
    // swapped.
    let sql = "select a from t full join u on a = x where y = 'q'";
    assert_eq!(kind(sql), JoinKind::Left, "{sql}");
    let e = root(
        "select a from t full join u on a = x",
        PlanSettings::default(),
    )
    .expect_err("full join");
    assert_eq!(e.code.as_str(), "0A000");
    // A right join whose preserved side is filtered strictly on the other becomes inner.
    let sql = "select a from t right join u on a = x where b > 0";
    assert_eq!(kind(sql), JoinKind::Inner, "{sql}");
}

#[test]
fn filters_pass_through_sorts_limits_and_aggregates_into_their_inputs() {
    for sql in [
        "select b, count(*) from t where a > 1 group by b having count(*) > 1",
        "select * from (select a, b from t where b > 1 order by a) s where a > 2",
        "select * from (select a from t where b > 1 limit 3) s where a > 2",
        "insert into t (b, a) select x, x + 100 from u where y = 'q'",
        "insert into u (y, x) select c, a from t where a > 1",
        "select * from (values (1, 2), (3, 4)) v (p, q) where p > 1",
    ] {
        root(sql, PlanSettings::default())
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
            .schema()
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
}

#[test]
fn a_condition_on_group_keys_filters_the_rows_of_the_grouping() {
    /// Whether a filter lies over the grouping, and the grouping.
    fn grouping(p: &P, over: bool) -> (bool, &P) {
        match p {
            P::HashAggregate { input, .. } => (over, input),
            P::Filter { input, .. } => grouping(input, true),
            P::Project { input, .. } => grouping(input, over),
            other => panic!("{other:?}"),
        }
    }
    for (keys, having, above, below) in [
        ("b", "b > 1", false, true),
        ("b", "b > 1 and count(*) > 1", true, true),
        ("b", "b > 1 or count(*) > 1", true, false),
        ("b, c, a % 3", "c < 'x' and b + a % 3 > 1", false, true),
        // Drawn once for each group, not for each row.
        ("b", "b > random()", true, false),
        // The key's own draw, not another.
        ("b, random()", "random() > 0.5", true, false),
    ] {
        let sql = format!("select count(*) from t group by {keys} having {having}");
        let p = body(&sql, PlanSettings::default());
        let (over, input) = grouping(&p, false);
        assert_eq!(over, above, "{sql}: {p:?}");
        let mut at = input;
        while let P::Project { input, .. } = at {
            at = input;
        }
        let filtered = match at {
            P::SeqScan { filter, .. } => filter.is_some(),
            other => matches!(other, P::Filter { .. } | P::IndexScan { .. }),
        };
        assert_eq!(filtered, below, "{sql}: {p:?}");
    }
    // There is a group even of no rows: the condition holds for it too.
    let p = body(
        "select count(*) from t having now() is null",
        PlanSettings::default(),
    );
    assert!(grouping(&p, false).0, "{p:?}");
}

/// Plans `sql` over the test schema and checks the plan's expressions against its inputs.
fn validates(sql: &str) {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(super::tests::DDL).expect("ddl");
    let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
    let q = super::plan_with(&b, &PlanSettings::default()).expect("plans");
    q.schema().unwrap_or_else(|e| panic!("{sql}: {e:?}"));
}

#[test]
fn in_subqueries_group_their_left_side() {
    // IN's left side is an argument like any other: grouped, then read from the group.
    validates("select b from t group by b having b in (select x from u)");
    validates("select b, count(*) from t group by b having b + 1 in (select x from u)");
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(super::tests::DDL).expect("ddl");
    let sql = "select b from t group by b having a in (select x from u)";
    let e = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect_err(sql);
    assert_eq!(e.code.as_str(), "42803", "{sql}");
}

#[test]
fn constants_are_expressions_without_columns() {
    use crate::ir::{Expr, Value};
    use crate::types::{INT4, SqlType};
    let one = Expr::Const {
        value: Value::Int(1),
        ty: SqlType::new(INT4),
        slot: None,
    };
    assert!(one.is_constant());
    let col = Expr::Col {
        id: 0,
        ty: SqlType::new(INT4),
    };
    assert!(!col.is_constant());
}

#[test]
fn a_right_join_condition_on_its_nullable_side_filters_that_side() {
    let p = body(
        "select a from t right join u on a = x and b = 1",
        PlanSettings::default(),
    );
    assert!(
        matches!(
            join_of(&p),
            (
                P::HashJoin {
                    kind: JoinKind::Left,
                    residual: None,
                    ..
                },
                false
            )
        ),
        "{p:?}"
    );
}

#[test]
fn an_uncorrelated_exists_is_an_init_value_and_a_correlated_one_a_join() {
    let plan = |sql: &str| {
        let mut c = crate::MemCatalog::new();
        c.apply_ddl(super::tests::DDL).expect("ddl");
        let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
        super::plan_with(&b, &PlanSettings::default()).expect("plans")
    };
    for sql in [
        "select a from t where exists (select 1 from u where x = 5)",
        "select a from t where not exists (select from u)",
        "select exists (select 1 from u), a from t",
    ] {
        let q = plan(sql);
        assert_eq!(q.init.len(), 1, "{sql}");
        assert!(
            !matches!(
                join_of(&body(sql, PlanSettings::default())).0,
                P::HashJoin { .. } | P::NestedLoopJoin { .. }
            ),
            "{sql}"
        );
    }
    let sql = "select a from t where exists (select 1 from u where x = a)";
    assert!(plan(sql).init.is_empty(), "{sql}");
    assert!(
        matches!(
            join_of(&body(sql, PlanSettings::default())).0,
            P::HashJoin {
                kind: JoinKind::Semi,
                ..
            }
        ),
        "{sql}"
    );
}

/// Any equality of a value of each side is a key, whatever its types and whichever side is
/// written first; the rest of the condition is tested on the pairs.
#[test]
fn a_join_hashes_on_expressions_of_one_side_each() {
    let keys = |sql: &str| match join_of(&body(sql, PlanSettings::default())).0 {
        P::HashJoin { keys, residual, .. } => (keys.clone(), residual.is_some()),
        p => panic!("{sql}: {p:?}"),
    };
    for (on, count, rest) in [
        ("a = x::int8", 1, false),
        ("x::int8 = a", 1, false),
        ("b + 1 = x * 2 and c = y", 2, false),
        ("lower(y) = lower(c) and b < x", 1, true),
        ("a = x and a + x = 4", 1, true),
        ("a = x and b = random(1, x)", 1, true),
    ] {
        let sql = format!("select t.b, u.y from t join u on {on}");
        let (keys, residual) = keys(&sql);
        assert_eq!((keys.len(), residual), (count, rest), "{sql}: {keys:?}");
        // Each key reads the columns of its own side.
        for (l, r) in &keys {
            for (e, width) in [(l, 3), (r, 2)] {
                e.visit(&mut |x| {
                    assert!(!matches!(x, X::Column(c) if *c >= width), "{sql}: {e:?}")
                });
            }
        }
    }
    // A varchar has the bytes of the text it is compared as: no key is computed.
    let (keys, _) = keys("select 1 from u join s on y = v");
    assert!(
        matches!(keys[..], [(X::Column(_), X::Column(_))]),
        "{keys:?}"
    );
    // No side of these is of one input, or is the same each time.
    for on in [
        "a + x = 4",
        "a = random(1, 9) + x",
        "a < x",
        "a = x or b = x",
    ] {
        let sql = format!("select 1 from t join u on {on}");
        let p = body(&sql, PlanSettings::default());
        assert!(
            matches!(join_of(&p).0, P::NestedLoopJoin { .. }),
            "{sql}: {p:?}"
        );
    }
}

/// The scans under `p`, each with whether it filters its rows, and which columns it gives.
fn scans(p: &P, out: &mut Vec<(bool, Vec<usize>)>) {
    if let P::SeqScan {
        filter, projection, ..
    }
    | P::IndexScan {
        filter, projection, ..
    } = p
    {
        let ranged = matches!(p, P::IndexScan { .. });
        out.push((filter.is_some() || ranged, projection.clone()));
    }
    p.children().into_iter().for_each(|c| scans(c, out));
}

fn scans_of(sql: &str) -> Vec<(bool, Vec<usize>)> {
    let mut out = Vec::new();
    scans(
        &root(sql, PlanSettings::default()).expect("plans"),
        &mut out,
    );
    out
}

#[test]
fn a_condition_on_a_subquery_moves_to_the_tables_it_reads() {
    for (from, moves) in [
        ("(select a, b from t) s", true),
        ("(select a + 1 a from t) s", true),
        ("(select a from t order by b) s", true),
        ("(select a from t union all select x from u) s", true),
        ("(select a from t union select x from u) s", true),
        ("(select a from t intersect select x from u) s", true),
        ("(select a from t except select x from u) s", false),
        ("(select a from t except all select x from u) s", false),
        ("(select distinct a from t) s", true),
        ("(select a, count(*) from t group by a) s", true),
        ("(select a from t limit 5) s", false),
        (
            "(select a from t union all select x from u limit 5) s",
            false,
        ),
        ("(select count(b) a from t group by c) s", false),
        ("(select random(1, a) a from t) s", false),
        (
            "(select random(1, a) a from t union all select x from u) s",
            false,
        ),
    ] {
        let sql = format!("select a from {from} where a > 7");
        let filtered: Vec<bool> = scans_of(&sql).into_iter().map(|s| s.0).collect();
        // A member that draws its values keeps the condition over all of them.
        let want = match from.contains("random") && from.contains("union") {
            true => vec![false, true],
            false => vec![moves; filtered.len()],
        };
        assert_eq!(filtered, want, "{sql}");
    }
    // Each member finds its rows by its own index.
    let sql = "select a from (select a, c from t union all select b, c from t) s where a = 7";
    let p = root(sql, PlanSettings::default()).expect("plans");
    let shown = format!("{p:?}");
    assert!(
        shown.contains("PkGet") && shown.contains("IndexScan"),
        "{p:?}"
    );
    // A volatile condition is asked once for each row that is there.
    let sql = "select a from (select a from t order by b) s where a > random(1, 5)";
    assert!(!scans_of(sql)[0].0);
}

#[test]
fn what_nobody_reads_of_a_subquery_is_not_computed() {
    for (sql, want) in [
        ("select a from (select * from t) s", vec![vec![0]]),
        ("select a from (select a, b || c from t) s", vec![vec![0]]),
        (
            "select count(*) from (select * from t union all select x, x, y from u) s",
            vec![vec![0], vec![0]],
        ),
        (
            "select b from (select a, b, c from t union all select x, x + 1, y from u) s",
            vec![vec![1], vec![0]],
        ),
        // Two rows that differ in one column only are two.
        (
            "select b from (select b, c from t union select x, y from u) s",
            vec![vec![1, 2], vec![0, 1]],
        ),
        (
            "select b from (select b, sum(a) from t group by b) s",
            vec![vec![1]],
        ),
        // A function that has an effect has it.
        (
            "select a from (select a, random(1, b) from t) s",
            vec![vec![0, 1]],
        ),
    ] {
        let got: Vec<_> = scans_of(sql).into_iter().map(|s| s.1).collect();
        assert_eq!(got, want, "{sql}");
    }
}

#[test]
fn a_row_that_is_only_taken_apart_is_not_made() {
    let plan = |sql: &str| format!("{:?}", body(sql, PlanSettings::default()));
    for sql in [
        "select (s.r).b, s.a from (select t r, a from t) s where (s.r).a = 2",
        "select sum((s.r).b) from (select t r from t) s group by (s.r).c",
        "select count(t), count(s) from t left join (select x, y from u) s on x = a",
    ] {
        assert!(!plan(sql).contains("Row("), "{sql}: {}", plan(sql));
    }
    let field = plan("select (s.r).b from (select t r from t) s where (s.r).a = 2");
    assert_eq!(field, plan("select b from t where a = 2"));
    for sql in [
        // It is read whole too, distinct, or not the same for each reading.
        "select (s.r).b, s.r from (select t r from t) s",
        "select count(distinct t) from t",
        "select (s.r).f1 from (select row(random(), a) r from t) s where (s.r).f2 = 2",
        "select (s.r).f1, (s.r).f1 + 1 from (select row(b / 2, a) r from t) s",
    ] {
        assert!(plan(sql).contains("Row("), "{sql}: {}", plan(sql));
    }
}
