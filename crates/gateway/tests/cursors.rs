//! Cursors where Postgres is no measure: what they may take of the session's memory, and what goes
//! with their transaction.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn small() -> (Running, Client) {
    let server = start(Settings {
        session_memory: 1 << 20,
        ..Settings::default()
    });
    let c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    (server, c)
}

const MANY: &str = "select g, repeat('x', 100) from generate_series(1, 100000) g";

const FULL: &str = "error | S ERROR | C 53200 | M out of memory | D The session's memory for \
                    statements, portals, cursors and savepoints is used up.";

#[test]
fn a_cursor_keeps_rows_only_to_go_back_to_them_and_only_so_many() {
    let (_server, mut c) = small();
    c.query("begin");
    c.query(&format!("declare c cursor for {MANY}"));
    assert_eq!(c.query("move 99999 c")[0], "done MOVE 99999");
    assert!(c.query("fetch c")[1].starts_with("row 100000 | xxx"));
    let forward = "error | S ERROR | C 55000 | M cursor can only scan forward | H Declare it with SCROLL \
                   option to enable backward scan.";
    c.query("savepoint a");
    assert_eq!(c.query("fetch prior c")[0], forward);
    c.query("rollback to a");
    // As long as they are few it goes back without having said so.
    c.query("declare f cursor for select g from generate_series(1, 3000) g");
    assert_eq!(c.query("move all f")[0], "done MOVE 3000");
    assert_eq!(c.query("fetch prior f")[1], "row 3000");
    c.query("close f");
    c.query(&format!("declare s scroll cursor for {MANY}"));
    assert_eq!(c.query("move 2000 s")[0], "done MOVE 2000");
    assert!(c.query("fetch prior s")[1].starts_with("row 1999 | xxx"));
    c.query("savepoint a");
    assert_eq!(c.query("move all s")[0], FULL);
    c.query("rollback to a");
    let failed = "error | S ERROR | C 55000 | M portal \"s\" cannot be run";
    assert_eq!(c.query("fetch s")[0], failed);
    c.query("rollback to a");
    // What it kept is free once it is closed.
    c.query("close s");
    c.query("declare s scroll cursor for select g from generate_series(1, 100000) g");
    assert_eq!(c.query("move all s")[0], "done MOVE 100000");
    assert_eq!(c.query("fetch prior s")[1], "row 100000");
    assert_eq!(c.query("commit")[0], "done COMMIT");
}

#[test]
fn a_transaction_whose_cursor_cannot_be_held_does_not_commit() {
    let (_server, mut c) = small();
    c.query("create table t (a int primary key)");
    let hold = format!("declare c cursor with hold for {MANY}");
    assert_eq!(c.query(&hold), [FULL, "ready I"]);
    for end in ["commit", "commit and chain"] {
        c.query("begin");
        c.query("insert into t values (1)");
        c.query(&hold);
        assert_eq!(c.query(end), [FULL, "ready I"]);
        assert_eq!(c.query("select count(*) from t")[1], "row 0");
        assert!(c.query("fetch c")[0].contains("| C 34000 |"));
    }
    // One that fails for its query's reasons, too.
    c.query("begin");
    c.query("insert into t values (1)");
    c.query("declare c cursor with hold for select 1 / (g - 2) from generate_series(1, 3) g");
    assert!(c.query("commit")[0].contains("| C 22012 |"));
    assert_eq!(c.query("select count(*) from t")[1], "row 0");
}

#[test]
fn a_held_cursor_goes_on_where_it_was() {
    let (_server, mut c) = small();
    c.query("begin");
    let rows = "select g from generate_series(1, 5000) g";
    c.query(&format!("declare c no scroll cursor with hold for {rows}"));
    c.query(&format!("declare s scroll cursor with hold for {rows}"));
    c.query("move 1500 c");
    c.query("move 1500 s");
    // Chained, the next transaction is another too.
    c.query("commit and chain");
    c.query("select 1");
    c.query("rollback");
    for name in ["c", "s"] {
        let next = c.query(&format!("fetch 2 {name}"));
        assert_eq!(next[1..4], ["row 1501", "row 1502", "done FETCH 2"]);
        let moved = c.query(&format!("move all {name}"));
        assert_eq!(moved[0], "done MOVE 3498");
    }
    assert_eq!(c.query("fetch absolute 3 s")[1], "row 3");
}

/// All that queries of one session keep counts together, however many cursors are open.
#[test]
fn open_cursors_share_what_one_query_may_take() {
    let server = start(Settings {
        query_memory: 4 << 20,
        ..Settings::default()
    });
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    c.query("begin");
    let sorted = "select g, repeat('x', 100) from generate_series(1, 15000) g order by g desc";
    let mut open = |n: usize| {
        c.query(&format!("declare c{n} no scroll cursor for {sorted}"));
        c.query(&format!("fetch 1 c{n}"))
    };
    assert!(open(1)[1].starts_with("row 15000 | "));
    let refused = (2..9).map(&mut open).find(|a| a[0].starts_with("error"));
    let refused = refused.expect("a limit");
    assert!(refused[0].contains("| C 53200 |"), "{refused:?}");
    c.query("rollback");
    // Closed, they leave it to others.
    assert!(c.query(sorted)[1].starts_with("row 15000 | "));
}
