//! What ends a statement, and what a node refuses, each leaving the session or the node to go on:
//! cancels and timeouts in every kind of running query, the memory caps, the connection cap.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::{Duration, Instant};

use client::Client;
use pscale_gateway::Settings;
use server::{Running, common, start, start_on};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// A table of 1,000 rows, so that joining it four times never ends.
fn thousand(c: &mut Client, more: &str) {
    c.query(&format!("create table t (a int primary key, b int{more})"));
    let rows: Vec<String> = (0..1_000).map(|i| format!("({i},{})", i % 7)).collect();
    let sql = format!("insert into t (a, b) values {}", rows.join(","));
    assert_eq!(c.query(&sql)[0], "done INSERT 0 1000");
}

const ENDLESS: &str = "from t w, t x, t y, t z";

/// Queries that never end, one for each place the executor can be in.
fn endless() -> [(&'static str, String); 5] {
    [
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

#[test]
fn a_query_past_its_memory_fails_alone() {
    let settings = Settings {
        query_memory: 1 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    thousand(&mut c, "");
    for sql in [
        "select x.a, y.a from t x, t y order by x.a + y.a",
        "select x.a * 1000 + y.a, count(*) from t x, t y group by 1",
        "select count(distinct x.a * 1000 + y.a) from t x, t y",
    ] {
        let end = c.query(sql);
        assert!(
            end.iter().any(|l| l.contains("| C 53200 |")),
            "{sql}: {end:?}"
        );
        assert_eq!(c.query("select count(*) from t")[1], "row 1000");
    }
}

#[test]
fn data_past_the_nodes_memory_is_refused_and_reads_go_on() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.max_memory_bytes = 4 << 20;
    let store = common::open_with(&common::Disk::default(), settings);
    let server = start_on(store, Settings::default());
    let mut c = login(&server);
    c.query("create table t (a int primary key, b text)");
    let long = "x".repeat(1_000);
    let mut written = 0;
    let end = loop {
        let end = c.query(&format!("insert into t values ({written}, '{long}')"));
        if end[0].starts_with("error") {
            break end;
        }
        written += 1;
        assert!(written < 10_000, "nothing is refused");
    };
    assert!(end[0].contains("| C 53200 |"), "{end:?}");
    assert!(written > 1_000);
    assert_eq!(
        c.query("select count(*) from t")[1],
        format!("row {written}")
    );
}

#[test]
fn connections_past_the_cap_are_refused_until_one_ends() {
    let settings = Settings {
        max_connections: 2,
        ..Settings::default()
    };
    let server = start(settings);
    let first = login(&server);
    let mut second = login(&server);
    let refused = Client::login(&server.addr, &[("database", "o")])
        .err()
        .unwrap();
    let want = "S FATAL | C 53300 | M sorry, too many clients already";
    assert!(refused.contains(want), "{refused}");
    assert_eq!(second.query("select 1")[1], "row 1");
    drop(first);
    let again = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        Client::login(&server.addr, &[("database", "o")]).is_ok()
    });
    assert!(again, "the place stays taken");
}
