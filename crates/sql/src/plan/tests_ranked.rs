//! What `<@>` becomes: which index it ranks by, and which sorts and conditions that index serves.

use std::sync::Arc;

use pscale_exec::plan::{InitValue, Measure, PhysicalPlan as P, RankRef};

use super::PlanSettings;
use crate::catalog::Catalog;
use crate::error::SqlResult;
use crate::search::{Holds, Method, Options, SearchIndex, configuration};
use crate::types::Oid;

/// The number of a configuration, by which an index has a text.
fn number(name: &str) -> Oid {
    pscale_exec::scalar::search::config_oid(configuration(name).expect("known"))
}

/// `sql` over a table with some search indexes, and one without.
fn bound(sql: &str) -> SqlResult<crate::Bound> {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, body text, short varchar(9), a int4, plain text);
         create table u (id int4 primary key, words text, asked bm25query);
         create unique index t_a on t (a); create index t_body on t (body)",
    )
    .expect("ddl");
    let mut t = Arc::unwrap_or_clone(c.table("public", "t").expect("made"));
    let index = |(id, name, config, column): (u32, &str, &str, usize)| SearchIndex {
        id,
        name: name.into(),
        method: Method::Bm25,
        holds: Holds::Ranked(number(config)),
        columns: vec![column],
        options: Options::default(),
        moved: 0,
    };
    t.searches = [
        (103, "body_later", "english", 1),
        (100, "body", "english", 1),
        (101, "body_simple", "simple", 1),
        (102, "short", "simple", 2),
    ]
    .map(index)
    .into();
    // It has more beside, but ranks by other weights: no text is ranked by it unless it is named.
    t.searches.push(SearchIndex {
        columns: vec![1, 3, 4],
        options: Options::of_text(Method::Bm25, "k1=2,b=0").expect("known"),
        ..index((104, "body_wide", "english", 1))
    });
    c.put(t);
    crate::bind_sql(&c, &crate::Settings::default(), sql, &[])
}

/// What a plan has of ranking.
#[derive(Debug, Default, PartialEq)]
struct Has {
    /// The indexes asked for the best rows.
    best: Vec<String>,
    /// By which texts are ranked, a row for each time that the statistics are read.
    by: Vec<Option<String>>,
}

fn look(p: &P, has: &mut Has) {
    match p {
        P::Nearest {
            index, rest, input, ..
        } => {
            assert_eq!(index.measure, Measure::Bm25);
            assert!(rest.is_some(), "{input:?}");
            has.best.push(index.name.clone());
        }
        P::Ranking { by, .. } => has.by.push(by.index.as_ref().map(|i| i.name.clone())),
        _ => {}
    }
    p.children().into_iter().for_each(|c| look(c, has));
}

/// Planned with its literals and without.
fn has(sql: &str) -> Has {
    let settings = PlanSettings::default();
    let of = |root: &P, init: &[InitValue]| {
        let mut has = Has::default();
        root.schema().expect("typed");
        look(root, &mut has);
        for i in init {
            i.plans().for_each(|p| look(p, &mut has));
        }
        has
    };
    let bound = || bound(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let own = super::plan_with(&bound(), &settings).expect("plans");
    let own = of(&own.root, &own.init);
    let shared = super::plan_generic(bound(), &settings).expect("plans");
    assert_eq!(own, of(&shared.query.root, &shared.query.init), "{sql}");
    own
}

#[test]
fn the_best_rows_come_from_the_index_that_ranks() {
    for (sql, best, by) in [
        (
            "select id from t order by body <@> 'cat' limit 5",
            "body",
            "body",
        ),
        (
            "select id, body <@> 'cat' s from t order by s limit 5 offset 2",
            "body",
            "body",
        ),
        (
            "select id from t order by body <@> $1 limit $2",
            "body",
            "body",
        ),
        (
            "select id from t order by body <@> to_bm25query('cat', 'body_simple') limit 5",
            "body_simple",
            "body_simple",
        ),
        (
            "select id from t order by body <@> 'body_later:cat'::bm25query limit 5",
            "body_later",
            "body_later",
        ),
        (
            "select id from t order by body <@> to_bm25query('cat', 'public.body_simple') limit 5",
            "body_simple",
            "body_simple",
        ),
        (
            "select id from t order by body <@> (select words from u where id = 1) limit 5",
            "body",
            "body",
        ),
        (
            "select id from t where id > 3 and body <@> 'cat' < 0 order by body <@> 'cat' limit 5",
            "body",
            "body",
        ),
        (
            "select id from t order by short <@> 'cat' limit 5",
            "short",
            "short",
        ),
        (
            "select id from t order by short::text <@> 'cat' limit 5",
            "short",
            "short",
        ),
        (
            "with r as (select id, body b from t) select id from r order by b <@> 'cat' limit 5",
            "body",
            "body",
        ),
        // A row that is known by its key, all rows, and no index.
        (
            "select id from t where id = 3 order by body <@> 'cat' limit 5",
            "",
            "body",
        ),
        ("select id from t order by body <@> 'cat'", "", "body"),
        (
            "select id from t order by body <@> 'cat' desc limit 5",
            "",
            "body",
        ),
        (
            "select id from t order by body <@> 'cat', id limit 5",
            "",
            "body",
        ),
        ("select sum(body <@> 'cat') from t", "", "body"),
        (
            "select rank() over (order by body <@> 'cat') from t",
            "",
            "body",
        ),
        (
            "insert into t (id, body) values (1, 'cat') returning body <@> 'cat'",
            "",
            "body",
        ),
        (
            "update t set a = 1 where id = 1 returning body <@> to_bm25query('cat', 'body_simple')",
            "",
            "body_simple",
        ),
        ("delete from t returning body <@> 'cat'", "", "body"),
        (
            "insert into t (id, body) values (1, 'cat') on conflict (id) do update set a = 1 where t.body <@> 'cat' < excluded.body <@> 'cat' returning body <@> 'cat'",
            "",
            "body",
        ),
        (
            "with w as (insert into t (id, body) values (1, 'cat') returning body <@> 'cat' as s) select s from w",
            "",
            "body",
        ),
        (
            "with w as (update t set a = 1 where id = 1 returning body) select body <@> 'cat' from w",
            "",
            "body",
        ),
        (
            "with w as (insert into t (id, body) values (1, 'cat') on conflict (id) do update set a = 1 where excluded.body <@> 'cat' < 0 returning id) select id from w",
            "",
            "body",
        ),
        (
            "insert into t (id, body) select id, plain from t returning body <@> 'cat'",
            "",
            "body",
        ),
        (
            "select id from t order by body <@> to_bm25query('cat', 'body_wide') limit 5",
            "body_wide",
            "body_wide",
        ),
        ("select id from t order by plain <@> 'cat' limit 5", "", ""),
    ] {
        let name = |n: &str| (!n.is_empty()).then(|| n.to_string());
        let wanted = Has {
            best: name(best).into_iter().collect(),
            by: vec![name(by)],
        };
        assert_eq!(has(sql), wanted, "{sql}");
    }
}

/// Each row has its own best texts, by the index too.
#[test]
fn words_of_another_row_rank() {
    for (sql, best) in [
        (
            "select u.id, r.id from u, lateral (select id from t order by body <@> u.words limit 3) r",
            true,
        ),
        (
            "select u.id, r.s from u, lateral (select body <@> u.words s from t order by s limit 3) r",
            true,
        ),
        (
            "select (select id from t order by body <@> u.asked limit 1) from u",
            true,
        ),
        (
            "select id from u where exists (select from t where body <@> u.words < 0 limit 1)",
            false,
        ),
        ("select body <@> plain from t", false),
        ("select body <@> words from t, u where t.id = u.id", false),
        (
            "select t.id from t, u order by body <@> words limit 5",
            false,
        ),
    ] {
        let has = has(sql);
        assert_eq!(has.by, [Some("body".to_string())], "{sql}");
        assert_eq!(has.best.len(), usize::from(best), "{sql}");
    }
}

#[test]
fn a_statement_reads_the_statistics_of_words_once() {
    for (sql, times) in [
        (
            "select body <@> 'cat', (body <@> 'cat') + 1 from t where body <@> 'cat' < 0 order by body <@> 'cat' limit 5",
            1,
        ),
        ("select body <@> 'cat', body <@> 'dog' from t", 2),
        ("select body <@> 'cat', short <@> 'cat' from t", 2),
        (
            "select x.id from t x join t y on x.id = y.a where x.body <@> 'cat' < y.body <@> 'cat'",
            1,
        ),
        ("select body <@> $1 from t order by body <@> $1", 1),
        ("select body <@> $1 from t order by body <@> $2", 2),
    ] {
        assert_eq!(has(sql).by.len(), times, "{sql}");
    }
}

/// The statistics are of all texts, whatever rows the statement wants.
#[test]
fn every_text_of_the_table_counts() {
    let sql = "select body <@> 'cat' from t where id = 3 and a > 1";
    let plan = super::plan_with(&bound(sql).unwrap(), &PlanSettings::default()).unwrap();
    let ranking = plan.init.iter().find_map(|i| match i {
        InitValue::Subquery(p) => Some(&**p),
        _ => None,
    });
    let Some(P::Ranking {
        input,
        by: RankRef { config, .. },
        ..
    }) = ranking
    else {
        panic!("{plan:?}");
    };
    assert_eq!(*config, Some(number("english")));
    let P::SeqScan { filter: None, .. } = &**input else {
        panic!("{input:?}");
    };
}

#[test]
fn what_cannot_be_ranked_is_refused() {
    for (sql, code) in [
        ("select 'a' <@> 'b'", "42809"),
        ("select upper(body) <@> 'b' from t", "42809"),
        ("select (select max(body) from t) <@> 'b' from t", "42809"),
        ("select body <@> to_bm25query('b', 'none') from t", "42704"),
        ("select short <@> to_bm25query('b', 'body') from t", "42704"),
        ("select body <@> 'other.body:b'::bm25query from t", "42704"),
        ("select id <@> 'b' from t", "42883"),
    ] {
        let e = bound(sql).err().unwrap_or_else(|| panic!("{sql} binds"));
        assert_eq!(e.code.0, *code.as_bytes(), "{sql}: {e:?}");
    }
}
