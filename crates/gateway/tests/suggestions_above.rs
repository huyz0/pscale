//! `pscale.index_suggestions` for what is above a scan: joins that want few of its rows, and sorts that
//! keep the first.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    let row = |l: String| l.strip_prefix("row ").map(str::to_string);
    a.into_iter().filter_map(row).collect()
}

/// What is suggested for a table of 20,000 rows, new and called `t`, after `sql` ran often enough for an
/// index to have paid.
fn suggested(c: &mut Client, sql: &str) -> Vec<String> {
    rows(c, "drop table if exists t");
    let columns = "id int primary key, a int not null, b int not null, note text";
    rows(c, &format!("create table t ({columns})"));
    let values = "i, i * 7919 % 2000, i % 90, 'x' || i";
    let all = format!("insert into t select {values} from generate_series(1, 20000) i");
    rows(c, &all);
    for _ in 0..240 {
        rows(c, sql);
    }
    rows(c, "select definition from pscale.index_suggestions")
}

fn login(server: &Running) -> Client {
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    let f = "create table f (k int primary key, a int, kind int)";
    rows(&mut c, f);
    let f = "insert into f select i, i * 3, i % 5 from generate_series(1, 20) i";
    rows(&mut c, f);
    c
}

#[test]
fn joins_and_orders_give_the_index_that_they_then_use() {
    let server = start(Settings::default());
    let mut c = login(&server);
    for (sql, columns) in [
        (
            "select sum(t.id) from t join f on t.a = f.a where f.kind = 1",
            "a",
        ),
        // One that is not a join in the statement, and with a filter too.
        (
            "select sum(id) from t where a in (select a from f where kind = 2) and b = 3",
            "a, b",
        ),
        (
            "select sum(t.id) from t join f on t.a = f.a and t.b = f.k where note like 'x%'",
            "a, b",
        ),
        (
            "select count(*) from t join f on t.a = f.a where random() < 2",
            "a",
        ),
        ("select id from t order by a limit 5", "a"),
        ("select id, random() from t order by a limit 5", "a"),
        ("select id from t order by a limit 5 offset 200", "a"),
        ("select id, a from t order by a desc, id desc limit 5", "a"),
        (
            "select id from t where b = 7 order by a, id limit 5",
            "b, a",
        ),
        (
            "select a from t where a > 500 and note like '%7' order by a limit 5",
            "a",
        ),
        (
            "select id, note from t where b in (7) order by a desc, id desc limit 5 offset 5",
            "b, a",
        ),
    ] {
        let want = format!("CREATE INDEX ON public.t ({columns})");
        assert_eq!(suggested(&mut c, sql), std::slice::from_ref(&want), "{sql}");
        let before = rows(&mut c, sql);
        rows(&mut c, &want);
        let plan = rows(
            &mut c,
            &format!("explain (analyze, costs off, timing off) {sql}"),
        );
        assert!(plan.join("\n").contains("Index"), "{sql}: {plan:?}");
        assert_eq!(rows(&mut c, sql).len(), before.len(), "{sql}");
        let left = rows(&mut c, "select definition from pscale.index_suggestions");
        assert!(left.is_empty(), "{sql}: {left:?}");
    }
}

#[test]
fn joins_and_orders_that_no_index_serves_give_none() {
    let server = start(Settings::default());
    let mut c = login(&server);
    for sql in [
        "select id from t order by a, b limit 5",
        "select id from t order by a + 1 limit 5",
        "select id from t order by id desc limit 5",
        "select t.a from t join f on t.id = f.k",
        "select count(*) from t left join f on t.a = f.a",
        "select count(*) from t join f on t.a % 7 = f.a",
        // What each row has to call is called for all.
        "select count(*) from t join f on t.a = f.a where t.b > random()",
        "select sum(r) from (select a, random() r from t) x join f on x.a = f.a",
        "select count(*) from (select a, b from t limit 1000000) x join f on x.a = f.a where x.b > random()",
        // The planner sorts them.
        "select id from t where note like '%7' order by a limit 5",
        "select id from t where b + 1 = 5 order by a limit 5",
        "select id from t order by a limit 5 offset 10000",
    ] {
        assert!(suggested(&mut c, sql).is_empty(), "{sql}");
    }
}
