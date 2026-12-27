//! Which sorts by a distance use a search index, and which one.

use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{InitValue, Measure, PhysicalPlan as P};

use super::PlanSettings;
use crate::catalog::Catalog;
use crate::search::{Holds, Method, Metric, Options, SearchIndex};

/// `sql` over a table with some search indexes.
fn bound(sql: &str) -> crate::Bound {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, a int4, v vector(2), w vector(2), u vector(2), b int4, c int4);
         create index t_b on t (b); create unique index t_c on t (c)",
    )
    .expect("ddl");
    let mut t = Arc::unwrap_or_clone(c.table("public", "t").expect("made"));
    let index = |(id, name, metric, column): (u32, &str, Metric, usize)| SearchIndex {
        id,
        name: name.into(),
        method: Method::Hnsw,
        holds: Holds::Vector(metric),
        columns: vec![column],
        options: Options::default(),
        moved: 0,
    };
    t.searches = [
        (103, "v_l2_later", Metric::L2, 2),
        (100, "v_l2", Metric::L2, 2),
        (101, "v_ip", Metric::InnerProduct, 2),
        (102, "w_cos", Metric::Cosine, 3),
    ]
    .map(index)
    .into();
    c.put(t);
    crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds")
}

/// The index that `sql` uses, what by, and another path to its rows if there is one.
fn by(sql: &str, settings: &PlanSettings) -> Option<(String, Measure, Option<P>)> {
    let plan = super::plan_with(&bound(sql), settings).expect("plans");
    plan.root.schema().expect("typed");
    let mut p = &plan.root;
    loop {
        if let P::Nearest {
            input,
            path,
            index,
            query,
            rest,
            below,
            beside,
        } = p
        {
            assert!(rest.is_none() && below.is_none(), "{sql}");
            assert!(beside.is_empty(), "{sql}");
            assert!(matches!(**input, P::Sort { .. }), "{sql}: {input:?}");
            assert!(super::paths::fixed(query), "{sql}: {query:?}");
            let path = path.as_ref().map(|p| {
                assert!(matches!(**p, P::Sort { .. }), "{sql}: {p:?}");
                let mut p = &**p;
                while let Some(&input) = p.children().first() {
                    p = input;
                }
                p.clone()
            });
            return Some((index.name.clone(), index.measure, path));
        }
        p = p.children().first()?;
    }
}

fn index(sql: &str) -> Option<(String, Measure)> {
    by(sql, &PlanSettings::default()).map(|(name, measure, _)| (name, measure))
}

#[test]
fn the_first_rows_by_a_distance_come_from_an_index() {
    for (sql, name, measure) in [
        (
            "select id from t order by v <-> '[1,2]' limit 5",
            "v_l2",
            Measure::L2,
        ),
        (
            "select * from t order by '[1,2]' <-> v limit 5",
            "v_l2",
            Measure::L2,
        ),
        (
            "select id from t order by l2_distance(v, '[1,2]') limit 5",
            "v_l2",
            Measure::L2,
        ),
        (
            "select id from t order by v <#> '[1,2]' limit 5",
            "v_ip",
            Measure::InnerProduct,
        ),
        (
            "select id from t order by w <=> '[1,2]' limit 5",
            "w_cos",
            Measure::Cosine,
        ),
        (
            "select id, w <=> '[1,2]' as d from t order by d limit 5 offset 7",
            "w_cos",
            Measure::Cosine,
        ),
        (
            "select id from t where a > 3 order by v <-> '[1,2]' limit $1",
            "v_l2",
            Measure::L2,
        ),
        (
            "select id from t order by v <-> $1 limit 5",
            "v_l2",
            Measure::L2,
        ),
        (
            "select id from t order by v <-> (select v from t where id = 1) limit 5",
            "v_l2",
            Measure::L2,
        ),
        (
            "select sum(id) from (select id from t order by v <-> '[1,2]' limit 5) s",
            "v_l2",
            Measure::L2,
        ),
        (
            "select id from (select id, v x from t where a > 1) s order by x <-> '[1,2]' limit 5",
            "v_l2",
            Measure::L2,
        ),
    ] {
        assert_eq!(index(sql), Some((name.into(), measure)), "{sql}");
    }
}

#[test]
fn what_an_index_does_not_give_is_sorted() {
    for sql in [
        // All rows, or the last ones.
        "select id from t order by v <-> '[1,2]'",
        "select id from t order by v <-> '[1,2]' limit 10001",
        "select id from t order by v <-> '[1,2]' desc limit 5",
        "select id from t order by v <-> '[1,2]' nulls first limit 5",
        // Another order.
        "select id from t order by v <-> '[1,2]', id limit 5",
        "select id from t order by (v <-> '[1,2]') + 1 limit 5",
        "select id from t order by inner_product(v, '[1,2]') limit 5",
        "select id from t order by v <+> '[1,2]' limit 5",
        // No such index.
        "select id from t order by v <=> '[1,2]' limit 5",
        "select id from t order by u <-> '[1,2]' limit 5",
        // Not one value.
        "select id from t order by v <-> w limit 5",
        "select id from t order by v <-> v limit 5",
        // Volatile calls are made for every row.
        "select id from t where random() < 2 order by v <-> '[1,2]' limit 5",
        // Not a table's rows.
        "select t.id from t join t s on s.a = t.a order by t.v <-> '[1,2]' limit 5",
        "select v from t group by v order by v <-> '[1,2]' limit 5",
    ] {
        assert_eq!(index(sql), None, "{sql}");
    }
}

/// A row by its key needs no other index; what an index finds by some conditions may be few rows.
#[test]
fn another_way_to_the_rows_is_kept() {
    let path = |cond: &str| {
        let sql = format!("select id from t where {cond} order by v <-> '[1,2]' limit 5");
        by(&sql, &PlanSettings::default()).map(|(_, _, path)| path)
    };
    assert_eq!(path("id = 5"), None);
    assert_eq!(path("id = 5 and a > 3"), None);
    assert_eq!(path("a = 3"), Some(None));
    for cond in ["b = 3", "c = 3 and a = 4", "id > 3", "b between 1 and 3"] {
        let p = path(cond).expect("by index");
        assert!(matches!(p, Some(P::IndexScan { .. })), "{cond}: {p:?}");
    }
    let p = path("b in (1, 2)").expect("by index");
    assert!(matches!(p, Some(P::IndexProbe { .. })), "{p:?}");
}

#[test]
fn index_scans_can_be_turned_off() {
    let sql = "select id from t order by v <-> '[1,2]' limit 5";
    for (indexscan, seqscan, uses) in [
        (false, true, false),
        (false, false, true),
        (true, false, true),
    ] {
        let settings = PlanSettings {
            indexscan,
            seqscan,
            ..PlanSettings::default()
        };
        assert_eq!(by(sql, &settings).is_some(), uses);
    }
}

/// Values that a plan for any parameters takes out of its expressions go before those it had.
#[test]
fn the_vector_of_a_generic_plan_is_that_of_its_subquery() {
    let sql = "select id + length($1 || $2) from t where a > 1
        order by v <-> (select v from t where id = 1) limit 5";
    let b = bound(sql);
    let plan = super::plan_generic(b, &PlanSettings::default()).expect("plans");
    let init = &plan.query.init;
    assert!(init.len() > 1, "{init:?}");
    let mut p = &plan.query.root;
    let at = loop {
        if let P::Nearest { query, .. } = p {
            break match query {
                X::InitRef { index, .. } => *index,
                q => panic!("{q:?}"),
            };
        }
        p = p.children()[0];
    };
    assert!(matches!(init[at], InitValue::Subquery(_)), "{at}: {init:?}");
}
