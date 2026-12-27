//! Which conditions a search asks of the columns that its index has beside.

use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Beside, PhysicalPlan as P};

use super::PlanSettings;
use crate::catalog::{Catalog, TableDef};
use crate::search::{Holds, Method, Metric, Options, SearchIndex};

/// What the search of `sql` over a table with a `gin`, an `hnsw` and a `bm25` index asks of the columns they
/// have beside, as conditions on the table, and how many parts are left to test of a row that is found
/// exactly.
fn asked(sql: &str) -> (Vec<String>, usize) {
    asked_with(sql, &[])
}

/// So with a second `gin` and a second `hnsw` index that have `more` beside, if that is something.
fn asked_with(sql: &str, more: &[usize]) -> (Vec<String>, usize) {
    let (plan, generic, table) = planned(sql, more);
    let of = |root: &P| {
        root.schema().expect("typed");
        let mut p = root;
        loop {
            let left = |p: &P| {
                let mut p = p;
                while let Some(&below) = p.children().first() {
                    p = below;
                }
                match p {
                    P::SeqScan { filter, .. } => match filter {
                        None => 0,
                        Some(X::And(all)) => all.len(),
                        Some(_) => 1,
                    },
                    _ => 99,
                }
            };
            match p {
                P::Nearest {
                    input,
                    index,
                    beside,
                    ..
                } => {
                    assert!(beside.iter().all(|b| index.included.contains(&b.column)));
                    return (beside.clone(), left(input));
                }
                P::Matching {
                    input, any, exact, ..
                } => {
                    for m in any {
                        let has = |b: &Beside| m.index.included.contains(&b.column);
                        assert!(m.beside.iter().all(has), "{sql}: {m:?}");
                    }
                    let beside = any.iter().flat_map(|m| m.beside.clone()).collect();
                    return (beside, left(exact.as_ref().unwrap_or(input)));
                }
                _ => {
                    p = p
                        .children()
                        .first()
                        .unwrap_or_else(|| panic!("{sql}: {root:?}"))
                }
            }
        }
    };
    let (beside, left) = of(&plan);
    assert_eq!(of(&generic).0.len(), beside.len(), "{sql}");
    let name = |b: &Beside| {
        let test = format!("{:?}", b.test)
            .split('(')
            .next()
            .unwrap()
            .to_string();
        format!("{} {test}", table.columns[b.column].name)
    };
    (beside.iter().map(name).collect(), left)
}

/// The plan of `sql` over these indexes, the one for any parameters, and the table.
fn planned(sql: &str, more: &[usize]) -> (P, P, TableDef) {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, w tsvector, v vector(2), body text, n int4, flag bool, tag varchar, name name, sum numeric, x float8, other int4)",
    )
    .expect("ddl");
    let mut t = Arc::unwrap_or_clone(c.table("public", "t").expect("made"));
    let index = |(id, method, holds, key): (u32, Method, Holds, usize)| SearchIndex {
        id,
        name: method.name().into(),
        method,
        holds,
        columns: [key].into_iter().chain(4..10).collect(),
        options: Options::default(),
        moved: 0,
    };
    t.searches = [
        (100, Method::Gin, Holds::Lexemes(None), 1),
        (101, Method::Hnsw, Holds::Vector(Metric::L2), 2),
        (102, Method::Bm25, Holds::Ranked(3748), 3),
    ]
    .map(index)
    .into();
    if !more.is_empty() {
        for (id, method, holds, key) in [
            (103, Method::Gin, Holds::Lexemes(None), 1),
            (104, Method::Hnsw, Holds::Vector(Metric::L2), 2),
        ] {
            let mut index = index((id, method, holds, key));
            index.columns = [key].iter().chain(more).copied().collect();
            t.searches.push(index);
        }
    }
    let table = t.clone();
    c.put(t);
    let bound = |c| crate::bind_sql(c, &crate::Settings::default(), sql, &[]).expect("binds");
    let settings = PlanSettings::default();
    let plan = super::plan_with(&bound(&c), &settings).expect("plans").root;
    let generic = super::plan_generic(bound(&c), &settings).expect("plans");
    (plan, generic.query.root.clone(), table)
}

#[test]
fn an_index_is_asked_what_it_can_tell() {
    for (of, want, left) in [
        ("n = 5", &["n Is"][..], 0),
        ("5 > n and n >= $1", &["n Is", "n Is"], 0),
        ("n between 1 and 3", &["n Is", "n Is"], 0),
        ("n in (1, 2)", &["n Is"], 0),
        ("n = any ($1::int[])", &["n Is"], 0),
        ("(n = 1 or n = 3)", &["n Is"], 0),
        ("n = (select 1)", &["n Is"], 0),
        ("flag", &["flag Is"], 0),
        ("not flag", &["flag Is"], 0),
        ("tag = 'x'", &["tag Is"], 0),
        ("x < 'NaN'", &["x Is"], 0),
        (
            "sum is null and name is not null",
            &["sum IsNull", "name IsNotNull"],
            0,
        ),
        // It has them in no order, or not so that it can compare them.
        ("tag < 'x'", &[], 1),
        ("sum = 1", &[], 1),
        ("name = 'x'", &[], 1),
        ("n <> 1", &[], 1),
        ("n + 1 = 2", &[], 1),
        ("n = other", &[], 1),
        // It does not have it.
        ("other = 1 and n = 1", &["n Is"], 1),
        ("(n = 1 or other = 1)", &[], 1),
    ] {
        let sql = format!("select id from t where w @@ 'cat' and {of}");
        let told: Vec<_> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(asked(&sql), (told, left), "{sql}");
        for by in ["v <-> '[1,2]'", "body <@> to_bm25query('cat', 'bm25')"] {
            let sql = format!("select id from t where {of} order by {by} limit 3");
            let (beside, _) = asked(&sql);
            assert_eq!(beside, want, "{sql}");
        }
    }
}

/// Of several indexes over the same the one that can tell most is asked.
#[test]
fn the_index_that_tells_most_conditions_is_asked() {
    let found = |of: &str| format!("select id from t where w @@ 'cat' and {of}");
    let near = |of: &str| format!("select id from t where {of} order by v <-> '[1,2]' limit 3");
    for (of, want) in [
        ("other = 1", &["other Is"][..]),
        ("n = 1", &["n Is"]),
        ("n = 1 and flag and other = 1", &["n Is", "flag Is"]),
        ("other = 1 and id < 9 and n = 1", &["other Is", "id Is"]),
    ] {
        for sql in [found(of), near(of)] {
            assert_eq!(asked_with(&sql, &[0, 10]).0, want, "{sql}");
        }
    }
    // One that cannot tell what the parts of an `OR` ask is not taken for what else it can.
    let sql = "select id from t where ((w @@ 'a' and n = 1) or (w @@ 'b' and n = 2)) and id < 30";
    let (beside, left) = asked_with(sql, &[0, 5, 6, 7, 8, 9, 10]);
    assert_eq!((beside, left), (vec!["n Is".into(), "n Is".into()], 1));
}

/// Each search of several is asked with what goes with it.
#[test]
fn searches_joined_by_or_are_asked_each_with_its_own() {
    for (of, want, left) in [
        (
            "(w @@ 'a' and n = 1) or (w @@ 'b' and n = 2 and flag)",
            &["n Is", "n Is", "flag Is"][..],
            0,
        ),
        ("(w @@ 'a' or w @@ 'b') and n = 1", &["n Is", "n Is"], 0),
        (
            "((w @@ 'a' and other = 1) or w @@ 'b') and n = 1",
            &["n Is", "n Is"],
            1,
        ),
    ] {
        let sql = format!("select id from t where {of}");
        assert_eq!(
            asked(&sql),
            (want.iter().map(|s| s.to_string()).collect(), left),
            "{sql}"
        );
    }
}

/// Rows that are only counted are so without the key that a scan would give, for which an index is not asked.
#[test]
fn nothing_is_read_of_rows_that_are_counted() {
    for (what, nothing) in [
        ("count(*)", true),
        ("count(*) + 1", true),
        ("count(id)", false),
        ("sum(id) + 1", false),
        ("count(*) filter (where id > 5)", false),
    ] {
        let sql = format!("select {what} from t where w @@ 'cat' limit 1");
        let (plan, ..) = planned(&sql, &[]);
        let mut p = &plan;
        let exact = loop {
            match p {
                P::Matching { exact, .. } => break exact.as_ref().unwrap(),
                _ => p = p.children()[0],
            }
        };
        let P::SeqScan { projection, .. } = super::nearest::leaf(exact) else {
            panic!("{sql}: {exact:?}");
        };
        assert_eq!(projection.is_empty(), nothing, "{sql}");
    }
}

/// What a plan for any parameters computes first, here how many rows at most, goes before its subqueries: a
/// search asks for their values all the same.
#[test]
fn what_a_generic_plan_asks_is_what_its_subqueries_give() {
    let sql = "select id from t where w @@ (select 'cat'::tsquery) and n = (select 5) limit 9";
    let (plan, generic, _) = planned(sql, &[]);
    let asked = |mut p: &P| {
        while !matches!(p, P::Matching { .. }) {
            p = p.children()[0];
        }
        let place = |e: &&X| match e {
            X::InitRef { index, .. } => *index,
            e => panic!("{e:?}"),
        };
        p.exprs().iter().map(place).collect::<Vec<_>>()
    };
    let (own, after) = (asked(&plan), asked(&generic));
    assert_eq!((own.len(), own[0] == own[1]), (2, false));
    let moved = after[0] - own[0];
    assert!(moved > 0 && after[1] - own[1] == moved, "{own:?} {after:?}");
}
