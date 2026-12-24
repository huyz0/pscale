//! Queries that never end: each ends when it is cancelled or its time is up, and one that is read
//! in part ends by itself.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::{Duration, Instant};

use client::{Client, thousand};
use pscale_gateway::Settings;
use server::{Running, start};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

const ENDLESS: &str = "from t w, t x, t y, t z";

/// Queries that never end, one for each place the executor can be in.
fn endless() -> [(&'static str, String); 9] {
    let steps = |all: &str, step: &str| {
        format!("with recursive r (n) as (select 1 union {all} {step}) select count(*) from r")
    };
    [
        ("one-row steps", steps("all", "select n from r")),
        (
            "steps without a row to give",
            steps("all", "select w.n from r w, t where w.n = t.b")
                .replace("count(*) from r", "n from r where n < 0"),
        ),
        (
            "query kept",
            format!(
                "with w as materialized (select w.a {ENDLESS} where w.b + z.b < 0) select 1 from w"
            ),
        ),
        (
            "scan and join",
            format!("select count(*) {ENDLESS} where w.b + x.b + y.b + z.b < 0"),
        ),
        (
            "sort",
            format!("select w.a {ENDLESS} order by w.b + x.b limit 1"),
        ),
        (
            "aggregate",
            format!("select w.b, sum(x.a) {ENDLESS} group by w.b"),
        ),
        (
            "subquery",
            format!("select a from t where a = (select max(w.a) {ENDLESS})"),
        ),
        ("sleep", "select pg_sleep('infinity')".to_string()),
        (
            "write",
            format!("insert into s select w.a {ENDLESS} where w.b + z.b < 0"),
        ),
    ]
}

#[test]
fn a_cancel_and_a_timeout_end_every_running_query() {
    let server = start(Settings::default());
    let mut c = login(&server);
    thousand(&mut c, "");
    c.query("create table s (a int)");
    for (what, sql) in endless() {
        c.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
        assert!(!c.answers(Duration::from_millis(100)), "{what} ended");
        let asked = Instant::now();
        c.cancel();
        let end = c.until_ready();
        let end: Vec<&String> = end.iter().filter(|l| !l.starts_with("columns")).collect();
        let want = "error | S ERROR | C 57014 | M canceling statement due to user request";
        assert_eq!(end, [want, "ready I"], "{what}");
        assert!(asked.elapsed() < Duration::from_secs(5), "{what}");
        c.query("set statement_timeout = 80");
        let end = c.query(&sql);
        let want = "error | S ERROR | C 57014 | M canceling statement due to statement timeout";
        assert!(end.iter().any(|l| l == want), "{what}: {end:?}");
        c.query("set statement_timeout = 0");
        assert_eq!(c.query("select 1")[1], "row 1");
    }
    assert_eq!(c.query("select count(*) from s")[1], "row 0");
}

/// A client that takes nothing is no reason to go on past its cancel.
#[test]
fn a_cancel_ends_a_query_whose_client_does_not_read() {
    let server = start(Settings::default());
    let mut c = login(&server);
    thousand(&mut c, "");
    let sql = format!("select w.a {ENDLESS}");
    c.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
    std::thread::sleep(Duration::from_millis(200));
    c.cancel();
    assert!(c.until_ready().iter().any(|l| l.contains("C 57014")));
}

/// A recursion without an end runs only as far as it is read.
#[test]
fn an_endless_recursion_under_a_limit_ends() {
    let server = start(Settings::default());
    let mut c = login(&server);
    for (sql, want) in [
        ("select n from r limit 3", &["row 1", "row 2", "row 3"][..]),
        ("select n from r offset 100000 limit 1", &["row 100001"]),
        ("select exists (select 1 from r where n > 5)", &["row t"]),
    ] {
        for all in ["", " all"] {
            let with = format!("with recursive r (n) as (select 1 union{all} select n + 1 from r)");
            let end = c.query(&format!("{with} {sql}"));
            assert_eq!(&end[1..end.len() - 2], want, "{sql}{all}");
        }
    }
}
