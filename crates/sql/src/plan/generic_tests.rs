//! A generic plan's size for the cache's budget: every expression of every plan node counts,
//! and a literal's text counts by its length.

use std::sync::Arc;

use pscale_exec::row::{Lacked, Short};

use super::plan_generic;
use crate::plan::PlanSettings;
use crate::{Catalog, MemCatalog, Settings, bind_sql};

fn bytes_with(sql: &str, settings: &PlanSettings) -> usize {
    bytes_of(MemCatalog::new(), sql, settings)
}

fn bytes_of(mut c: MemCatalog, sql: &str, settings: &PlanSettings) -> usize {
    c.apply_ddl(
        "create table t (a int4 primary key, b int4, c text); create index t_b on t (b);
         create table u (x int4, y text)",
    )
    .expect("ddl");
    let b = bind_sql(&c, &Settings::default(), sql, &[]).expect("binds");
    plan_generic(b, settings).expect("plans").bytes
}

fn bytes(sql: &str) -> usize {
    bytes_with(sql, &PlanSettings::default())
}

#[test]
fn every_node_kind_counts_its_expressions() {
    for (less, more) in [
        (
            "select a from t",
            "select a from t where b + 1 > 2 and a < 9",
        ),
        (
            "select 1 from (values (1)) v (n)",
            "select 1 from (values (1), (2)) v (n)",
        ),
        (
            "select a from t where b = 1",
            "select a from t where b = 1 and c = 'x'",
        ),
        (
            "select c from t where a = 1",
            "select c from t where a = 1 and b = 2",
        ),
        (
            "select count(*) from t group by b",
            "select count(*) from t group by b, c",
        ),
        (
            "select a, b from t order by b",
            "select a, b from t order by b, a",
        ),
        ("select a from t", "select a from t limit 2"),
        (
            "select 1 from t join u on t.b = u.x",
            "select 1 from t join u on t.b = u.x and t.a > u.x",
        ),
        (
            "insert into u values (1)",
            "insert into u values (1) returning x",
        ),
        ("delete from u", "delete from u returning x"),
    ] {
        assert!(bytes(more) > bytes(less), "{more} over {less}");
    }
    let nested = PlanSettings {
        hashjoin: false,
        ..PlanSettings::default()
    };
    let one = bytes_with("select 1 from t join u on t.a < u.x", &nested);
    let two = bytes_with("select 1 from t join u on t.a < u.x and t.b < u.x", &nested);
    assert!(two > one, "{two} > {one}");
    assert!(bytes("select a from t") > 1024);
}

#[test]
fn a_literal_kept_in_the_plan_counts_its_text() {
    // Compared by GROUP BY and the select list, the literal is pinned, so the plan holds it.
    let text = |n: usize| {
        let lit = "x".repeat(n);
        format!("select c || '{lit}' from t group by c || '{lit}'")
    };
    let grown = bytes(&text(4_000)) - bytes(&text(1));
    // One copy, in the group key; the select list reads the group.
    assert!(grown >= 2 * 4_000 - 1_000, "{grown}");
    assert!(grown <= 2 * 4_000 + 1_000, "{grown}");
}

/// A plan has nothing of what the rows of its tables lack: databases with other values use it too.
#[test]
fn what_rows_lack_is_in_no_plan() {
    let of = |n: usize, sql: &str| {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table old (a int4 primary key, b text)")
            .expect("ddl");
        let mut old = (*c.table("public", "old").expect("there")).clone();
        let lacked = vec![Lacked::Value(vec![0; n].into())];
        old.short = Some(Arc::new(Short::new(1, lacked).expect("short")));
        c.put(old);
        bytes_of(c, sql, &PlanSettings::default())
    };
    for sql in [
        "select b from old where a = 1",
        "select count(*) from old",
        "insert into old values (1, 'b')",
        "update old set b = 'c'",
        "delete from old where a = 1",
    ] {
        assert_eq!(of(100_000, sql), of(1, sql), "{sql}");
    }
}
