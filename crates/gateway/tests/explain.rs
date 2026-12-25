//! `EXPLAIN` where Postgres is no measure: plans of pscale's own, and numbers that differ by the run.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn tables() -> (Running, Client) {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    for sql in [
        "create table t (id int primary key, v int, s text)",
        "create table u (id int primary key, tid int, n text)",
        "create index u_tid on u (tid)",
        "insert into t select g, g % 10, 's' || g from generate_series(1, 1000) g",
        "insert into u select g, g % 1000, 'n' || g % 7 from generate_series(1, 3000) g",
    ] {
        let a = c.query(sql);
        assert!(a[0].starts_with("done"), "{a:?}");
    }
    (server, c)
}

/// The lines of a plan.
fn plan(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.contains(&"done EXPLAIN".to_string()), "{sql}: {a:?}");
    a.iter()
        .filter_map(|l| l.strip_prefix("row ").map(str::to_string))
        .collect()
}

const ROWS: &str = "explain (analyze, costs off, timing off, summary off)";

#[test]
fn a_join_shows_which_side_it_looks_up_by_key() {
    let (_server, mut c) = tables();
    let few = "select t.v, u.n from t join u on u.tid = t.id where t.id = 3";
    let shown = [
        "Hash Join",
        "  Hash Cond: (u.tid = t.id)",
        "  ->  Index Scan using u_tid on u",
        "        Index Cond: (tid = t.id)",
        "  ->  Hash",
        "        ->  Index Scan using t_pkey on t",
        "              Index Cond: (id = 3)",
    ];
    assert_eq!(plan(&mut c, &format!("explain (costs off) {few}")), shown);
    let ran = [
        "Hash Join (actual rows=3 loops=1)",
        "  Hash Cond: (u.tid = t.id)",
        "  ->  Index Scan using u_tid on u (actual rows=3 loops=1)",
        "        Index Cond: (tid = t.id)",
        "  ->  Hash (actual rows=1 loops=1)",
        "        ->  Index Scan using t_pkey on t (actual rows=1 loops=1)",
        "              Index Cond: (id = 3)",
    ];
    assert_eq!(plan(&mut c, &format!("{ROWS} {few}")), ran);
    // With many rows on both sides it reads all of the table, and says so once it ran.
    c.query("insert into t select g, 1, '' from generate_series(1001, 5000) g");
    c.query("insert into u select g, g, '' from generate_series(3001, 9000) g");
    let many = "select t.v, u.n from t join u on u.tid = t.id and u.n <> 'x' where t.s <> 'x'";
    let ran = plan(&mut c, &format!("{ROWS} {many}"));
    assert_eq!(ran[0], "Hash Join (actual rows=4997 loops=1)");
    assert_eq!(ran[2], "  ->  Seq Scan on u (actual rows=9000 loops=1)");
    assert_eq!(
        ran[5],
        "        ->  Seq Scan on t (actual rows=5000 loops=1)"
    );
}

#[test]
fn a_join_names_its_table_by_the_alias_and_the_whole_of_what_verbose_adds() {
    let (_server, mut c) = tables();
    let sql = "explain (verbose, costs off) select b.n, a.v + 1 from t as a, u as b where a.id = b.id and a.id < 4";
    let shown = [
        "Hash Join",
        "  Output: b.n, (a.v + 1)",
        "  Hash Cond: (b.id = a.id)",
        "  ->  Index Scan using u_pkey on public.u b",
        "        Output: b.id, b.n",
        "        Index Cond: (b.id = a.id)",
        "  ->  Hash",
        "        Output: a.id, a.v",
        "        ->  Index Scan using t_pkey on public.t a",
        "              Output: a.id, a.v",
        "              Index Cond: (a.id < 4)",
    ];
    assert_eq!(plan(&mut c, sql), shown);
    let sql = "explain (verbose, costs off) update t set v = v + 1 where v = 3";
    let shown = [
        "Update on public.t",
        "  ->  Seq Scan on public.t",
        "        Output: id, v, s, (v + 1)",
        "        Filter: (t.v = 3)",
    ];
    assert_eq!(plan(&mut c, sql), shown);
}

#[test]
fn what_never_began_is_said_so() {
    let (_server, mut c) = tables();
    let sql = format!("{ROWS} select * from t where exists (select from u where n = 'x')");
    let ran = [
        "Result (actual rows=0 loops=1)",
        "  One-Time Filter: ((InitPlan 1).col1 IS TRUE)",
        "  InitPlan 1",
        "    ->  Limit (actual rows=0 loops=1)",
        "          ->  Seq Scan on u (actual rows=0 loops=1)",
        "                Filter: (n = 'x'::text)",
        "                Rows Removed by Filter: 3000",
        "  ->  Seq Scan on t (never executed)",
    ];
    assert_eq!(plan(&mut c, &sql), ran);
    let ran = plan(&mut c, &format!("{ROWS} select * from t limit 0"));
    assert_eq!(ran[1], "  ->  Seq Scan on t (never executed)");
}

#[test]
fn a_scan_under_conditions_of_no_column_tells_what_it_read() {
    let (_server, mut c) = tables();
    let sql = format!("{ROWS} select * from t where current_user = 'postgres' and v = 3");
    let ran = plan(&mut c, &sql);
    assert!(
        ran[0].starts_with("Result (actual rows=100 loops=1)"),
        "{ran:?}"
    );
    assert_eq!(ran[2], "  ->  Seq Scan on t (actual rows=100 loops=1)");
    assert_eq!(ran[4], "        Rows Removed by Filter: 900");
    // Nothing is there to be read, but it was looked.
    let sql = format!("{ROWS} select * from t where current_user = 'postgres' and id = 0");
    let ran = plan(&mut c, &sql);
    assert!(ran[2].ends_with("on t (actual rows=0 loops=1)"), "{ran:?}");
}

/// Keys go through a join to its outer side: that is where the index is told of.
#[test]
fn keys_passed_down_through_a_join_are_told_of_where_rows_are_found_by_them() {
    let (_server, mut c) = tables();
    let sql = format!(
        "{ROWS} select count(*) from u left join u x on x.id = u.id + 5000 join t on u.tid = t.id \
         where t.id = 3"
    );
    let ran = plan(&mut c, &sql);
    let at = |s: &str| ran.iter().position(|l| l.trim_start() == s);
    let scan = at("->  Index Scan using u_tid on u (actual rows=3 loops=1)");
    let scan = scan.unwrap_or_else(|| panic!("{ran:#?}"));
    assert_eq!(ran[scan + 1].trim_start(), "Index Cond: (tid = t.id)");
}

/// The outer side is begun before the inner has told its keys: what was read of it by then is not
/// among its rows.
#[test]
fn rows_found_by_a_join_s_keys_are_counted_once() {
    let (_server, mut c) = tables();
    for sql in [
        "create table big (id int primary key, tid int)",
        "create index big_tid on big (tid)",
        "insert into big select g, g % 1000 from generate_series(1, 20000) g",
    ] {
        c.query(sql);
    }
    let few = "t.v = 3 and t.id < 200";
    let sql = format!("{ROWS} select * from big b join t on t.id = b.tid where {few}");
    let ran = plan(&mut c, &sql);
    let scan = "  ->  Index Scan using big_tid on big b (actual rows=400 loops=1)";
    assert!(ran.contains(&scan.to_string()), "{ran:#?}");
    let sql = format!("{sql} and b.id % 2 = 0");
    let ran = plan(&mut c, &sql);
    let numbers = |s: &str| ran.iter().any(|l| l.contains(s));
    assert!(numbers("on big b (actual rows=0 loops=1)"), "{ran:#?}");
    assert!(numbers("Rows Removed by Filter: 400"), "{ran:#?}");
}

/// Where a join asks for so many keys that all of a table is read, no index is told of; and where
/// two joins could have asked, it is the one that did.
#[test]
fn an_index_is_shown_where_it_was_read() {
    let (_server, mut c) = tables();
    let sql = format!("{ROWS} select * from u join t on t.id = u.tid where t.v < 5");
    let ran = plan(&mut c, &sql);
    assert!(!ran.iter().any(|l| l.contains("u_tid")), "{ran:#?}");
    let scan = "Seq Scan on u (actual rows=3000 loops=1)";
    assert!(ran.iter().any(|l| l.ends_with(scan)), "{ran:#?}");
    // `c` is too long to ask: the keys are those of `f`.
    for sql in [
        "create table a (id int primary key, k int)",
        "create index a_k on a (k)",
        "insert into a select g, g % 1000 from generate_series(1, 30000) g",
        "create table f (id int primary key, k int)",
        "insert into f values (1, 5), (2, 6)",
    ] {
        c.query(sql);
    }
    let sql = "select * from a join u c on c.id = a.k join f on a.k = f.k";
    let ran = plan(&mut c, &format!("{ROWS} {sql}"));
    let scan = ran
        .iter()
        .position(|l| l.contains("Index Scan using a_k on a (actual rows=60 loops=1)"));
    let scan = scan.unwrap_or_else(|| panic!("{ran:#?}"));
    assert_eq!(ran[scan + 1].trim_start(), "Index Cond: (k = f.k)");
}

/// Postgres 17 counts the same.
#[test]
fn rows_that_a_join_s_condition_drops_are_counted() {
    let (_server, mut c) = tables();
    let mut dropped = |what: &str| {
        let ran = plan(&mut c, &format!("{ROWS} {what}"));
        let found = ran
            .iter()
            .find_map(|l| l.trim_start().strip_prefix("Rows Removed by Join Filter: "));
        found.map(|n| n.parse::<u32>().unwrap())
    };
    let join = "select * from t join u on t.id = u.id and t.v < u.id % 10";
    assert_eq!(dropped(join), Some(1000));
    let join = "select * from t left join u on t.id = u.id and t.v + u.id % 2 > 8";
    assert_eq!(dropped(join), Some(900));
    let loops = "select * from t join u on t.id < u.id where u.id < 5 and t.id < 5";
    assert_eq!(dropped(loops), Some(10));
    let some = "select * from t where exists (select from u where u.id = t.id and u.id % 10 < t.v)";
    assert_eq!(dropped(some), Some(1000));
    assert_eq!(dropped("select * from t join u on t.id = u.id"), None);
}

/// The numbers of `name=a..b` in a line.
fn numbers(line: &str, name: &str) -> (f64, f64) {
    let from = line.find(name).expect(name) + name.len();
    let end = line[from..].find([' ', ')']).unwrap() + from;
    let (a, b) = line[from..end].split_once("..").unwrap();
    (a.parse().unwrap(), b.parse().unwrap())
}

#[test]
fn costs_and_times_grow_towards_the_first_node() {
    let (_server, mut c) = tables();
    let sql = "explain analyze select v, count(*) from t where v < 5 group by v order by v limit 3";
    let a = plan(&mut c, sql);
    let nodes: Vec<&String> = a.iter().filter(|l| l.contains("cost=")).collect();
    assert_eq!(nodes.len(), 4, "{a:?}");
    for name in ["cost=", "time="] {
        let all: Vec<(f64, f64)> = nodes.iter().map(|l| numbers(l, name)).collect();
        assert!(all.iter().all(|(first, total)| first <= total), "{a:?}");
        // The limit stops before the sort's end, by either count.
        assert!(all[1..].windows(2).all(|w| w[0].1 >= w[1].1), "{a:?}");
    }
    assert!(nodes[0].contains("(cost=") && nodes[0].contains(" rows=3 width=12) (actual time="));
    let n = a.len();
    assert!(a[n - 2].starts_with("Planning Time: ") && a[n - 2].ends_with(" ms"));
    assert!(a[n - 1].starts_with("Execution Time: ") && a[n - 1].ends_with(" ms"));
    // The rows that are expected follow those the table has.
    let a = plan(&mut c, "explain select * from t");
    let rows: f64 = a[0]
        .split("rows=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((900.0..1200.0).contains(&rows), "{a:?}");
}

#[test]
fn a_document_reads_as_json() {
    let (_server, mut c) = tables();
    let sql = "explain (analyze, verbose, settings, format json) select t.v, 'a\"b\\c' as q from t join u on u.tid = t.id where t.id = 3 or t.s = 'a\"b\\c' order by 1";
    c.query("set work_mem = '7MB'");
    let a = plan(&mut c, sql);
    // The client writes what has line ends as `bytea` is written.
    let document = &a[0];
    assert!(document.starts_with("\\x"), "{document}");
    c.query("create table j (d jsonb)");
    let kept = format!("insert into j select convert_from('{document}'::bytea, 'UTF8')::jsonb");
    assert_eq!(c.query(&kept)[0], "done INSERT 0 1");
    let mut is = |path: &str, value: &str| {
        let a = c.query(&format!("select d #>> '{{0,{path}}}' from j"));
        assert_eq!(a[1], format!("row {value}"), "{path}");
    };
    is("Plan,Node Type", "Sort");
    is("Plan,Plans,0,Node Type", "Hash Join");
    is("Plan,Plans,0,Join Type", "Inner");
    is("Plan,Plans,0,Actual Rows", "3");
    is("Plan,Plans,0,Plans,0,Relation Name", "u");
    is("Plan,Plans,0,Plans,0,Schema", "public");
    is("Plan,Plans,0,Plans,0,Index Name", "u_tid");
    is("Plan,Plans,0,Plans,1,Parent Relationship", "Inner");
    is("Settings,work_mem", "7MB");
    let a = c.query("select (d #>> '{0,Execution Time}')::float8 >= (d #>> '{0,Plan,Actual Total Time}')::float8 from j");
    assert_eq!(a[1], "row t");
    let a = c.query("select d #>> '{0,Plan,Plans,0,Plans,1,Plans,0,Filter}' from j");
    assert_eq!(a[1], r#"row ((t.id = 3) OR (t.s = 'a"b\c'::text))"#);
}

#[test]
fn a_statement_that_fails_when_it_runs_fails_so_and_changes_nothing() {
    let (_server, mut c) = tables();
    let a = c.query("explain analyze insert into t values (5000, 1, ''), (1, 1, '')");
    assert!(a[0].contains("C 23505"), "{a:?}");
    let a = c.query("explain analyze select 1 / (v - v) from t");
    assert!(a[0].contains("C 22012"), "{a:?}");
    c.query("explain update t set v = 100");
    let a = c.query("select count(*), max(v) from t");
    assert_eq!(a[1], "row 1000 | 9");
}

#[test]
fn what_is_not_explained_yet_is_refused() {
    let (_server, mut c) = tables();
    for (sql, what) in [
        (
            "explain (analyze, serialize) select 1",
            "EXPLAIN option SERIALIZE",
        ),
        ("explain (memory) select 1", "EXPLAIN option MEMORY"),
        (
            "explain create table x as select 1",
            "EXPLAIN of this statement",
        ),
    ] {
        let a = c.query(sql);
        assert_eq!(
            a[0],
            format!("error | S ERROR | C 0A000 | M {what} is not supported")
        );
    }
}

#[test]
fn a_search_index_is_shown_as_postgres_shows_it() {
    let (_server, mut c) = tables();
    c.query("create table vv (id int primary key, v vector(2), n int)");
    c.query("create index vi on vv using hnsw (v vector_l2_ops)");
    let rows = "select i, ('[' || i || ',0]')::vector, i % 3 from generate_series(1, 300) i";
    c.query(&format!("insert into vv {rows}"));
    let a = plan(
        &mut c,
        "explain (costs off) select id, v <-> '[1,2]' as d from vv x where n = 1 order by d limit 3",
    );
    assert_eq!(
        a,
        [
            "Limit",
            "  ->  Index Scan using vi on vv x",
            "        Order By: (v <-> '[1,2]'::vector)",
            "        Filter: (n = 1)",
        ]
    );
    let a = plan(
        &mut c,
        "explain (costs off, analyze, timing off, summary off) select id from vv order by v <-> '[1,2]' limit 3",
    );
    assert_eq!(a[0], "Limit (actual rows=3 loops=1)");
}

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
