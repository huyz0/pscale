//! Which texts say the same piece of a plan (AC-721).

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::ops::Piece;
use pscale_exec::scalar::eval::Env;

use super::shape::{Key, of_value};
use super::{History, Part};
use crate::bind::Settings;
use crate::catalog::{Constraint, TableDef};
use crate::plan::{PlanSettings, plan_for};
use crate::{Catalog, MemCatalog, bind_simple};

/// `x`, `y` and `z` of a thousand rows each, and what is counted of them.
pub(crate) struct Counting {
    pub of: MemCatalog,
    pub history: Arc<History>,
}

impl Counting {
    pub(crate) fn new() -> Counting {
        let mut of = MemCatalog::new();
        for t in ["x", "y", "z"] {
            let sql = format!("create table {t} ({t}a int4 primary key, {t}b int4, {t}c int4)");
            of.apply_ddl(&sql).unwrap();
        }
        Counting {
            of,
            history: Arc::default(),
        }
    }
}

impl Catalog for Counting {
    fn version(&self) -> u64 {
        self.of.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.of.table(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.of.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.of.schema_exists(schema)
    }

    fn rows(&self, _: &TableDef) -> Option<f64> {
        Some(1_000.0)
    }

    fn history(&self) -> Option<Arc<History>> {
        Some(Arc::clone(&self.history))
    }
}

/// The pieces of the plan of `sql`: what each is found by, under the ids of its tables.
fn pieces(sql: &str) -> BTreeMap<(bool, Vec<u32>), Key> {
    let db = Counting::new();
    let mut bound = bind_simple(&db, &Settings::default(), sql).unwrap();
    bound.measure(&db);
    let env = Env::default();
    let plan = plan_for(bound, &PlanSettings::default(), &env).unwrap();
    let values = plan.values(&env, sql).unwrap();
    let value = |n: u32| values.get(n as usize - 1).map(of_value);
    let key = |p: &Part| {
        let Piece { leaf, .. } = p.piece;
        let tables = p.tables.iter().map(|t| t.0).collect();
        ((leaf, tables), p.key(value))
    };
    let learn = plan.learn.iter();
    learn.flat_map(|l| l.parts()).map(key).collect()
}

/// The keys of the piece of `sql` with the most tables.
fn whole(sql: &str) -> Key {
    let all = pieces(sql);
    let most = all.iter().max_by_key(|((_, tables), _)| tables.len());
    *most.expect("a join").1
}

const JOIN: &str = "select * from x, y where xa = ya and xb = 1 and yb < 2";

#[test]
fn the_same_said_otherwise_is_the_same_piece() {
    let is = pieces(JOIN);
    assert_eq!(is.len(), 3, "two scans and their join: {is:?}");
    for same in [
        "select * from y, x where yb < 2 and xa = ya and xb = 1",
        "select * from x join y on xa = ya and xb = 1 where yb < 2",
        "select count(p.xc) from x p, y q where p.xa = q.ya and p.xb = 1 and q.yb < 2",
        "select xc from y, x where xa = ya and xb = 1 and yb < 2 group by xc order by xc",
    ] {
        assert_eq!(pieces(same), is, "{same}");
    }
}

#[test]
fn another_constant_is_another_piece_of_the_same_kind() {
    let (is, other) = (
        whole(JOIN),
        whole("select * from x, y where xa = ya and xb = 7 and yb < 2"),
    );
    assert_eq!(is.loose, other.loose);
    assert_ne!(is.exact, other.exact);
    assert_ne!(is.exact, is.loose);
    // One constant for the other is not the same.
    let swapped = whole("select * from x, y where xa = ya and xb = 2 and yb < 1");
    assert_eq!(is.loose, swapped.loose);
    assert_ne!(is.exact, swapped.exact);
}

#[test]
fn another_condition_is_another_piece() {
    let mut all = vec![whole(JOIN).loose];
    for other in [
        "select * from x, y where xa = ya and xb = 1",
        "select * from x, y where xa = ya and xb = 1 and yb > 2",
        "select * from x, y where xa = ya and xb = 1 and yc < 2",
        "select * from x, y where xa = yb and xb = 1 and yb < 2",
        "select * from x, z where xa = za and xb = 1 and zb < 2",
        "select * from x, y where xa = ya and xb is null and yb < 2",
        "select * from x, y where xa = ya and xb is not null and yb < 2",
        "select * from x, y where xa = ya and xb in (1, 5) and yb < 2",
        "select * from x, y where xa = ya and (xb = 1 or yb < 2)",
        "select * from x, y, z where xa = ya and xb = 1 and yb < 2 and za = xa",
    ] {
        all.push(whole(other).loose);
    }
    let len = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), len);
}

/// Joins `z` with a relation of its own, by its column `a`.
fn with(relation: &str) -> Vec<(bool, Vec<u32>, Key)> {
    let sql = format!("select * from z, ({relation}) q (a) where za = coalesce(q.a, 0)");
    let all = pieces(&sql).into_iter();
    all.map(|((leaf, tables), key)| (leaf, tables, key))
        .collect()
}

#[test]
fn what_a_relation_does_with_its_rows_is_part_of_it() {
    let all = [
        "select coalesce(xa, ya) from x left join y on xa = ya",
        "select coalesce(xa, ya) from x full join y on xa = ya",
        "select count(xc) from x group by xb",
        "select sum(xc)::int4 from x group by xb",
        "select count(distinct xc) from x group by xb",
        "select count(xc) from x group by xb, xc",
        "select row_number() over (order by xb) from x",
        "select rank() over (order by xb) from x",
        "select sum(xc) over (order by xb rows unbounded preceding) from x",
        "select sum(xc) over (order by xb rows between unbounded preceding and unbounded following) from x",
        "select xb from x order by xa limit 5",
        "select xb from x order by xa offset 5",
        "select xb from x left join (values (1), (2)) v (i) on xb = i",
        "select xb from x left join (values (1), (2), (3)) v (i) on xb = i",
        "select i from x, generate_series(1, xb) i",
        "select i from x, generate_subscripts(array[xb], 1) i",
        "select i from x left join lateral generate_series(1, xb) i on true",
    ];
    let mut kinds = Vec::new();
    for relation in all {
        let of = with(relation);
        assert_eq!(of, with(relation), "the same each time");
        let join = of.iter().find(|p| !p.0);
        let (_, tables, key) = join.unwrap_or_else(|| panic!("{relation}: {of:?}"));
        assert!(tables.len() > 1, "{relation}");
        kinds.push((key.loose, relation));
    }
    kinds.sort_unstable();
    for two in kinds.windows(2) {
        assert_ne!(two[0].0, two[1].0, "{} and {}", two[0].1, two[1].1);
    }
}

#[test]
fn rows_that_are_looked_up_for_each_of_another_relation_are_not_remembered() {
    let own = with("select yb from x, lateral (select yb from y where ya < xa limit 3) l");
    let is_of_z = |p: &(bool, Vec<u32>, Key)| p.0 && p.1.len() == 1;
    assert!(own.iter().all(is_of_z), "{own:?}");
}

#[test]
fn a_table_joined_with_itself_is_told_apart_by_its_conditions() {
    let own = pieces("select * from x p, x q where p.xa = q.xb and p.xc = 1");
    // Under the id of `x` alone the last scan counts: that with a condition or that without.
    let join = own.iter().find(|((leaf, _), _)| !leaf).unwrap();
    assert_eq!(join.0.1.len(), 2);
    let turned = pieces("select * from x p, x q where p.xa = q.xb and q.xc = 1");
    let other = turned.iter().find(|((leaf, _), _)| !leaf).unwrap();
    assert_ne!(join.1, other.1);
}

#[test]
fn what_depends_on_more_than_the_piece_is_not_remembered() {
    let scans = |sql: &str| pieces(sql).into_keys().collect::<Vec<_>>();
    let plain = scans(JOIN);
    let [join, x, y] = &plain[..] else {
        panic!("{plain:?}")
    };
    // The subquery's result is another each time, so `x` and the join have no count; `y` does.
    let sub = "select * from x, y where xa = ya and xb = (select max(zb) from z) and yb < 2";
    assert_eq!(scans(sub), std::slice::from_ref(y));
    // The rows of a `WITH` that is run by itself are not those of a table.
    let with = "with w as materialized (select * from y where yb < 2) \
                select * from x, w where xa = ya and xb = 1";
    assert_eq!(scans(with), std::slice::from_ref(x));
    assert!(!join.0);
}

#[test]
fn a_query_of_one_table_counts_nothing() {
    for sql in [
        "select * from x where xb = 1",
        "select count(*) from x",
        "select 1",
    ] {
        assert!(pieces(sql).is_empty(), "{sql}");
    }
}
