//! Row estimates: Postgres's defaults and the statistics the catalog offers, per relation kind.

use super::estimate::{most, rows};
use crate::bind::Statement;
use crate::catalog::{Catalog, ColumnStats, MemCatalog};
use crate::ir::Rel;
use crate::{Settings, bind_sql};

/// `t` holds 10,000 rows and `b` 50 distinct values; `u` 100 rows, nothing known of `x`.
fn catalog(b_distinct: f64) -> MemCatalog {
    let mut c = MemCatalog::new();
    c.apply_ddl("create table t (a int4 primary key, b int4, c text); create table u (x int4)")
        .expect("ddl");
    for (name, n) in [("t", 10_000.0), ("u", 100.0)] {
        let mut def = (*c.table("public", name).expect("table")).clone();
        def.rows = Some(n);
        if name == "t" {
            def.columns[1].stats = Some(ColumnStats {
                null_frac: 0.0,
                n_distinct: b_distinct,
            });
        }
        c.put(def);
    }
    c
}

fn estimate(c: &MemCatalog, sql: &str) -> f64 {
    of(c, sql, rows)
}

fn of(c: &MemCatalog, sql: &str, tell: fn(&Rel) -> f64) -> f64 {
    let b = bind_sql(c, &Settings::default(), sql, &[]).expect("binds");
    match &b.stmt {
        Statement::Select { rel, .. } => tell(rel),
        _ => panic!("{sql}: not a query"),
    }
}

fn close(got: f64, want: f64, sql: &str) {
    assert!(
        (got - want).abs() < 1e-6 * want.max(1.0),
        "{sql}: {got}, want {want}"
    );
}

#[test]
fn scans_and_filters_estimate_as_postgres_defaults() {
    let c = catalog(50.0);
    for (sql, want) in [
        ("select a from t", 10_000.0),
        ("select a from t where a = 5", 1.0),
        ("select a from t where b = 5", 200.0),
        ("select a from t where b < 5", 10_000.0 / 3.0),
        ("select a from t where b = 5 and c = 'x'", 1.0),
        (
            "select a from t where b = 5 or c = 'x'",
            10_000.0 * (1.0 - 0.98 * 0.995),
        ),
        ("select a from t where not b = 5", 9_800.0),
        ("select a from t where b is null", 50.0),
        // Equal to another column, not a constant: the default.
        ("select a from t where b = a + 1", 50.0),
        ("select a from t where c like 'x'", 5_000.0),
        ("select a from t limit 3", 10_000.0),
        ("select a from t order by b", 10_000.0),
        ("select count(*) from t", 1.0),
        ("select b, count(*) from t group by b", 200.0),
        ("select b, count(*) from u, t group by b", 200.0),
        ("select * from (values (1), (2), (3)) v (n)", 3.0),
    ] {
        close(estimate(&c, sql), want, sql);
    }
    // A negative n_distinct is a fraction of the rows.
    let c = catalog(-0.5);
    close(estimate(&c, "select a from t where b = 5"), 2.0, "fraction");
}

#[test]
fn joins_estimate_by_their_kind() {
    let c = catalog(50.0);
    // u.x has the default 200 distinct values against b's 50: the larger divides.
    let inner = 100.0 * 10_000.0 / 200.0;
    for (sql, want) in [
        ("select 1 from u join t on u.x = t.b", inner),
        ("select 1 from u left join t on u.x = t.b", inner),
        ("select 1 from t left join u on u.x = t.b", 10_000.0),
        ("select 1 from u right join t on u.x = t.b", 10_000.0),
        ("select 1 from t right join u on u.x = t.b", inner),
        ("select 1 from u full join t on u.x = t.b", 10_100.0),
        (
            "select 1 from u full join t on u.x < t.b",
            100.0 * 10_000.0 / 3.0,
        ),
        (
            "select 1 from u join t on u.x < t.b",
            100.0 * 10_000.0 / 3.0,
        ),
        ("select 1 from u cross join t", 1_000_000.0),
        (
            "select 1 from u join t on u.x = t.b and u.x < t.b",
            inner / 3.0,
        ),
        ("select 1 from u join t on u.x <> t.b", 500_000.0),
    ] {
        close(estimate(&c, sql), want, sql);
    }
    // b's 500 distinct values divide, from whichever side it is on.
    let c = catalog(500.0);
    for sql in [
        "select 1 from u join t on u.x = t.b",
        "select 1 from t join u on t.b = u.x",
        "select 1 from t join u on u.x = t.b",
    ] {
        close(estimate(&c, sql), 2_000.0, sql);
    }
}

/// Sets the first join's kind, as the semi- and anti-join rewrites do.
fn set_kind(r: &mut crate::ir::Rel, to: crate::ir::JoinKind) -> bool {
    if let crate::ir::Rel::Join { kind, .. } = r {
        *kind = to;
        return true;
    }
    r.inputs_mut().any(|i| set_kind(i, to))
}

#[test]
fn semi_and_anti_joins_keep_half_their_left_side() {
    let c = catalog(50.0);
    for kind in [crate::ir::JoinKind::Semi, crate::ir::JoinKind::Anti] {
        let mut b = bind_sql(
            &c,
            &Settings::default(),
            "select 1 from t join u on u.x = t.b",
            &[],
        )
        .expect("binds");
        let Statement::Select { rel, .. } = &mut b.stmt else {
            panic!("not a query");
        };
        assert!(set_kind(rel, kind));
        close(rows(rel), 5_000.0, "semi");
    }
}

#[test]
fn the_most_rows_are_those_of_filters_that_keep_all() {
    let c = catalog(50.0);
    for (sql, want) in [
        ("select a from t where b = 5 and c = 'x'", 10_000.0),
        ("select a + 1 from t where b = 5 order by b", 10_000.0),
        ("select a from t where b = 5 limit 3", 10_000.0),
        ("select a from t where b = 5 for update", 10_000.0),
        ("select b, count(*) from t group by b", 10_000.0),
        ("select count(*) from t", 1.0),
        ("select distinct on (b) a from t order by b", 10_000.0),
        (
            "select rank() over (order by b) from t where b = 5",
            10_000.0,
        ),
        (
            "select a from t where b = 5 union all select x from u where x = 1",
            10_100.0,
        ),
        (
            "select 1 from (select x from u where x = 1) u left join t on x = b",
            100.0,
        ),
        (
            "select 1 from t right join (select x from u where x = 1) u on x = b",
            100.0,
        ),
        (
            "select a, generate_series(1, 3) from t where b = 5",
            30_000.0,
        ),
        // More than one partner each.
        ("select 1 from u left join t on x = b", 5_000.0),
        ("select 1 from t right join u on x = b", 5_000.0),
        ("select 1 from u join t on x = b", 5_000.0),
    ] {
        close(of(&c, sql, most), want, sql);
    }
}
