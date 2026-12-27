//! Which pieces of a plan run where the rows are.

use std::sync::Arc;

use pscale_exec::divide::Share;
use pscale_exec::plan::{PhysicalPlan as P, Query};

use super::{PlanSettings, plan_with};
use crate::catalog::{Catalog, MemCatalog, TableDef};
use crate::{Division, Place, Settings, bind_sql};

/// Tables of a database that is spread over the groups 1, where the session is, 2 and 3: `a` and `b` divided
/// alike by `k`, `two` by `k` and `v`, `other` and `moved` by `k` in other shares and into other groups, `wide` by a
/// `bigint`, `r` with copies, `g` and `g2` in group 2, `g3` in group 3 and `h` at hand.
fn catalog() -> MemCatalog {
    let mut c = MemCatalog::new();
    let mut id = 100;
    let mut add = |name: &str, kind: &str, by: Option<(&[usize], u32, &[u64])>, place| {
        let sql = format!(
            "CREATE TABLE {name} (k {kind}, v int, s text, n numeric, f float8, i int, PRIMARY KEY (k, v))"
        );
        c.apply_ddl(&sql).unwrap();
        let t = TableDef::clone(&c.table("public", name).unwrap());
        id += 10;
        let divided = by.map(|(columns, modulus, groups)| {
            let parts =
                (0..modulus).map(|remainder| (Share { modulus, remainder }, id + 1 + remainder));
            let of = Division::new(columns.to_vec(), parts.collect());
            Arc::new(of.in_groups(|p| groups[(p - id - 1) as usize]))
        });
        c.put(TableDef {
            divided,
            place,
            ..t
        });
    };
    let home = Place::Home;
    add("a", "int", Some((&[0], 4, &[1, 2, 3, 1])), home);
    add("b", "int", Some((&[0], 4, &[1, 2, 3, 1])), home);
    add("two", "int", Some((&[0, 1], 4, &[1, 2, 3, 1])), home);
    add("two2", "int", Some((&[0, 1], 4, &[1, 2, 3, 1])), home);
    add("other", "int", Some((&[0], 3, &[1, 2, 3])), home);
    add("moved", "int", Some((&[0], 4, &[1, 2, 3, 3])), home);
    add("wide", "bigint", Some((&[0], 4, &[1, 2, 3, 1])), home);
    add("r", "int", None, Place::Everywhere);
    add("g", "int", None, Place::Group(2));
    add("g2", "int", None, Place::Group(2));
    add("g3", "int", None, Place::Group(3));
    add("h", "int", None, home);
    c
}

fn planned(sql: &str, fragments: bool) -> Query {
    let c = catalog();
    let bound =
        bind_sql(&c, &Settings::default(), sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let settings = PlanSettings {
        fragments,
        ..PlanSettings::default()
    };
    plan_with(&bound, &settings).unwrap()
}

/// The nodes of a plan, without its projections and filters.
fn shape(p: &P) -> String {
    let below: Vec<String> = p.children().into_iter().map(shape).collect();
    let below = below.join(", ");
    let name = match p {
        P::Project { .. } | P::Filter { .. } | P::Keyed { .. } => return below,
        P::SeqScan { table, .. }
        | P::IndexScan { table, .. }
        | P::IndexProbe { table, .. }
        | P::PkGet { table, .. } => {
            return table.name.clone();
        }
        P::Gather { .. } => "Gather",
        P::HashAggregate { .. } => "Agg",
        P::Sort { .. } => "Sort",
        P::Limit { .. } => "Limit",
        P::HashJoin { .. } => "Hash",
        P::NestedLoopJoin { .. } => "Loop",
        P::Window { .. } => "Window",
        P::Append { .. } => "Append",
        P::Insert { .. } => "Insert",
        P::Update { .. } => "Update",
        P::First { .. } => "First",
        P::Values { .. } => "Values",
        P::LockRows { .. } => "Lock",
        P::Common { .. } => "Common",
        P::Expand { .. } => "Expand",
        _ => "?",
    };
    format!("{name}({below})")
}

fn shape_of(sql: &str) -> String {
    let q = planned(sql, true);
    let init = q.init.iter().flat_map(|v| v.plans());
    let all: Vec<String> = init.chain([&q.root]).map(shape).collect();
    q.root.schema().expect("typed");
    all.join("; ")
}

/// Each query with the shape of its plan.
fn check(all: &[(&str, &str)]) {
    let got: Vec<_> = all.iter().map(|(sql, _)| (*sql, shape_of(sql))).collect();
    let wrong: Vec<_> = got.iter().zip(all).filter(|(g, w)| g.1 != w.1).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    for (sql, _) in all {
        assert!(!shape(&planned(sql, false).root).contains("Gather"));
    }
}

#[test]
fn a_full_join_runs_apart_if_nothing_is_missed_twice() {
    check(&[
        (
            "SELECT a.s, b.s FROM a FULL JOIN b USING (k)",
            "Gather(Hash(a, b))",
        ),
        (
            "SELECT * FROM g FULL JOIN g2 USING (v)",
            "Gather(Hash(g, g2))",
        ),
        // Each group would have the rows of `r` that match nothing there.
        (
            "SELECT * FROM a FULL JOIN r ON a.k = r.k",
            "Hash(Gather(a), r)",
        ),
        (
            "SELECT * FROM r FULL JOIN g ON r.k = g.k",
            "Hash(r, Gather(g))",
        ),
        // Rows of every group have no `a.k`.
        (
            "SELECT a.k, count(*) FROM a FULL JOIN b ON a.k = b.k GROUP BY a.k",
            "Agg(Gather(Agg(Hash(a, b))))",
        ),
        // But for those that the next join asks for.
        (
            "SELECT * FROM (a FULL JOIN b ON a.k = b.k) JOIN a c ON c.k = a.k",
            "Gather(Hash(Hash(a, b), a))",
        ),
    ]);
}

#[test]
fn what_no_other_group_matters_to_runs_apart() {
    check(&[
        ("SELECT s FROM a WHERE v > 1", "Gather(a)"),
        ("SELECT s FROM g WHERE v > 1", "Gather(g)"),
        ("SELECT s FROM h WHERE v > 1", "h"),
        ("SELECT s FROM r WHERE v > 1", "r"),
        (
            "SELECT a.s, b.s FROM a JOIN b USING (k)",
            "Gather(Hash(a, b))",
        ),
        (
            "SELECT a.s FROM a LEFT JOIN b ON a.k = b.k AND a.v < b.v",
            "Gather(Hash(a, b))",
        ),
        (
            "SELECT s FROM a WHERE EXISTS (SELECT FROM b WHERE b.k = a.k)",
            "Gather(Hash(a, b))",
        ),
        (
            "SELECT s FROM a WHERE NOT EXISTS (SELECT FROM b WHERE b.k = a.k)",
            "Gather(Hash(a, b))",
        ),
        ("SELECT * FROM g JOIN g2 USING (v)", "Gather(Hash(g, g2))"),
        (
            "SELECT * FROM two JOIN two2 USING (k, v)",
            "Gather(Hash(two, two2))",
        ),
        (
            "SELECT k, count(DISTINCT s) FROM a GROUP BY k",
            "Gather(Agg(a))",
        ),
        (
            "SELECT k, v, array_agg(s) FROM a GROUP BY v, k",
            "Gather(Agg(a))",
        ),
        (
            "SELECT x.k, b.v FROM (SELECT k, avg(f) AS m FROM a GROUP BY k) x JOIN b ON b.k = x.k",
            "Gather(Hash(b, Agg(a)))",
        ),
    ]);
}

#[test]
fn tables_with_copies_are_joined_to_anywhere() {
    check(&[
        ("SELECT * FROM a JOIN r ON r.k = a.v", "Gather(Hash(a, r))"),
        (
            "SELECT * FROM a LEFT JOIN r ON r.k = a.v",
            "Gather(Hash(a, r))",
        ),
        (
            "SELECT * FROM a WHERE v NOT IN (SELECT i FROM r)",
            "Gather(Hash(a, r))",
        ),
        ("SELECT * FROM a, r WHERE a.v < r.v", "Gather(Loop(a, r))"),
        // Each group would have those of `r` that match nothing.
        (
            "SELECT * FROM r LEFT JOIN a ON r.k = a.v",
            "Hash(r, Gather(a))",
        ),
        (
            "SELECT * FROM r WHERE NOT EXISTS (SELECT FROM a WHERE r.k = a.v)",
            "Hash(r, Gather(a))",
        ),
    ]);
}

#[test]
fn what_needs_rows_of_two_groups_runs_here() {
    // A side that an index may find by the keys of the other is read as the join asks for it.
    check(&[
        ("SELECT * FROM a JOIN b ON a.k = b.i", "Hash(a, Gather(b))"),
        (
            "SELECT * FROM a JOIN b ON a.v = b.v AND a.i = b.i",
            "Hash(Gather(a), Gather(b))",
        ),
        ("SELECT * FROM a JOIN other USING (k)", "Hash(a, other)"),
        ("SELECT * FROM a JOIN moved USING (k)", "Hash(a, moved)"),
        ("SELECT * FROM two JOIN two2 USING (k)", "Hash(two, two2)"),
        (
            "SELECT * FROM g JOIN g3 USING (i)",
            "Hash(Gather(g), Gather(g3))",
        ),
        ("SELECT * FROM g JOIN h USING (i)", "Hash(Gather(g), h)"),
        (
            "SELECT * FROM a WHERE k NOT IN (SELECT i FROM b)",
            "Hash(Gather(a), Gather(b))",
        ),
    ]);
    // Of a pair with nothing on the right the key is that of the left alone.
    let sql = "SELECT * FROM (SELECT b.k FROM a LEFT JOIN b USING (k)) x JOIN b c ON c.k = x.k";
    let got = shape_of(sql);
    assert!(!got.starts_with("Gather(Hash(Hash"), "{got}");
}

#[test]
fn aggregates_that_add_up_exactly_are_made_in_two_steps() {
    check(&[
        (
            "SELECT count(*), sum(v), avg(n), min(s), bool_or(v > 3) FROM a",
            "Agg(Gather(Agg(a)))",
        ),
        (
            "SELECT v, count(s) FILTER (WHERE i > 1) FROM a GROUP BY v HAVING count(*) > 1",
            "Agg(Gather(Agg(a)))",
        ),
        ("SELECT DISTINCT v FROM a", "Agg(Gather(Agg(a)))"),
        (
            "SELECT v, max(DISTINCT a.s) FROM a JOIN b USING (k, v) GROUP BY v",
            "Agg(Gather(Agg(Hash(a, b))))",
        ),
        ("SELECT sum(f) FROM a", "Agg(Gather(a))"),
        ("SELECT count(DISTINCT s) FROM a", "Agg(Gather(a))"),
        (
            "SELECT string_agg(s, ',' ORDER BY v) FROM a",
            "Agg(Gather(a))",
        ),
        ("SELECT stddev(v) FROM a", "Agg(Gather(a))"),
        // All rows are of one group.
        ("SELECT sum(f), count(DISTINCT s) FROM g", "Gather(Agg(g))"),
        ("SELECT count(*) FROM h", "Agg(h)"),
    ]);
}

#[test]
fn the_first_rows_are_among_the_first_of_each_group() {
    check(&[
        (
            "SELECT s FROM a ORDER BY i LIMIT 5",
            "Limit(Sort(Gather(Limit(Sort(a)))))",
        ),
        ("SELECT s FROM a LIMIT 5", "Limit(Gather(Limit(a)))"),
        (
            "SELECT s FROM a ORDER BY i LIMIT 5 OFFSET 2",
            "Limit(Sort(Gather(a)))",
        ),
        ("SELECT s FROM a ORDER BY i", "Sort(Gather(a))"),
        (
            "SELECT a.s FROM a JOIN b USING (k) ORDER BY b.s LIMIT 1",
            "Limit(Sort(Gather(Limit(Sort(Hash(a, b))))))",
        ),
        (
            "SELECT v, count(*) FROM a GROUP BY v ORDER BY 2 LIMIT 3",
            "Limit(Sort(Agg(Gather(Agg(a)))))",
        ),
        // The index has them in order.
        ("SELECT s FROM a ORDER BY k, v LIMIT 5", "Limit(a)"),
        ("SELECT s FROM h ORDER BY i LIMIT 5", "Limit(Sort(h))"),
    ]);
}

#[test]
fn some_rows_of_one_partition_are_looked_up_from_here() {
    check(&[
        ("SELECT s FROM a WHERE k = 1 AND v = 2", "a"),
        ("SELECT s FROM a WHERE k = 1", "a"),
        ("SELECT s FROM g WHERE k = 1", "g"),
        ("SELECT s FROM a WHERE k BETWEEN 1 AND 2", "Gather(a)"),
        ("SELECT s FROM a WHERE k IN (1, 2)", "Gather(a)"),
        (
            "SELECT a.s FROM a JOIN b USING (k) WHERE a.k = 1",
            "Gather(Hash(a, b))",
        ),
        ("SELECT count(*) FROM a WHERE k = 1", "Agg(Gather(Agg(a)))"),
    ]);
}

#[test]
fn other_parts_of_a_statement_have_their_own() {
    check(&[
        (
            "SELECT (SELECT max(v) FROM a) FROM h",
            "Agg(Gather(Agg(a))); h",
        ),
        ("INSERT INTO h SELECT * FROM a", "Insert(Gather(a))"),
        (
            "SELECT i FROM a UNION ALL SELECT i FROM h",
            "Append(Gather(a), h)",
        ),
        (
            "SELECT s, row_number() OVER (ORDER BY i) FROM a",
            "Window(Sort(Gather(a)))",
        ),
        // They read rows to lock or change them, or for each row anew.
        ("SELECT * FROM a FOR UPDATE", "Lock(a, Common())"),
        ("UPDATE a SET s = 'x' WHERE i = 1", "Update(a)"),
        (
            "SELECT (SELECT max(v) FROM a WHERE a.i < h.i) FROM h",
            "Agg(a); h",
        ),
        ("SELECT * FROM h, a WHERE h.i < a.i", "Loop(h, a)"),
        ("SELECT random() FROM a", "Gather(a)"),
        // A subquery that does something waits for a row to ask, and so do those after it.
        (
            "SELECT s FROM a WHERE i = (SELECT max(v) FROM h)",
            "Agg(h); Gather(a)",
        ),
        (
            "SELECT s FROM a WHERE i = (SELECT floor(random())::int)",
            "Values(); a",
        ),
        (
            "SELECT s FROM a WHERE i = (SELECT v FROM h WHERE k = 1 LIMIT 1 FOR UPDATE)",
            "Limit(Lock(h, Common())); a",
        ),
        ("SELECT s FROM a WHERE random() < 2", "a"),
    ]);
}

/// Those who run a piece elsewhere tell no counts, so nothing is learned from the rest.
#[test]
fn a_plan_with_pieces_elsewhere_learns_nothing() {
    let c = catalog();
    let learns = |sql: &str, fragments: bool| {
        let mut bound = bind_sql(&c, &Settings::default(), sql, &[]).unwrap();
        bound.history = Some(Arc::default());
        let settings = PlanSettings {
            fragments,
            ..PlanSettings::default()
        };
        let plan = super::plan_generic(bound, &settings).unwrap();
        assert_eq!(plan.learn.is_some(), plan.query.counts(), "{sql}");
        plan.learn.is_some()
    };
    let join = "select * from a, b where a.k = b.k and a.v < 3";
    assert!(learns(join, false) && !learns(join, true));
    // Also if it is a subquery's.
    let sub = "select * from h, h as i where h.k = i.k and h.v < (select max(v) from a)";
    assert!(learns(sub, false) && !learns(sub, true));
    assert!(learns(
        "select * from h, h as i where h.k = i.k and h.v < 3",
        true
    ));
}
