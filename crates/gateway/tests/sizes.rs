//! Joins are ordered by how many rows their tables have, without a command that collects anything
//! (AC-284), also by plans that were made when the tables had others (AC-285).

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::Client;
use pscale_gateway::Settings;
use server::Running;

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// Adds the ids from `from` to `to` to `table`.
fn add(c: &mut Client, table: &str, from: usize, to: usize) {
    for lo in (from..to).step_by(2_000) {
        let hi = to.min(lo + 2_000) - 1;
        let of = format!("generate_series({lo}, {hi}) i");
        rows(
            c,
            &format!("insert into {table} select i, 9999 - i % 10000 from {of}"),
        );
    }
}

/// Prepares the statement `p`.
fn prepare(c: &mut Client, sql: &str) {
    c.send(b'P', format!("p\0{sql}\0\0\0").as_bytes());
    c.send(b'S', &[]);
    c.until_ready();
}

/// What the statement `p` finds.
fn run(c: &mut Client) -> Vec<String> {
    c.send(b'B', b"\0p\0\0\0\0\0\0\0");
    c.send(b'E', b"\0\0\0\0\0");
    c.send(b'S', &[]);
    let a = c.until_ready();
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// Whether the rows of a join have their first column in order: a hash join gives the rows in the
/// order of the table that is not in the hash table.
fn in_order(rows: &[String]) -> bool {
    let of = |l: &String| {
        let digits = l.chars().skip_while(|c| !c.is_ascii_digit());
        let digits: String = digits.take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().unwrap()
    };
    let ids: Vec<u64> = rows.iter().map(of).collect();
    assert!(ids.len() > 100, "{}", ids.len());
    ids.is_sorted()
}

fn check(s: &Running) {
    let login = || Client::login(&s.addr, &[("database", "o")]).unwrap();
    let mut c = login();
    for t in ["a", "b"] {
        rows(
            &mut c,
            &format!("create table {t} (id int primary key, v int)"),
        );
    }
    add(&mut c, "a", 0, 20_000);
    add(&mut c, "b", 0, 1_500);
    // `v` counts down, so the tables' orders differ.
    let join = |first: &str, from: &str| format!("select {first}.id from {from} where a.v = b.v");
    prepare(&mut c, &join("a", "a, b"));
    let all = |c: &mut Client| {
        let from = ["a, b", "b, a"];
        [
            from.map(|from| in_order(&rows(c, &join("a", from)))),
            from.map(|from| in_order(&rows(c, &join("b", from)))),
            [in_order(&run(c)); 2],
        ]
    };
    assert_eq!(all(&mut c), [[true; 2], [false; 2], [true; 2]]);
    // The other one is the larger now, for this session and for a new one.
    add(&mut c, "b", 1_500, 90_000);
    std::thread::sleep(Duration::from_millis(4_100));
    assert_eq!(all(&mut c), [[false; 2], [true; 2], [false; 2]]);
    let mut d = login();
    prepare(&mut d, &join("a", "a, b"));
    assert_eq!(all(&mut d), [[false; 2], [true; 2], [false; 2]]);
    // What a transaction has not committed counts for itself alone.
    rows(&mut c, "create table e (id int primary key, v int)");
    add(&mut c, "e", 0, 1_500);
    rows(&mut c, "begin");
    add(&mut c, "e", 1_500, 60_000);
    let join = "select a.id from a, e where a.v = e.v";
    assert!(!in_order(&rows(&mut c, join)));
    assert!(in_order(&rows(&mut d, join)));
    rows(&mut c, "rollback");
    // Rows that lie elsewhere since a `TRUNCATE` are counted there.
    rows(&mut c, "truncate e");
    add(&mut c, "e", 0, 60_000);
    std::thread::sleep(Duration::from_millis(4_100));
    assert!(!in_order(&rows(&mut c, join)));
}

#[test]
fn joins_go_by_the_sizes_there_are() {
    check(&server::start(Settings::default()));
}

#[test]
fn also_of_rows_in_files() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 256 << 10;
    check(&server::start_on(
        server::over_files(store),
        Settings::default(),
    ));
}
