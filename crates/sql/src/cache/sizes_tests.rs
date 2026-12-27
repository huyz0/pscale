//! Plans by the sizes that a catalog gives.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::tests::{env, key};
use super::*;
use crate::MemCatalog;
use crate::catalog::TableDef;

/// `x`, `y` and `z` with the rows that a test says, and how often it was asked for some.
struct Sized {
    of: MemCatalog,
    rows: RefCell<BTreeMap<String, f64>>,
    asked: Cell<usize>,
}

impl Sized {
    fn new(rows: [f64; 3]) -> Sized {
        let mut of = MemCatalog::new();
        for t in ["x", "y", "z"] {
            let sql = format!("create table {t} ({t}_a int4 primary key, {t}_b int4)");
            of.apply_ddl(&sql).unwrap();
        }
        let s = Sized {
            of,
            rows: RefCell::default(),
            asked: Cell::new(0),
        };
        s.now(rows);
        s
    }

    fn now(&self, rows: [f64; 3]) {
        let names = ["x", "y", "z"].map(str::to_owned);
        *self.rows.borrow_mut() = names.into_iter().zip(rows).collect();
    }

    fn unknown(&self) {
        self.rows.borrow_mut().clear();
    }
}

impl Catalog for Sized {
    fn version(&self) -> u64 {
        self.of.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.of.table(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<crate::catalog::Constraint> {
        self.of.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.of.schema_exists(schema)
    }

    fn rows(&self, table: &TableDef) -> Option<f64> {
        self.asked.set(self.asked.get() + 1);
        self.rows.borrow().get(&table.name).copied()
    }
}

/// The tables in the order that `plan` has them in: the hash table is of the second.
fn order(plan: &impl std::fmt::Debug) -> String {
    let text = format!("{plan:?}");
    let names = text
        .split("name: \"")
        .skip(1)
        .filter_map(|s| s.split('"').next());
    names.filter(|n| ["x", "y", "z"].contains(n)).collect()
}

fn planned(cache: &mut PlanCache, c: &Sized, sql: &str) -> Arc<Cached> {
    let k = key(&c.of);
    let hit = cache.plan(c, &Settings::default(), &k, sql, &env());
    hit.unwrap().plan
}

const JOIN: &str = "select * from x, y where x_b = y_b";

#[test]
fn the_smaller_table_is_hashed() {
    let mut cache = PlanCache::new(1 << 20);
    let c = Sized::new([1e6, 1e3, 1e5]);
    let mut of = |sql: &str| order(&planned(&mut cache, &c, sql).generic.program);
    assert_eq!(
        [of(JOIN), of("select * from y, x where x_b = y_b")],
        ["xy", "xy"]
    );
    let three = "select * from x, z, y where x_b = z_b and z_a = y_b";
    assert_eq!(of(three), "xzy");
    // So are the joins of subqueries.
    let sub = "select (select count(*) from y, x where x_b = y_b)";
    assert_eq!(of(sub), "xy");
}

#[test]
fn a_join_is_planned_again_when_a_table_has_another_size() {
    let mut cache = PlanCache::new(1 << 20);
    let c = Sized::new([1e6, 1e3, 1e3]);
    let first = planned(&mut cache, &c, JOIN);
    // Not for some more, nor when nothing is known.
    for rows in [3e3, 4e3, 250.0] {
        c.now([1e6, rows, 1.0]);
        assert!(
            Arc::ptr_eq(&first, &planned(&mut cache, &c, JOIN)),
            "{rows}"
        );
    }
    c.unknown();
    assert!(Arc::ptr_eq(&first, &planned(&mut cache, &c, JOIN)));
    c.now([1e6, 1e7, 1.0]);
    let second = planned(&mut cache, &c, JOIN);
    assert_eq!(
        [&first, &second].map(|p| order(&p.generic.program)),
        ["xy", "yx"]
    );
    // It took the place of the first.
    assert!(Arc::ptr_eq(&second, &planned(&mut cache, &c, JOIN)));
    assert_eq!(cache.entries.len(), 1);
    c.now([1e6, 2e6, 1.0]);
    assert!(!Arc::ptr_eq(&second, &planned(&mut cache, &c, JOIN)));
}

#[test]
fn a_plan_made_without_sizes_is_made_again_with_them() {
    let mut cache = PlanCache::new(1 << 20);
    let c = Sized::new([1e3, 1e6, 1e3]);
    c.unknown();
    let first = planned(&mut cache, &c, JOIN);
    assert!(Arc::ptr_eq(&first, &planned(&mut cache, &c, JOIN)));
    c.now([1e3, 1e6, 1e3]);
    assert_eq!(order(&planned(&mut cache, &c, JOIN).generic.program), "yx");
}

#[test]
fn a_prepared_join_is_planned_again_and_shared() {
    let (mut cache, settings) = (PlanCache::new(1 << 20), Settings::default());
    let c = Sized::new([1e6, 1e3, 1e3]);
    let k = key(&c.of);
    let first = Prepared::new(&c, &settings, &k.plan, JOIN, &[], &env()).unwrap();
    cache.keep_prepared(&k, &first);
    assert!(first.stands(&c, &settings));
    c.now([1e3, 1e6, 1e3]);
    assert!(!first.stands(&c, &settings));
    let second = first.replanned(&c, &settings, &env()).unwrap().unwrap();
    assert_eq!(order(second.program().unwrap().0), "yx");
    cache.keep_prepared(&k, &second);
    let found = cache.prepared(&k, JOIN, &[]).unwrap().prepare(&env());
    assert!(found.unwrap().stands(&c, &settings));
    assert_eq!(cache.entries.len(), 1);
    // Planned under other settings than the key says: not kept.
    let mut other = k.clone();
    other.plan.hashjoin = !other.plan.hashjoin;
    cache.keep_prepared(&other, &second);
    assert_eq!(cache.entries.len(), 1);
}

#[test]
fn a_statement_of_one_table_asks_for_no_size() {
    let mut cache = PlanCache::new(1 << 20);
    let c = Sized::new([1e6, 1e3, 1e3]);
    for sql in [
        "select * from x where x_a = 1",
        "update x set x_b = 2 where x_b = 1",
        "insert into x values (1, 2)",
        "delete from x where x_a = 7",
        // The same table twice has one size, asked for as it is planned and as it is found.
        "select * from x where x_b = (select max(x_b) from x)",
    ] {
        planned(&mut cache, &c, sql);
        planned(&mut cache, &c, sql);
        assert_eq!(
            c.asked.get(),
            if sql.contains("max") { 2 } else { 0 },
            "{sql}"
        );
    }
}

/// AC-808: tables of other sizes have other plans, four at most.
#[test]
fn a_statement_has_four_common_plans_for_other_sizes() {
    let sql = "select * from x, y where x_a = y_b and x_b = 3";
    let common = super::CommonRoom::new(4 << 20).set();
    let own = Mutex::new(PlanCache::new(1 << 20));
    let (settings, env) = (Settings::default(), env());
    let plan = |rows: f64| {
        let c = Sized::new([rows, 1e3, 1e3]);
        let key = key(&c.of);
        let plans = (&own, Some(&*common));
        let hit = PlanCache::plan_shared(plans, &c, &settings, &key, sql, &env);
        hit.expect("plans").plan
    };
    let sizes = [1e3, 1e4, 1e5, 1e6];
    let first = sizes.map(plan);
    assert_eq!((common.len(), own.lock().unwrap().len()), (4, 0));
    for (rows, was) in sizes.iter().zip(&first) {
        let near = plan(3.0 * rows);
        assert!(
            Arc::ptr_eq(&near.generic.query, &was.generic.query),
            "{rows}"
        );
    }
    plan(1e9);
    assert_eq!((common.len(), own.lock().unwrap().len()), (4, 1));
    // Once the databases have grown, those that none uses any more make way.
    for _ in 0..2 {
        plan(1e6);
        *own.lock().unwrap() = PlanCache::new(1 << 20);
        plan(1e9);
    }
    assert_eq!((common.len(), own.lock().unwrap().len()), (4, 0));
    let still = plan(1e6);
    assert!(Arc::ptr_eq(&still.generic.query, &first[3].generic.query));
}
