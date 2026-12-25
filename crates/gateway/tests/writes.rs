//! Writes of several rows where one of them needs more than the usual answer: files that answer
//! late, row ids that are taken, names that mean another table.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::Client;
use pscale_blob::Faults;
use pscale_gateway::Settings;
use pscale_sim::{Clock, SimTime};

fn login(server: &server::Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// The rows of `sql`, or its error.
fn ask(c: &mut Client, sql: &str) -> String {
    let answer = c.query(sql);
    if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
        return e.clone();
    }
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    rows.collect::<Vec<_>>().join("; ")
}

/// An insert reads the files for keys that memory does not know: it stops when it is asked to,
/// and holds nothing.
#[test]
fn a_timeout_ends_a_list_that_waits_for_files() {
    let mut cell = server::cell::Cell::default();
    let store = cell.open(server::cell::small());
    let server = server::start_on(store.clone(), Settings::default());
    let mut c = login(&server);
    ask(&mut c, "create table t (k int primary key, s text)");
    ask(&mut c, "create table n (i int primary key)");
    let nine = "values (0),(1),(2),(3),(4),(5),(6),(7),(8),(9)";
    assert_eq!(ask(&mut c, &format!("insert into n {nine}")), "");
    let rows = "select a.i * 100 + b.i * 10 + c.i as x from n a, n b, n c";
    let fill = format!("insert into t select x * 2, repeat('x', 100) from ({rows}) r");
    assert_eq!(ask(&mut c, &fill), "");
    let folded = (0..4_000).any(|_| {
        std::thread::sleep(Duration::from_millis(5));
        store.memory_bytes().unwrap() <= 2_000
    });
    assert!(folded, "never folded");
    drop((c, server, store));
    // A new process: nothing of the files is in memory but what is read from here on, which is
    // the catalog and `n`.
    let store = cell.open(server::cell::small());
    let server = server::start_on(store, Settings::default());
    let (mut c, mut other) = (login(&server), login(&server));
    for c in [&mut c, &mut other] {
        assert_eq!(
            ask(c, "insert into t select -1, 'y' from n where i > 9"),
            ""
        );
        assert_eq!(ask(c, "select count(*) from n"), "10");
    }
    assert_eq!(ask(&mut c, "set statement_timeout = 300"), "");
    cell.objects.set_faults(Faults {
        latency: Duration::from_millis(1_900),
        ..Faults::NONE
    });
    let more = format!("insert into t select x * 20 + 1, 'y' from ({rows}) r where x < 100");
    c.send(b'Q', format!("{more}\0").as_bytes());
    assert!(
        c.answers(Duration::from_millis(1_200)),
        "it waits for the file"
    );
    let got = c.until_ready().join("; ");
    assert!(got.contains("57014"), "{got}");
    cell.objects.set_faults(Faults::NONE);
    assert_eq!(ask(&mut other, "set lock_timeout = 5000"), "");
    assert_eq!(ask(&mut other, &more), "", "no lock is left");
    assert_eq!(ask(&mut other, "select count(*) from t"), "1100");
}

/// A clock that stands still, as one that was set back before every restart.
struct Still;

impl Clock for Still {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(1)
    }
}

/// The ids of rows without a primary key begin anew after such a restart: each that is taken is
/// passed over, and the row's index entries are written once, for the id it gets.
#[test]
fn a_row_whose_id_is_taken_gets_the_next() {
    let store = server::common::open(&server::common::Disk::default());
    let start = || server::start_at(store.clone(), Settings::default(), 2, Still);
    let server = start();
    let mut c = login(&server);
    ask(&mut c, "create table t (a int, b int)");
    ask(&mut c, "create unique index on t (a)");
    ask(&mut c, "create index on t (b)");
    let first = "insert into t values (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)";
    assert_eq!(ask(&mut c, first), "");
    drop((c, server));
    let server = start();
    let mut c = login(&server);
    assert_eq!(
        ask(&mut c, "insert into t values (6, 6), (7, 7) returning a, b"),
        "6 | 6; 7 | 7"
    );
    let taken = ask(&mut c, "insert into t values (8, 8), (7, 9)");
    assert!(
        taken.contains("23505") && taken.contains("(a)=(7)"),
        "{taken}"
    );
    drop((c, server));
    let server = start();
    let mut c = login(&server);
    // The first of a list, and one whose unique entry is taken after its id was.
    let taken = ask(&mut c, "insert into t values (3, 9)");
    assert!(
        taken.contains("23505") && taken.contains("(a)=(3)"),
        "{taken}"
    );
    assert_eq!(ask(&mut c, "insert into t values (8, 8)"), "");
    let all = "1; 2; 3; 4; 5; 6; 7; 8";
    assert_eq!(
        ask(&mut c, "select a from t where b + 0 > 0 order by a"),
        all
    );
    for v in 1..=8 {
        for column in ["a", "b"] {
            let by_index = format!("select b from t where {column} = {v}");
            assert_eq!(ask(&mut c, &by_index), v.to_string());
        }
    }
}

/// The same where the keys of `ON CONFLICT` come before the row: they lead to where the row is then.
#[test]
fn a_row_that_met_no_other_gets_the_next_id_too() {
    let store = server::common::open(&server::common::Disk::default());
    let start = || server::start_at(store.clone(), Settings::default(), 2, Still);
    let server = start();
    let mut c = login(&server);
    ask(&mut c, "create table t (a int, b int)");
    ask(&mut c, "create unique index on t (a)");
    ask(&mut c, "create unique index on t (b)");
    let first = "insert into t values (1, 1), (2, 2), (3, 3)";
    assert_eq!(ask(&mut c, first), "");
    drop((c, server));
    let server = start();
    let mut c = login(&server);
    let sql = "insert into t values (4, 4), (2, 9), (5, 1), (6, 6) on conflict do nothing \
               returning a, b";
    assert_eq!(ask(&mut c, sql), "4 | 4; 6 | 6");
    drop((c, server));
    let server = start();
    let mut c = login(&server);
    let sql = "insert into t values (7, 7), (2, 0), (8, 8) on conflict (a) \
               do update set b = t.b + 100 returning a, b";
    assert_eq!(ask(&mut c, sql), "7 | 7; 2 | 102; 8 | 8");
    let all = ask(&mut c, "select a from t where b + 0 > 0 order by a");
    assert_eq!(all, "1; 2; 3; 4; 6; 7; 8");
    for (a, b) in [(1, 1), (2, 102), (3, 3), (4, 4), (6, 6), (7, 7), (8, 8)] {
        let row = format!("{a} | {b}");
        for by in [format!("a = {a}"), format!("b = {b}")] {
            let sql = format!("select a, b from t where {by}");
            assert_eq!(ask(&mut c, &sql), row);
        }
    }
    for free in ["a = 5", "b = 9", "b = 2"] {
        let sql = format!("select a, b from t where {free}");
        assert_eq!(ask(&mut c, &sql), "");
    }
}

/// A prepared write is about the table its name means now: the one it meant before is not even
/// locked, or this would wait for whoever drops it.
#[test]
fn a_write_prepared_under_another_search_path_leaves_its_table_alone() {
    let server = server::start(Settings::default());
    let (mut a, mut b) = (login(&server), login(&server));
    assert_eq!(ask(&mut a, "create table t (k int)"), "");
    a.send(b'P', b"w\0insert into t values (1)\0\0\0");
    a.send(b'S', b"");
    a.until_ready();
    assert_eq!(ask(&mut a, "set lock_timeout = 2000"), "");
    assert_eq!(ask(&mut a, "set search_path = nowhere"), "");
    assert_eq!(ask(&mut b, "begin; drop table t"), "");
    a.send(b'B', b"\0w\0\0\0\0\0\0\0");
    a.send(b'E', &[0; 5]);
    a.send(b'S', b"");
    let answer = a.until_ready().join("; ");
    assert!(answer.contains("42P01"), "{answer}");
    assert_eq!(ask(&mut b, "commit"), "");
}

/// With one snapshot for the transaction a prepared write takes it first, as Postgres does, and
/// then waits for its table: what whoever held that changed meanwhile fails it.
#[test]
fn a_prepared_write_with_one_snapshot_looks_before_it_waits_for_its_table() {
    let server = server::start(Settings::default());
    let (mut a, mut b) = (login(&server), login(&server));
    let made = "create table t (k int primary key, v int); insert into t values (1, 0)";
    assert_eq!(ask(&mut a, made), "");
    a.send(b'P', b"w\0update t set v = v + 1 where k = 1\0\0\0");
    a.send(b'S', b"");
    a.until_ready();
    // Whether it waits already nobody says, so it gets longer each time.
    let fails = (0..10).any(|i| {
        let begin = "begin isolation level repeatable read";
        assert_eq!(ask(&mut a, begin), "");
        let held = format!("begin; create index i{i} on t (v); update t set v = {i} where k = 1");
        assert_eq!(ask(&mut b, &held), "");
        a.send(b'B', b"\0w\0\0\0\0\0\0\0");
        a.send(b'E', &[0; 5]);
        a.send(b'S', b"");
        std::thread::sleep(Duration::from_millis(10 << i));
        assert_eq!(ask(&mut b, "commit"), "");
        let answer = a.until_ready().join("; ");
        ask(&mut a, "rollback");
        answer.contains("40001")
    });
    assert!(fails, "it saw what was committed while it waited");
}

/// A `CHECK` tests the values that are stored, not others computed for it alone.
#[test]
fn a_check_and_the_row_have_one_random_value() {
    let server = server::start(Settings::default());
    let mut c = login(&server);
    let made = "create table r (id int primary key, a float8 check (a < 0.5))";
    assert_eq!(ask(&mut c, made), "");
    let mut refused = 0;
    for i in 0..60 {
        let r = ask(&mut c, &format!("insert into r values ({i}, random())"));
        refused += usize::from(r.contains("r_a_check"));
        let r = ask(&mut c, &format!("update r set a = random() where id = {i}"));
        refused += usize::from(r.contains("r_a_check"));
        assert_eq!(ask(&mut c, "select a from r where a >= 0.5"), "");
    }
    assert!((10..110).contains(&refused), "{refused}");
}
