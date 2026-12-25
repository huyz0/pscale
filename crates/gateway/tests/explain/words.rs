//! Searches by indexes over words.

use super::*;

#[test]
fn a_text_index_is_shown_with_the_words_it_is_asked_for() {
    let (_server, mut c) = tables();
    c.query("create table d (id int primary key, body text, short varchar(9), v tsvector, n int)");
    let body = "case when i % 100 = 0 then 'cats' when i % 50 = 0 then 'dogs' else 'birds' end";
    let rows = format!("select i, b, b, to_tsvector('english', b), i from (select i, {body} from");
    let rows = format!("{rows} generate_series(1, 1000) i) as r (i, b)");
    c.query(&format!("insert into d {rows}"));
    for (name, what) in [
        ("dv", "gin (v)"),
        ("db", "gin (to_tsvector('english', body))"),
        ("ds", "gin (to_tsvector('english', short))"),
    ] {
        c.query(&format!("create index {name} on d using {what}"));
    }
    let shown = |c: &mut Client, sql: &str| plan(c, &format!("explain (costs off) {sql}"));
    assert_eq!(
        shown(&mut c, "select id from d x where v @@ 'cat' and n > 5"),
        [
            "Index Scan using dv on d x",
            "  Index Cond: (v @@ '''cat'''::tsquery)",
            "  Filter: (n > 5)",
        ]
    );
    let english = |of: &str| format!("to_tsvector('english'::regconfig, {of})");
    assert_eq!(
        shown(
            &mut c,
            "select id from d where 'cat' @@ to_tsvector('english', body)
             or to_tsvector('english', short) @@ 'dog'
             or to_tsvector('english', body) @@ 'cat'"
        ),
        [
            "Index Scan using db, ds on d".to_string(),
            format!(
                "  Index Cond: (({} @@ '''cat'''::tsquery) OR ({} @@ '''dog'''::tsquery) OR ({} @@ '''cat'''::tsquery))",
                english("body"),
                english("(short)::text"),
                english("body")
            ),
        ]
    );
    // A row by its key costs less.
    assert_eq!(
        shown(&mut c, "select id from d where v @@ 'cat' and id = 100")[0],
        "Index Scan using d_pkey on d"
    );
    // A join of few rows finds the others by its keys, and tests the words then.
    assert_eq!(
        shown(
            &mut c,
            "select d.id from (values (100), (200)) f (i) join d on d.id = f.i where v @@ 'cat' and n > 5"
        ),
        [
            "Hash Join",
            "  Hash Cond: (d.id = \"*VALUES*\".column1)",
            "  ->  Index Scan using d_pkey on d",
            "        Index Cond: (id = \"*VALUES*\".column1)",
            "        Filter: ((v @@ '''cat'''::tsquery) AND (n > 5))",
            "  ->  Hash",
            "        ->  Values Scan on \"*VALUES*\"",
        ]
    );
    // What ran is what is shown: here nothing keeps indexes over words.
    let ran = "explain (costs off, analyze, timing off, summary off)";
    assert_eq!(
        plan(&mut c, &format!("{ran} select id from d where v @@ 'bird'")),
        [
            "Seq Scan on d (actual rows=980 loops=1)",
            "  Filter: (v @@ '''bird'''::tsquery)",
            "  Rows Removed by Filter: 20",
        ]
    );
}

#[test]
fn a_ranked_search_is_shown_by_its_operator() {
    let (_server, mut c) = tables();
    c.query("create table d (id int primary key, body text, n int)");
    c.query("insert into d select i, 'cat w' || i, i from generate_series(1, 300) i");
    let sql = "explain (costs off) select id, body <@> 'cat w7' as s from d where n > 5 order by s limit 3";
    // Without an index the texts are counted first.
    assert_eq!(
        plan(&mut c, sql),
        [
            "Limit",
            "  InitPlan 1",
            "    ->  Aggregate",
            "          ->  Seq Scan on d d_1",
            "  ->  Sort",
            "        Sort Key: ((d.body <@> 'cat w7'::text))",
            "        ->  Seq Scan on d",
            "              Filter: (n > 5)"
        ]
    );
    c.query("create index db on d using bm25 (body) with (text_config = 'english')");
    assert_eq!(
        plan(&mut c, sql),
        [
            "Limit",
            "  ->  Index Scan using db on d",
            "        Order By: (body <@> 'cat w7'::text)",
            "        Filter: (n > 5)"
        ]
    );
    // What it has beside the texts it is asked with them; the rows are looked at all the same. It is asked in
    // place of one that has less, though that is there for longer.
    c.query("alter index db rename to less");
    c.query("create index db on d using bm25 (body) include (n) with (text_config = 'english')");
    assert_eq!(
        plan(&mut c, sql),
        [
            "Limit",
            "  ->  Index Scan using db on d",
            "        Order By: (body <@> 'cat w7'::text)",
            "        Index Cond: (n > 5)",
            "        Filter: (n > 5)"
        ]
    );
    let sql =
        "explain (costs off) select id from d where body <@> to_bm25query('cat', 'db') < -0.5";
    assert_eq!(
        plan(&mut c, sql),
        [
            "Seq Scan on d",
            "  Filter: ((body <@> 'cat'::text) < '-0.5'::double precision)"
        ]
    );
    // By the words of each row, which no plan of its own reads.
    c.query("create table q (n int primary key, words text)");
    let sql = "explain (costs off) select 1 from d, q where d.id = q.n and body <@> q.words < -0.5";
    let shown = plan(&mut c, sql);
    let filter = "  Join Filter: ((d.body <@> q.words) < '-0.5'::double precision)";
    assert!(shown.iter().any(|l| l == filter), "{shown:?}");
    assert!(!shown.iter().any(|l| l.contains("Plan")), "{shown:?}");
    let sql = "explain (costs off) select n, r.id from q, lateral (select id from d order by body <@> q.words limit 2) r";
    assert_eq!(
        plan(&mut c, sql),
        [
            "Nested Loop",
            "  ->  Seq Scan on q",
            "  ->  Limit",
            "        ->  Index Scan using db on d",
            "              Order By: (body <@> q.words)"
        ]
    );
}

/// What an index has of all that is read of the rows it gives, and tests, unless it cannot tell.
#[test]
fn a_search_that_reads_no_row_is_shown_as_such() {
    let (_server, mut c) = tables();
    c.query("create table e (id int primary key, w tsvector, n int, tag text, far int)");
    c.query("create index ew on e using gin (w) include (n, tag)");
    for (sql, scan) in [
        ("count(*) from e where w @@ 'a'", "Index Only Scan"),
        ("id, n from e where w @@ 'a' and n > 5", "Index Only Scan"),
        ("n from e where w @@ 'a' and tag > 'x'", "Index Only Scan"),
        ("sum(n) from e where w @@ 'a' and far > 5", "Index Scan"),
        ("far from e where w @@ 'a'", "Index Scan"),
        ("w from e where w @@ 'a'", "Index Scan"),
        // Whoever joins two searches looks at the rows.
        (
            "n from e where w @@ 'a' or w @@ 'b' and n = 1",
            "Index Scan",
        ),
        ("n from e where w @@ 'a' and w @@ 'b'", "Index Only Scan"),
    ] {
        let shown = plan(&mut c, &format!("explain (costs off) select {sql}"));
        let line = shown.iter().find(|l| l.contains(" using ew on e"));
        let line = line.unwrap_or_else(|| panic!("{sql}: {shown:#?}"));
        assert!(line.contains(&format!("{scan} using")), "{sql}: {line}");
    }
    // What did not run is shown as it would have.
    let ran = "explain (costs off, analyze, timing off, summary off)";
    let each = "lateral (select id from e where w @@ 'a' and far > x.n limit 2) r";
    let shown = plan(&mut c, &format!("{ran} select r.id from e x, {each}"));
    let line = "Index Scan using ew on e (never executed)";
    assert!(shown.iter().any(|l| l.contains(line)), "{shown:#?}");
}
