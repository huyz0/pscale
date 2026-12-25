//! Writes in a `WITH`: what their rows take, and that a statement which ends early undoes them.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::{Client, thousand};
use pscale_gateway::Settings;
use server::{Running, start};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// The rows that a write returns are kept for all that read them, and count against the query's
/// memory; those that nothing returns take none.
#[test]
fn returned_rows_past_the_querys_memory_fail_the_statement() {
    let server = start(Settings {
        query_memory: 4 << 20,
        ..Settings::default()
    });
    let mut c = login(&server);
    thousand(&mut c, ", c text");
    let long = "with x as (update t set c = repeat('x', 5000) returning c)";
    let failed = c.query(&format!("{long} select count(*) from x"));
    assert!(failed[0].contains("C 53200"), "{failed:?}");
    let unread = c.query(&format!("{long} select 1"));
    assert!(unread[0].contains("C 53200"), "{unread:?}");
    assert_eq!(c.query("select count(c) from t")[1], "row 0");

    let end = c.query("with x as (update t set c = repeat('x', 5000)) select 1");
    assert_eq!(end[1], "row 1", "{end:?}");
    assert_eq!(c.query("update t set c = 'x'")[0], "done UPDATE 1000");
    let short = "with x as (update t set c = c || 'y' returning a) select count(*), sum(a) from x";
    assert_eq!(c.query(short)[1], "row 1000 | 499500");
    assert_eq!(c.query("select sum(length(c)) from t")[1], "row 2000");
}

/// One that is cancelled after a write has undone it, and its session goes on.
#[test]
fn a_cancelled_statement_leaves_nothing_written() {
    let server = start(Settings::default());
    let (mut c, mut other) = (login(&server), login(&server));
    thousand(&mut c, "");
    c.query("begin");
    c.query("savepoint s");
    let long = "with x as (delete from t returning a), \
                y as (insert into t select g from generate_series(5000, 100000000) g) \
                select count(*) from x";
    c.send(b'Q', &[long.as_bytes(), &[0]].concat());
    assert!(!c.answers(Duration::from_millis(200)));
    c.cancel();
    let end = c.until_ready();
    assert!(end.iter().any(|l| l.contains("C 57014")), "{end:?}");
    c.query("rollback to s");
    assert_eq!(
        c.query("select count(*), max(a) from t")[1],
        "row 1000 | 999"
    );
    c.query("commit");
    assert_eq!(other.query("select count(*) from t")[1], "row 1000");
}
