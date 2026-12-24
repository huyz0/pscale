//! `COPY` of more than a statement may keep, and what ends one that waits for rows.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::{Client, message};
use pscale_gateway::Settings;
use server::{Running, start};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// A server whose statements may keep a mebibyte each.
fn small() -> Running {
    start(Settings {
        query_memory: 1 << 20,
        ..Settings::default()
    })
}

/// Lets `c` wait for rows of `sql`.
fn begin(c: &mut Client, sql: &str) {
    c.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
    assert_eq!(c.message().unwrap().0, b'G');
}

#[test]
fn more_than_a_statement_may_keep_goes_in_and_out() {
    let server = small();
    let mut c = login(&server);
    c.query("create table t (a int primary key, b text, c int default 7)");
    // Straight into the table, and through the query that gives a column its default.
    let long = "x".repeat(1000);
    for (from, columns) in [(0, "a, b, c"), (10_000, "a, b")] {
        begin(&mut c, &format!("copy t ({columns}) from stdin"));
        for part in 0..100 {
            let more = if from == 0 { "\t7" } else { "" };
            let rows = (0..100).map(|i| format!("{}\t{long}{more}\n", from + part * 100 + i));
            c.send(b'd', rows.collect::<String>().as_bytes());
        }
        c.send(b'c', b"");
        assert_eq!(c.until_ready(), ["done COPY 10000", "ready I"]);
    }
    let sums = c.query("select count(*), sum(a), sum(c), min(b) = max(b) from t");
    assert_eq!(sums[1], "row 20000 | 199990000 | 140000 | t");
    c.send(b'Q', b"copy t to stdout\0");
    let (mut rows, mut bytes) = (0, 0);
    loop {
        match c.message().unwrap() {
            (b'd', row) => (rows, bytes) = (rows + 1, bytes + row.len()),
            (b'Z', _) => break,
            (b'E', e) => panic!("{}", String::from_utf8_lossy(&e)),
            _ => {}
        }
    }
    assert_eq!(rows, 20_000);
    assert!(bytes > 20_000_000);
}

#[test]
fn a_line_past_the_statements_memory_is_refused() {
    let server = small();
    let mut c = login(&server);
    c.query("create table t (a int primary key, b text)");
    begin(&mut c, "copy t from stdin");
    c.send(b'd', b"1\tfirst\n2\t");
    for _ in 0..40 {
        c.send(b'd', &[b'x'; 64 << 10]);
    }
    c.send(b'c', b"");
    let answer = c.until_ready();
    let said = "error | S ERROR | C 53200 | M out of memory";
    assert!(answer[0].starts_with(said), "{answer:?}");
    assert!(answer[0].ends_with("| W COPY t, line 2"), "{answer:?}");
    assert_eq!(c.query("select count(*) from t")[1], "row 0");
}

#[test]
fn a_cancel_and_a_timeout_end_one_at_the_next_message() {
    let server = start(Settings::default());
    let mut c = login(&server);
    c.query("create table t (a int primary key)");
    let end = |why: &str| {
        let e = format!("error | S ERROR | C 57014 | M canceling statement due to {why}");
        vec![format!("{e} | W COPY t, line 3"), "ready I".into()]
    };
    begin(&mut c, "copy t from stdin");
    c.send(b'd', b"1\n2\n3");
    // Until it has read them.
    std::thread::sleep(Duration::from_millis(100));
    c.cancel();
    c.send(b'd', b"\n4\n");
    c.send(b'c', b"");
    assert_eq!(c.until_ready(), end("user request"));

    c.query("set statement_timeout = '100ms'");
    begin(&mut c, "copy t from stdin");
    c.send(b'd', b"1\n2\n3");
    std::thread::sleep(Duration::from_millis(300));
    c.send(b'd', b"\n4\n");
    assert_eq!(c.until_ready(), end("statement timeout"));
    c.query("reset statement_timeout");
    assert_eq!(c.query("select count(*) from t")[1], "row 0");
}

#[test]
fn a_client_that_leaves_leaves_no_rows_and_no_lock() {
    let server = start(Settings::default());
    let mut c = login(&server);
    c.query("create table t (a int primary key)");
    let mut gone = login(&server);
    begin(&mut gone, "copy t from stdin");
    let rows: String = (0..5000).map(|i| format!("{i}\n")).collect();
    gone.send(b'd', rows.as_bytes());
    // It waits: nobody may change the table.
    c.send(b'Q', b"create index on t (a)\0");
    assert!(!c.answers(Duration::from_millis(200)));
    drop(gone);
    assert_eq!(c.until_ready(), ["done CREATE INDEX", "ready I"]);
    assert_eq!(c.query("select count(*) from t")[1], "row 0");
    // The same bytes in one piece with the statement itself.
    let all = [
        message(b'Q', b"copy t from stdin\0"),
        message(b'd', rows.as_bytes()),
        message(b'c', b""),
    ];
    c.raw(&all.concat());
    c.copied.push_back(Vec::new());
    assert_eq!(c.until_ready()[1..], ["done COPY 5000", "ready I"]);
}
