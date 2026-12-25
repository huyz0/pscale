//! The memory that all queries of a node share: what one session keeps, others lack, until it is done.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::{Client, thousand};
use pscale_gateway::Settings;
use server::{Running, start};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// AC-503: the queries of all sessions share one sum. Cursors that hold most of it leave too little for
/// another session's query, which fails alone, and which works once the cursors are closed.
#[test]
fn queries_of_all_sessions_share_a_sum() {
    let settings = Settings {
        query_memory: 20 << 20,
        all_query_memory: 40 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut other = login(&server);
    thousand(&mut other, "");
    // Some megabytes of sorted rows each. How much more a sort takes on its way differs from run to run,
    // so what is to fail in the end sorts twice as many.
    let wide = "select a, repeat(a::text, 1000) as w from t order by w";
    let twice = "select repeat(a::text, 1000) as w from t, (values (1), (2)) v order by w";
    let mut sessions = Vec::new();
    let refused = loop {
        let mut c = login(&server);
        c.query("begin");
        c.query(&format!("declare k cursor for {wide}"));
        let end = c.query("fetch 1 from k");
        if !end[1].starts_with("row") {
            break end;
        }
        sessions.push(c);
        assert!(sessions.len() < 24, "nothing counts them together");
    };
    assert!(!sessions.is_empty(), "{refused:?}");
    let end = other.query(twice);
    for end in [refused, end] {
        let has = |what: &str| end.iter().any(|l| l.contains(what));
        assert!(
            has("| C 53200 |") && has("memory for all queries"),
            "{:.300}",
            end.join(" ")
        );
    }
    // What needs little goes on, and a transaction ends, while it is short.
    assert_eq!(other.query("select count(*) from t")[1], "row 1000");
    for c in &mut sessions {
        assert_eq!(c.query("commit")[0], "done COMMIT");
    }
    let end = other.query(twice);
    assert_eq!(end[end.len() - 2], "done SELECT 2000", "{:.300}", end[0]);
}

/// AC-501, AC-503: the sessions of a database count together, whatever they keep: here the rows that scrolling
/// cursors go back to. What they must leave is enough for another database.
#[test]
fn a_database_leaves_memory_for_others() {
    let settings = Settings {
        query_memory: 8 << 20,
        all_query_memory: 40 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    thousand(&mut c, "");
    c.query("create database p");
    let wide = "select a, repeat(a::text, 1000) as w from t";
    let mut sessions = Vec::new();
    let refused = loop {
        let mut c = login(&server);
        c.query("begin");
        c.query(&format!("declare k scroll cursor for {wide}"));
        let end = c.query("move all in k");
        sessions.push(c);
        if end[0] != "done MOVE 1000" {
            break end;
        }
        assert!(sessions.len() < 12, "nothing counts them together");
    };
    assert!(refused[0].contains("| C 53200 |"), "{refused:?}");
    assert!(sessions.len() > 2, "{} sessions", sessions.len());
    let mut other = Client::login(&server.addr, &[("database", "p")]).unwrap();
    let end = other.query("select repeat(g::text, 150) from generate_series(1, 1000) g order by 1");
    assert_eq!(end[end.len() - 2], "done SELECT 1000", "{:.300}", end[0]);
}

/// AC-502: a session that waits for its client keeps nothing of the pool, also if the client read only the
/// first row of its query.
#[test]
fn sessions_that_wait_leave_the_pool_whole() {
    let settings = Settings {
        all_query_memory: 8 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let sorted = |rows| {
        format!("select repeat('x', 1000) || i from generate_series(1, {rows}) i order by 1")
    };
    let mut sessions = Vec::new();
    for _ in 0..80 {
        let mut c = login(&server);
        c.send(b'P', format!("\0{}\0\0\0", sorted(200)).as_bytes());
        c.send(b'B', &[0; 8]);
        c.send(b'E', &[0, 0, 0, 0, 1]);
        c.send(b'S', &[]);
        let end = c.until_ready();
        assert!(end.iter().any(|l| l.contains("suspended")), "{end:?}");
        sessions.push(c);
    }
    let end = sessions[0].query(&sorted(4_000));
    assert_eq!(end[end.len() - 2], "done SELECT 4000", "{:.300}", end[0]);
}
