//! Tables placed in groups by their definitions, and waits for locks in groups that other nodes
//! lead, as clients see them.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::thread;
use std::time::Duration;

use client::Client;
use nodes::Nodes;

fn done(c: &mut Client, sql: &str) {
    let answer = c.query(sql);
    assert!(answer[0].starts_with("done"), "{sql}: {answer:?}");
}

/// `sql` fails with `code`, and says `says`.
fn fails(c: &mut Client, sql: &str, code: &str, says: &str) {
    let answer = c.query(sql);
    let e = answer.iter().find(|l| l.starts_with("error"));
    let e = e.unwrap_or_else(|| panic!("{sql}: {answer:?}"));
    assert!(e.contains(code) && e.contains(says), "{sql}: {e}");
}

#[test]
fn a_table_lies_in_the_group_it_names() {
    let nodes = Nodes::spread("tables-named");
    let mut c = nodes.client_of(2, "o");
    for g in 1..=3 {
        done(
            &mut c,
            &format!("create table t{g} (a int primary key) with (pscale.group = {g})"),
        );
        done(&mut c, &format!("insert into t{g} values ({g})"));
    }
    let answer = c.query("select t1.a, t2.a, t3.a from t1, t2, t3");
    assert_eq!(answer[1], "row 1 | 2 | 3", "{answer:?}");
    let no = "create table n (a int) with (pscale.group = 9)";
    fails(&mut c, no, "C 22023", "the server has no group 9");
    // One that is not spread has its anchor only, and is made after one that is.
    let mut p = nodes.client(3);
    done(&mut p, "create database one with anchor = 2");
    let mut c = nodes.client_of(3, "one");
    let there = "create table a (a int) with (pscale.group = 2)";
    done(&mut c, there);
    let not = "create table b (a int) with (pscale.group = 3)";
    let says = "the database is not spread over groups";
    fails(&mut c, not, "C 22023", says);
    done(&mut c, "insert into a values (1)");
}

#[test]
fn a_snapshot_is_the_same_through_every_node_and_in_every_group() {
    let nodes = Nodes::spread("tables-exported");
    let mut c = nodes.client_of(1, "o");
    for g in 1..=3 {
        let table = format!("create table t{g} (a int primary key, n int)");
        done(&mut c, &format!("{table} with (pscale.group = {g})"));
        done(&mut c, &format!("insert into t{g} values (1, 0)"));
    }
    let mut a = nodes.client_of(2, "o");
    done(&mut a, "begin isolation level repeatable read, read only");
    let said = a.query("select pg_export_snapshot()");
    let id = said[1].strip_prefix("row ").unwrap();
    let sum = "select t1.n, t2.n, t3.n from t1, t2, t3";
    for n in 0..5 {
        for modes in ["repeatable read", "repeatable read, read only"] {
            let mut b = nodes.client_of(1 + n % 3, "o");
            done(&mut b, &format!("begin isolation level {modes}"));
            done(&mut b, &format!("set transaction snapshot '{id}'"));
            // It need not have been read by the first one.
            assert_eq!(b.query(sum)[1], "row 0 | 0 | 0", "{n}, {modes}");
            done(&mut b, "commit");
        }
        let all = (1..=3).map(|g| format!("update t{g} set n = n + 1"));
        done(&mut c, "begin");
        all.for_each(|sql| done(&mut c, &sql));
        done(&mut c, "commit");
    }
    assert_eq!(a.query(sum)[1], "row 0 | 0 | 0");
}

#[test]
fn a_wait_in_another_group_ends_as_one_in_its_own_does() {
    let nodes = Nodes::spread("tables-waits");
    let mut a = nodes.client_of(1, "o");
    for g in 2..=3 {
        done(
            &mut a,
            &format!("create table t{g} (a int primary key, n int) with (pscale.group = {g})"),
        );
        done(&mut a, &format!("insert into t{g} values (1, 0)"));
    }
    let mut b = nodes.client_of(3, "o");
    let (two, three) = ("update t2 set n = n + 1", "update t3 set n = n + 1");
    // lock_timeout.
    done(&mut a, "begin");
    done(&mut a, two);
    done(&mut b, "set lock_timeout = '50ms'");
    fails(&mut b, two, "C 55P03", "lock timeout");
    done(&mut b, "reset lock_timeout");
    // A cancel.
    let waits = |mut c: Client, sql: &str| {
        c.send(b'Q', format!("{sql}\0").as_bytes());
        assert!(!c.answers(Duration::from_millis(100)), "{sql} waits");
        c
    };
    let mut b = waits(b, two);
    b.cancel();
    let answer = b.until_ready();
    assert!(answer[0].contains("C 57014"), "{answer:?}");
    // The lock.
    let mut b = waits(b, two);
    done(&mut a, "commit");
    assert_eq!(b.until_ready(), ["done UPDATE 1", "ready I"]);
    // A deadlock between tables that two nodes have: one of the two goes on.
    done(&mut a, "begin");
    done(&mut b, "begin");
    done(&mut a, two);
    done(&mut b, three);
    let mut b = waits(b, two);
    let a = thread::spawn(move || (a.query(three), a));
    let theirs = b.until_ready();
    let (ours, mut a) = a.join().unwrap();
    let failed = [&ours, &theirs].map(|x| x[0].contains("C 40P01"));
    assert!(failed[0] != failed[1], "{ours:?} {theirs:?}");
    a.query("commit");
    b.query("commit");
    // One table got one more of each of the two transactions that committed.
    let answer = a.query("select t2.n, t3.n from t2, t3");
    assert_eq!(answer[1], "row 3 | 1", "{answer:?}");
    // No queue has an entry left: this waits for nobody.
    done(&mut b, "set lock_timeout = '1ms'");
    done(&mut b, two);
    done(&mut b, three);
}

#[test]
fn helpers_change_no_answer_over_tables_in_several_groups() {
    let nodes = Nodes::spread("tables-helped");
    let mut c = nodes.client_of(1, "o");
    const ROWS: usize = 60_000;
    for g in 1..=3 {
        let table = format!("create table t{g} (a int primary key, b int)");
        done(&mut c, &format!("{table} with (pscale.group = {g})"));
        for from in (0..ROWS).step_by(10_000) {
            let rows: Vec<String> = (from..from + 10_000)
                .map(|i| format!("({i}, {})", i % 1_000))
                .collect();
            let rows = rows.join(",");
            done(&mut c, &format!("insert into t{g} values {rows}"));
        }
    }
    let mut alone = nodes.client_of(1, "o");
    done(&mut alone, "set max_parallel_workers_per_gather = 0");
    for g in 1..=3 {
        for sql in [
            format!("select a, b from t{g} where b < 5"),
            format!("select b, count(*), sum(a) from t{g} group by b"),
            format!(
                "select count(*), sum(x.a + y.a) from t{g} x join t{} y on x.a = y.a",
                g % 3 + 1
            ),
        ] {
            let answer = alone.query(&sql);
            assert!(
                answer.len() > 2 && answer.last().unwrap() == "ready I",
                "{sql}"
            );
            assert!(c.query(&sql) == answer, "{sql}");
        }
    }
}

#[test]
fn rows_on_their_way_from_another_node_are_the_statements_to_pay_for() {
    // A server that has a group which another node than the catalog's leads.
    let (nodes, far) = (0..30)
        .find_map(|i| {
            let nodes = Nodes::spread_with(
                &format!("tables-memory{i}"),
                Some(120 << 10),
                pscale_catalog::Unnamed::InTurn,
            );
            let far = (2..=3).find(|g| nodes.leader_of(*g) != nodes.leader())?;
            Some((nodes, far))
        })
        .unwrap();
    let mut c = nodes.client_of(1, "o");
    for g in [1, far] {
        let table = format!("create table t{g} (a int primary key, b text)");
        done(&mut c, &format!("{table} with (pscale.group = {g})"));
        for i in 0..6 {
            let row = |n| format!("({}, '{}')", i * 40 + n, "x".repeat(1_000));
            let rows: Vec<String> = (0..40).map(row).collect();
            done(
                &mut c,
                &format!("insert into t{g} values {}", rows.join(",")),
            );
        }
    }
    let count = |g| format!("select count(*) from t{g} where b <> 'y'");
    assert_eq!(c.query(&count(1))[1], "row 240");
    // Counted where the rows are, only the count comes.
    assert_eq!(c.query(&count(far))[1], "row 240");
    // One chunk is worked on while the next is on its way.
    done(&mut c, "set pscale.fragments = off");
    fails(&mut c, &count(far), "C 53200", "out of memory");
    let first = c.query(&format!(
        "select a from t{far} where a < 40 order by a limit 1"
    ));
    assert_eq!(first[1], "row 0", "{first:?}");
}

/// Prepares `sqls` as `s0`, `s1` and so on.
fn prepare(c: &mut Client, sqls: &[&str]) {
    for (i, sql) in sqls.iter().enumerate() {
        c.send(b'P', format!("s{i}\0{sql}\0\0\0").as_bytes());
        c.send(b'S', b"");
        assert!(c.until_ready()[0].starts_with("parse"));
    }
}

/// Asks for statement `s{i}` with the one parameter `value`.
fn ask(c: &mut Client, i: usize, value: i32) {
    let value = value.to_string();
    let mut b = format!("\0s{i}\0\0\0\0\u{1}").into_bytes();
    b.extend_from_slice(&(value.len() as u32).to_be_bytes());
    b.extend_from_slice(value.as_bytes());
    b.extend_from_slice(&[0, 0]);
    c.send(b'B', &b);
    c.send(b'E', &[0; 5]);
    c.send(b'S', b"");
}

fn run(c: &mut Client, i: usize, value: i32) -> Vec<String> {
    ask(c, i, value);
    answer(c)
}

/// What came between the end of `Bind` and that of `Sync`.
fn answer(c: &mut Client) -> Vec<String> {
    let mut all = c.until_ready();
    all.pop();
    all.split_off(1)
}

/// A prepared statement that begins with one row by its key asks for it early: it must see what it
/// would see after its table's lock.
#[test]
fn a_prepared_statement_of_one_row_sees_what_was_there_once_its_table_was_locked() {
    let nodes = Nodes::spread("tables-prepared");
    let leads = nodes.leader_of(1);
    let mut c = nodes.client_of(leads, "o");
    done(
        &mut c,
        "create table t (a int primary key, b int, n int) with (pscale.group = 2)",
    );
    done(&mut c, "create index i on t (b)");
    done(&mut c, "insert into t values (1, 1, 0)");
    let mut w = nodes.client_of(leads, "o");
    let add = "update t set n = n + 1 where a = $1 and b = 5";
    let see = "select b, n from t where a = $1";
    let other = "update t set n = (select max(b) from t where a = 2) where a = $1";
    prepare(&mut w, &[add, see, "delete from t where a = $1", other]);
    assert_eq!(run(&mut w, 0, 1), ["done UPDATE 0"]);
    // Another row of the table is not the one that was asked for.
    done(&mut c, "insert into t values (2, 7, 0)");
    assert_eq!(run(&mut w, 3, 1), ["done UPDATE 1"]);
    assert_eq!(run(&mut w, 1, 1), ["row 1 | 7", "done SELECT 1"]);
    done(&mut c, "update t set n = 0 where a = 1");

    // The one before it in the queue for the table waits for a commit, and changes nothing.
    done(&mut c, "begin");
    done(&mut c, "update t set b = 5 where a = 1");
    let mut d = nodes.client_of(leads, "o");
    d.send(b'Q', b"create index if not exists i on t (b)\0");
    assert!(!d.answers(Duration::from_millis(300)));
    ask(&mut w, 0, 1);
    assert!(!w.answers(Duration::from_millis(300)));
    done(&mut c, "commit");
    let made = d.until_ready();
    assert!(made.iter().any(|l| l.starts_with("done")), "{made:?}");
    assert_eq!(answer(&mut w), ["done UPDATE 1"]);

    // Its own writes, and one undone.
    done(&mut w, "begin");
    assert_eq!(run(&mut w, 0, 1), ["done UPDATE 1"]);
    done(&mut w, "savepoint s");
    assert_eq!(run(&mut w, 0, 1), ["done UPDATE 1"]);
    assert_eq!(run(&mut w, 1, 1), ["row 5 | 3", "done SELECT 1"]);
    done(&mut w, "rollback to s");
    assert_eq!(run(&mut w, 1, 1), ["row 5 | 2", "done SELECT 1"]);
    done(&mut w, "commit");

    // The table is another by now.
    done(&mut c, "create index j on t (n)");
    assert_eq!(run(&mut w, 0, 1), ["done UPDATE 1"]);
    let by = c.query("select a from t where n = 3");
    assert_eq!(by[1], "row 1", "{by:?}");
    assert_eq!(run(&mut w, 2, 1), ["done DELETE 1"]);
    assert_eq!(run(&mut w, 1, 1), ["done SELECT 0"]);
}

/// The node that leads a table's group goes down inside a transaction: the client hears `40001`, its
/// session goes on, and what the transaction wrote and locked there is gone.
#[test]
fn a_block_whose_table_lost_its_node_fails_and_the_session_goes_on() {
    let mut nodes = Nodes::spread("tables-lost");
    let mut c = nodes.client_of(1, "o");
    for g in 1..=3 {
        let sql = format!("create table t{g} (n int) with (pscale.group = {g})");
        done(&mut c, &sql);
        done(&mut c, &format!("insert into t{g} values (0)"));
    }
    // Another node leads it than the database.
    let (g, theirs) = (0..20)
        .find_map(|_| {
            let home = nodes.leader_of(1);
            let found = (2..=3).map(|g| (g, nodes.leader_of(g)));
            let found = found.into_iter().find(|(_, n)| *n != home);
            if found.is_none() {
                nodes.stop(home);
                nodes.leader_of(1);
                nodes.start(home);
            }
            found
        })
        .expect("groups led by two nodes");
    let mut c = nodes.client_of(nodes.leader_of(1), "o");
    done(&mut c, "begin");
    done(&mut c, "update t1 set n = n + 1");
    done(&mut c, &format!("update t{g} set n = n + 1"));
    nodes.stop(theirs);
    let next = format!("update t{g} set n = n + 1");
    fails(&mut c, &next, "C 40001", "");
    fails(&mut c, &next, "C 25P02", "");
    let answer = c.query("commit");
    assert_eq!(answer, ["done ROLLBACK", "ready I"]);
    nodes.leader_of(g);
    done(&mut c, "set lock_timeout = '10s'");
    // Until this node has heard who leads now, the statement fails as the one before did.
    let start = std::time::Instant::now();
    while !c.query(&next)[0].starts_with("done") {
        assert!(start.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_millis(20));
    }
    let answer = c.query(&format!("select t1.n, t{g}.n from t1, t{g}"));
    assert_eq!(answer[1], "row 0 | 1", "{answer:?}");
}
