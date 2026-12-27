//! Which conditions on the words of a text use a search index, which one, and what beside.

use std::sync::Arc;

use pscale_exec::plan::{Match, PhysicalPlan as P};

use super::PlanSettings;
use crate::catalog::Catalog;
use crate::search::{Holds, Method, Options, SearchIndex};
use crate::types::Oid;

const ENGLISH: &str = "english";

/// The number of a configuration, by which an index has a text.
fn number(name: &str) -> Oid {
    let config = crate::search::configuration(name).unwrap();
    pscale_exec::scalar::search::config_oid(config)
}

/// `sql` over a table with some search indexes.
fn bound(sql: &str) -> crate::Bound {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, v tsvector, body text, short varchar(9), j jsonb, a int4, b int4);
         create table u (id int4 primary key, q tsquery);
         create index t_a on t (a); create unique index t_b on t (b)",
    )
    .expect("ddl");
    let mut t = Arc::unwrap_or_clone(c.table("public", "t").expect("made"));
    let index = |(id, name, config, column): (u32, &str, Option<&str>, usize)| SearchIndex {
        id,
        name: name.into(),
        method: Method::Gin,
        holds: Holds::Lexemes(config.map(number)),
        columns: vec![column],
        options: Options::default(),
        moved: 0,
    };
    t.searches = [
        (103, "v_later", None, 1),
        (100, "v", None, 1),
        (101, "body", Some(ENGLISH), 2),
        (102, "body_simple", Some("simple"), 2),
        (104, "short", Some(ENGLISH), 3),
        (105, "j", Some(ENGLISH), 4),
    ]
    .map(index)
    .into();
    c.put(t);
    crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds")
}

/// The nodes `Matching` of a plan.
fn all_in(p: &P, out: &mut Vec<P>) {
    if matches!(p, P::Matching { .. }) {
        return out.push(p.clone());
    }
    for c in p.children() {
        all_in(c, out);
    }
}

/// The nodes `Matching` of `sql`, whether planned with its literals or without.
fn nodes(sql: &str) -> Vec<P> {
    let settings = PlanSettings::default();
    let of = |root: &P| {
        root.schema().expect("typed");
        let mut out = Vec::new();
        all_in(root, &mut out);
        out
    };
    let plan = super::plan_with(&bound(sql), &settings).expect("plans");
    let generic = super::plan_generic(bound(sql), &settings).expect("plans");
    let (own, shared) = (of(&plan.root), of(&generic.query.root));
    assert_eq!(own.len(), shared.len(), "{sql}");
    own
}

/// The indexes that `sql` asks, each with the number of queries.
fn asks(sql: &str) -> Vec<(String, usize)> {
    let ask = |m: &Match| (m.index.name.clone(), m.queries.len());
    let of = |p: &P| match p {
        P::Matching { any, .. } => any.iter().map(ask).collect(),
        _ => Vec::new(),
    };
    nodes(sql).iter().flat_map(of).collect()
}

#[test]
fn a_condition_on_words_asks_the_index_that_has_them() {
    for (of, asked) in [
        ("v @@ 'cat'", &[("v", 1)][..]),
        ("'cat' @@ v", &[("v", 1)]),
        ("v @@@ 'cat'", &[("v", 1)]),
        ("v @@ to_tsquery('english', 'cats')", &[("v", 1)]),
        ("v @@ to_tsquery('cats')", &[("v", 1)]),
        ("v @@ $1", &[("v", 1)]),
        ("v @@ (select q from u limit 1)", &[("v", 1)]),
        ("to_tsvector('english', body) @@ 'cat'", &[("body", 1)]),
        (
            "to_tsvector('pg_catalog.English', body) @@ 'cat'",
            &[("body", 1)],
        ),
        (
            "to_tsvector('english'::regconfig, body) @@ 'cat'",
            &[("body", 1)],
        ),
        (
            "to_tsvector('simple', body) @@ 'cat'",
            &[("body_simple", 1)],
        ),
        ("to_tsvector('english', short) @@ 'cat'", &[("short", 1)]),
        (
            "to_tsvector('english', short::text) @@ 'cat'",
            &[("short", 1)],
        ),
        ("to_tsvector('english', j) @@ 'cat'", &[("j", 1)]),
        // Together, and one of several ways.
        ("v @@ 'cat' and a > 3 and v @@ 'dog'", &[("v", 2)]),
        (
            "to_tsvector('simple', body) @@ 'cat' and v @@ 'dog'",
            &[("body_simple", 1)],
        ),
        (
            "v @@ 'cat' or to_tsvector('english', body) @@ 'cat'",
            &[("v", 1), ("body", 1)],
        ),
        (
            "(v @@ 'cat' and a = 3) or (v @@ 'dog' and a > 4)",
            &[("v", 1), ("v", 1)],
        ),
        (
            "(v @@ 'cat' or v @@ 'dog') and to_tsvector('english', j) @@ 'cat'",
            &[("j", 1)],
        ),
        // No index knows the words.
        ("to_tsvector('german', body) @@ 'cat'", &[]),
        ("to_tsvector(body) @@ 'cat'", &[]),
        ("to_tsvector('english', upper(body)) @@ 'cat'", &[]),
        ("to_tsvector('english', body || short) @@ 'cat'", &[]),
        ("strip(v) @@ 'cat'", &[]),
        // The text of a document has more words than its strings.
        ("to_tsvector('english', j::text) @@ 'cat'", &[]),
        ("body @@ 'cat'", &[]),
        ("body @@ 'cat'::tsquery", &[]),
        // Nor which rows count.
        ("v @@ 'cat' or a = 3", &[]),
        ("not v @@ 'cat'", &[]),
        ("v @@ 'cat' is null", &[]),
        ("v @@ (body || 'cat')::tsquery", &[]),
        ("v @@ 'cat' and random() < 0.5", &[]),
        ("v @@ (random()::text)::tsquery", &[]),
    ] {
        let sql = format!("select id from t where {of}");
        let bound = |sql: &str| asks(sql);
        let asked: Vec<_> = asked.iter().map(|(i, n)| (i.to_string(), *n)).collect();
        assert_eq!(bound(&sql), asked, "{sql}");
    }
}

/// Whether there is another path, and one that is tried first.
fn beside(sql: &str) -> Vec<(bool, bool)> {
    let of = |p: &P| match p {
        P::Matching { path, bounded, .. } => (path.is_some(), *bounded),
        _ => unreachable!(),
    };
    nodes(sql).iter().map(of).collect()
}

#[test]
fn another_way_to_the_rows_is_kept_beside() {
    for (rest, ways) in [
        ("", &[(false, false)][..]),
        ("and a = 3", &[(true, true)]),
        ("and a > 3", &[(true, true)]),
        ("and a in (3, 4)", &[(true, true)]),
        ("and b = 3", &[(true, true)]),
        ("and id in (3, 4)", &[(true, true)]),
        // How many these are, nobody can tell before.
        ("and id > 3", &[(true, false)]),
        ("order by id limit 3", &[(true, false)]),
        ("order by a limit 3", &[(false, false)]),
        ("and a > 3 order by a limit 3", &[(true, true)]),
        ("order by body limit 3", &[(false, false)]),
        // One row is one row.
        ("and id = 3", &[]),
    ] {
        let sql = format!("select id from t where v @@ 'cat' {rest}");
        assert_eq!(beside(&sql), ways, "{sql}");
    }
}

/// Conditions that say no more than what is asked of the indexes are left out for rows found exactly.
#[test]
fn what_an_index_decides_is_not_looked_at_again() {
    fn filter(p: &P) -> Option<&pscale_exec::expr::Expr> {
        match p {
            P::SeqScan { filter, .. } => filter.as_ref(),
            p => filter(p.children()[0]),
        }
    }
    // Of the parts of the filter how many are left, or none at all.
    for (of, left) in [
        ("v @@ 'cat'", Some(0)),
        ("v @@ 'cat' and v @@ 'dog'", Some(0)),
        ("v @@ 'cat' and a > 3 and v @@ 'dog'", Some(1)),
        ("a > 3 and v @@ 'dog' and body < 'x'", Some(2)),
        (
            "v @@ 'cat' or to_tsvector('english', body) @@ 'cat'",
            Some(0),
        ),
        ("(v @@ 'cat' or v @@ 'dog') and a > 3", Some(1)),
        ("v @@ 'cat' and to_tsvector('english', j) @@ 'cat'", Some(1)),
        ("(v @@ 'cat' and v @@ 'dog') or v @@ 'fox'", Some(0)),
        ("(v @@ 'cat' and a = 3) or v @@ 'dog'", None),
        ("(v @@ 'cat' or (v @@ 'dog' and a = 3)) and a > 1", None),
    ] {
        let sql = format!("select id from t where {of}");
        let [P::Matching { input, exact, .. }] = &nodes(&sql)[..] else {
            panic!("{sql}");
        };
        let parts = |p: &P| match filter(p) {
            None => 0,
            Some(pscale_exec::expr::Expr::And(all)) => all.len(),
            Some(_) => 1,
        };
        assert_eq!(exact.as_ref().map(|p| parts(p)), left, "{sql}");
        assert!(parts(input) > left.unwrap_or(0), "{sql}");
        let words = |p: &P| filter(p).map(|f| format!("{f:?}").matches("Tsquery").count());
        if let (Some(p), Some(0)) = (exact, left) {
            assert_eq!(words(p), None, "{sql}");
        }
    }
}

/// What the rows of one table become is made of those found.
#[test]
fn the_node_is_above_all_that_reads_only_that_table() {
    let whole = |sql: &str| {
        let root = super::plan_with(&bound(sql), &PlanSettings::default());
        matches!(root.expect("plans").root, P::Matching { .. })
    };
    for sql in [
        "select count(*) from t where v @@ 'cat'",
        "select a, max(id) from t where v @@ 'cat' group by a order by 2 limit 5",
        "select ts_rank(v, 'cat') r from t where v @@ 'cat' order by r desc limit 10",
        "select id, unnest(tsvector_to_array(v)) from t where v @@ 'cat'",
        "select distinct a from t where v @@ 'cat'",
    ] {
        assert!(whole(sql), "{sql}");
    }
    for (sql, indexes) in [
        ("select random() from t where v @@ 'cat'", 1),
        ("select 1 from t join u on t.id = u.id where v @@ 'cat'", 1),
        (
            "select 1 from t x join t y on x.a = y.a where x.v @@ 'cat' and y.v @@ 'dog'",
            2,
        ),
        (
            "select 1 from t where v @@ 'cat' union all select 1 from t where v @@ 'dog'",
            2,
        ),
        ("delete from t where v @@ 'cat'", 1),
        ("update t set a = 1 where v @@ 'cat' returning id", 1),
        ("insert into u select id from t where v @@ 'cat'", 1),
        ("select exists (select from t where v @@ 'cat')", 0),
    ] {
        assert!(!whole(sql), "{sql}");
        assert_eq!(nodes(sql).len(), indexes, "{sql}");
    }
}

/// A join that finds a table's rows by their keys does so whatever the table is searched for beside.
#[test]
fn a_join_by_key_reads_by_key_all_the_same() {
    fn keyed(p: &P) -> usize {
        let below: usize = p.children().into_iter().map(keyed).sum();
        below + usize::from(matches!(p, P::Keyed { .. }))
    }
    for (sql, by_key) in [
        ("select 1 from u join t on t.id = u.id where v @@ 'cat'", 1),
        ("select 1 from u join t on t.a = u.id where v @@ 'cat'", 1),
        (
            "select 1 from u left join t on t.b = u.id and v @@ 'cat'",
            1,
        ),
        (
            "select 1 from u join t on length(v) = u.id where v @@ 'cat'",
            0,
        ),
    ] {
        let found = nodes(sql);
        let [P::Matching { input, .. }] = &found[..] else {
            panic!("{sql}");
        };
        assert_eq!(keyed(input), by_key, "{sql}");
    }
}

/// The table written is read by a join by key, among rows with a word.
#[test]
fn a_write_finds_its_table_below_both() {
    for sql in [
        "delete from t where v @@ 'cat' and id in (select id from u)",
        "delete from t where v @@ 'cat' and exists (select from u where u.id = t.id)",
        "update t set b = 1 where v @@ 'cat' and id in (select id from u)",
        "update t set b = 1 where v @@ 'cat' and a in (select id from u) returning id",
    ] {
        for seqscan in [true, false] {
            let settings = PlanSettings {
                seqscan,
                ..PlanSettings::default()
            };
            let plan = super::plan_generic(bound(sql), &settings);
            assert!(plan.is_ok(), "{sql}: {:?}", plan.err());
        }
    }
}

#[test]
fn without_index_scans_there_is_none() {
    let settings = PlanSettings {
        indexscan: false,
        ..PlanSettings::default()
    };
    let sql = "select id from t where v @@ 'cat'";
    let plan = super::plan_with(&bound(sql), &settings).expect("plans");
    let mut found = Vec::new();
    all_in(&plan.root, &mut found);
    assert_eq!(found, []);
}
