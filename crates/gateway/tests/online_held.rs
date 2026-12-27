//! `CREATE INDEX CONCURRENTLY` that is kept from its end by what others hold, and what they see of it.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::{Duration, Instant};

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

const WAITS: Duration = Duration::from_millis(300);

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// A server with a table of 5,000 rows, a session that may hold one of them, one that builds and another.
fn held() -> (Running, [Client; 3]) {
    let server = start(Settings::default());
    let mut all = [(); 3].map(|()| login(&server));
    all[0].query("create table t (a int primary key, b int, c int)");
    let sql = "insert into t select g, g, 0 from generate_series(1, 5000) g";
    assert_eq!(all[0].query(sql)[0], "done INSERT 0 5000");
    (server, all)
}

/// Holds the row 7 of `t`, so that the build of a unique index, which locks each row, doesn't come to its end.
fn hold(c: &mut Client) {
    c.query("begin");
    let got = c.query("select a from t where a = 7 for update");
    assert_eq!(got[2], "done SELECT 1");
}

/// Sends `sql`, which waits.
fn waits(c: &mut Client, sql: &str) {
    c.send(b'Q', &[sql.as_bytes(), &[0]].concat());
    assert!(!c.answers(WAITS), "{sql}");
}

fn is_valid(c: &mut Client) -> bool {
    let got = c.query("select indisvalid from pg_index where indexrelid = 'x'::regclass");
    match &*got[1] {
        "row t" => true,
        "row f" => false,
        _ => panic!("{got:?}"),
    }
}

fn plan(c: &mut Client, sql: &str) -> String {
    c.query(&format!("explain {sql}")).join("\n")
}

const FIND: &str = "select a from t where b = 4000";

fn has(answer: &[String], what: &str) {
    assert!(answer.iter().any(|l| l.contains(what)), "{answer:?}");
}

/// AC-661, AC-662, AC-663: while an index lacks entries, others write the table and keep it up to date, and
/// nobody finds rows by it.
#[test]
fn an_index_that_is_being_built_is_written_and_not_read() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    assert!(!is_valid(&mut c));
    let since = Instant::now();
    assert_eq!(
        c.query("update t set b = 9000 where a = 5")[0],
        "done UPDATE 1"
    );
    assert_eq!(
        c.query("insert into t values (5001, 5001, 0)")[0],
        "done INSERT 0 1"
    );
    assert!(since.elapsed() < Duration::from_secs(1));
    let taken = c.query("insert into t values (5002, 9000, 0)");
    has(
        &taken,
        "duplicate key value violates unique constraint \"x\"",
    );
    assert!(!plan(&mut c, FIND).contains("Index"));
    let refers = c.query("create table r (b int references t (b))");
    has(&refers, "| C 42830 |");
    holder.query("commit");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    assert!(is_valid(&mut c));
    assert!(
        plan(&mut c, FIND).contains("using x"),
        "{}",
        plan(&mut c, FIND)
    );
    assert_eq!(c.query(FIND)[1], "row 4000");
    assert_eq!(c.query("select a from t where b = 9000")[1], "row 5");
    assert_eq!(
        c.query("create table r (b int references t (b))")[0],
        "done CREATE TABLE"
    );
}

/// AC-661: a transaction that wrote the table and stays open keeps the build waiting, and nobody else.
#[test]
fn writers_do_not_wait_for_a_build_that_waits_for_one_of_them() {
    let (_server, [mut holder, mut b, mut c]) = held();
    holder.query("begin");
    holder.query("update t set b = -1 where a = 7");
    waits(&mut b, "create index concurrently x on t (b)");
    let since = Instant::now();
    let mut longest = Duration::ZERO;
    while since.elapsed() < Duration::from_secs(4) {
        let one = Instant::now();
        assert_eq!(
            c.query("update t set b = b + 1 where a = 9")[0],
            "done UPDATE 1"
        );
        longest = longest.max(one.elapsed());
    }
    // Half a second as it is built, and what a busy machine takes.
    assert!(longest < Duration::from_secs(1), "{longest:?}");
    assert!(!b.answers(Duration::from_millis(1)));
    holder.query("commit");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    assert_eq!(c.query("select a from t where b = -1")[1], "row 7");
}

/// AC-661: who writes now and then, so that steps grow to their largest, waits for one of them at most.
#[test]
fn a_writer_waits_for_no_more_than_a_step() {
    let (_server, [mut holder, mut b, mut c]) = held();
    let sql = "insert into t select g, g % 1000, 0 from generate_series(5001, 200000) g";
    assert_eq!(holder.query(sql)[0], "done INSERT 0 195000");
    let sql = "create index concurrently x on t (b)";
    b.send(b'Q', &[sql.as_bytes(), &[0]].concat());
    let (mut longest, mut writes) = (Duration::ZERO, 0);
    while !b.answers(Duration::from_millis(20)) {
        let one = Instant::now();
        let done = c.query("update t set b = -1 - b where a = 150000");
        assert_eq!(done[0], "done UPDATE 1");
        longest = longest.max(one.elapsed());
        writes += 1;
    }
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    assert!(writes > 1, "{writes} writes");
    // A quarter of a second and the commit, and what a busy machine takes.
    assert!(longest < Duration::from_secs(1), "{longest:?}");
    let at = if writes % 2 == 1 { -1 } else { 0 };
    let find = format!("select a from t where b = {at} and a = 150000");
    assert!(plan(&mut c, "select a from t where b = -1").contains("using x"));
    assert_eq!(c.query(&find)[1], "row 150000");
}

/// AC-664: what is cancelled leaves an index that is kept up to date and not read, and can be dropped.
#[test]
fn a_build_that_is_cancelled_leaves_an_invalid_index() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    b.cancel();
    has(&b.until_ready(), "| C 57014 |");
    holder.query("commit");
    assert!(!is_valid(&mut c));
    assert!(!plan(&mut c, FIND).contains("Index"));
    assert_eq!(
        c.query("insert into t values (5001, 9000, 0)")[0],
        "done INSERT 0 1"
    );
    has(
        &c.query("insert into t values (5002, 9000, 0)"),
        "| C 23505 |",
    );
    has(&c.query("create index x on t (b)"), "| C 42P07 |");
    assert_eq!(c.query("drop index x")[0], "done DROP INDEX");
    assert_eq!(
        b.query("create unique index concurrently x on t (b)")[0],
        "done CREATE INDEX"
    );
    assert!(is_valid(&mut c));
}

/// AC-664: a build that is lost with its rows' table emptied is whole again, as every entry is made anew.
#[test]
fn an_invalid_index_that_is_made_anew_is_valid() {
    let (_server, [mut holder, mut b, mut c]) = held();
    for sql in ["alter table t alter b type bigint", "truncate t"] {
        hold(&mut holder);
        waits(&mut b, "create unique index concurrently x on t (b)");
        b.cancel();
        b.until_ready();
        holder.query("commit");
        assert!(!is_valid(&mut c));
        c.query(sql);
        assert!(is_valid(&mut c), "{sql}");
        assert_eq!(c.query("drop index x")[0], "done DROP INDEX");
    }
}

/// Who only locks a row writes no entry: an index that is not unique doesn't wait for that.
#[test]
fn a_row_that_is_locked_keeps_no_build_waiting() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    let made = b.query("create index concurrently x on t (b)");
    assert_eq!(made[0], "done CREATE INDEX");
    let change = holder.query("update t set b = -1 where a = 7");
    assert_eq!(change[0], "done UPDATE 1");
    holder.query("commit");
    assert!(plan(&mut c, FIND).contains("using x"));
    assert_eq!(c.query("select a from t where b = 7")[1], "done SELECT 0");
    assert_eq!(c.query("select a from t where b = -1")[1], "row 7");
}

/// AC-662: a snapshot from before the end of the build sees rows that have no entry.
#[test]
fn an_older_snapshot_does_not_use_the_index() {
    let (_server, [mut old, mut b, mut c]) = held();
    old.query("begin isolation level repeatable read");
    old.query("select 1 from pg_class limit 1");
    c.query("update t set b = -1 where a = 4000");
    assert_eq!(
        b.query("create index concurrently x on t (b)")[0],
        "done CREATE INDEX"
    );
    assert!(plan(&mut c, FIND).contains("using x"));
    assert_eq!(old.query(FIND)[1], "row 4000");
    assert_eq!(c.query(FIND)[1], "done SELECT 0");
    old.query("commit");
    assert_eq!(old.query(FIND)[1], "done SELECT 0");
}

/// AC-662: so does one from before the last row had its entry, though the index was there already.
#[test]
fn a_snapshot_from_within_the_build_does_not_use_the_index() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    c.query("begin isolation level repeatable read");
    c.query("select 1 from pg_class limit 1");
    holder.query("update t set b = -1 where a = 7");
    holder.query("commit");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    let find = "select a from t where b = 7";
    assert!(plan(&mut b, find).contains("using x"));
    assert_eq!(c.query(find)[1], "row 7");
    c.query("commit");
    assert_eq!(c.query(find)[1], "done SELECT 0");
}

/// AC-662: an invalid index of a partition is no part of its parent's.
#[test]
fn an_invalid_index_is_not_attached() {
    let server = start(Settings::default());
    let [mut holder, mut b, mut c] = [(); 3].map(|()| login(&server));
    c.query("create table p (a int primary key, b int) partition by hash (a)");
    c.query("create table t partition of p for values with (modulus 1, remainder 0)");
    c.query("insert into t select g, g from generate_series(1, 100) g");
    c.query("create index whole on only p (b)");
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    b.cancel();
    b.until_ready();
    holder.query("commit");
    has(
        &c.query("alter index whole attach partition x"),
        "| C 55000 |",
    );
    // One is made beside it.
    assert_eq!(c.query("create index on p (b)")[0], "done CREATE INDEX");
    let got =
        c.query("select count(*) from pg_index where indrelid = 't'::regclass and indisvalid");
    assert_eq!(got[1], "row 2");
}

/// AC-660, AC-663: a row may get the key of one that has no entry yet, and keeps its entry when that one
/// changes.
#[test]
fn an_entry_of_another_row_is_left_alone() {
    let (_server, [mut holder, mut b, mut c]) = held();
    for change in [
        "update t set b = -1 where a = 7",
        "delete from t where a = 7",
    ] {
        hold(&mut holder);
        waits(&mut b, "create unique index concurrently x on t (b)");
        // Its own row has its entry, which goes.
        assert_eq!(
            c.query("update t set b = 7 where a = 4")[0],
            "done UPDATE 1"
        );
        // Moved with its key, it would be the second that has it.
        holder.query("savepoint s");
        has(
            &holder.query("update t set a = -7 where a = 7"),
            "| C 23505 |",
        );
        holder.query("rollback to s");
        holder.query(change);
        holder.query("commit");
        assert_eq!(b.until_ready()[0], "done CREATE INDEX");
        assert!(plan(&mut c, "select a from t where b = 7").contains("using x"));
        assert_eq!(c.query("select a from t where b = 7")[1], "row 4");
        assert_eq!(c.query("select a from t where b = 4")[1], "done SELECT 0");
        c.query("drop index x");
        c.query("delete from t where a in (4, 7)");
        c.query("insert into t values (4, 4, 0), (7, 7, 0)");
    }
}

/// AC-661: neither a name that another transaction takes nor an entry that it writes makes writers wait long.
#[test]
fn what_the_build_waits_for_is_not_waited_for_with_locks_held() {
    let (server, [mut holder, mut b, mut c]) = held();
    let mut longest = |sql: &str, what: &str| {
        let since = Instant::now();
        let mut longest = Duration::ZERO;
        while since.elapsed() < Duration::from_secs(3) {
            let one = Instant::now();
            assert_eq!(c.query(sql)[0], what);
            longest = longest.max(one.elapsed());
        }
        assert!(longest < Duration::from_millis(600), "{longest:?}");
    };
    holder.query("begin");
    holder.query("create table x (z int)");
    waits(&mut b, "create unique index concurrently x on t (b)");
    longest("update t set c = c + 1 where a = 9", "done UPDATE 1");
    holder.query("rollback");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    b.query("drop index x");
    // The entry of row 7 meets another of its key, which may stay.
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    let mut other = login(&server);
    other.query("begin");
    has(
        &other.query("insert into t values (6000, 7, 0)"),
        "done INSERT 0 1",
    );
    holder.query("commit");
    assert!(!b.answers(WAITS));
    longest("update t set c = c + 1 where a = 7", "done UPDATE 1");
    other.query("rollback");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
}

/// A batch that ends with a key that another transaction writes leaves nobody in its way.
#[test]
fn a_build_leaves_no_place_in_a_queue() {
    let (server, [mut holder, mut b, mut c]) = held();
    // The third batch ends with row 3072.
    holder.query("begin");
    holder.query("select a from t where a <= 1100 for update");
    waits(&mut b, "create unique index concurrently x on t (b)");
    let mut other = login(&server);
    other.query("begin");
    for a in [2048, 3072, 4096, 5000] {
        let sql = format!("insert into t values ({a} + 10000, {a}, 0)");
        has(&other.query(&sql), "done INSERT 0 1");
    }
    holder.query("commit");
    assert!(!b.answers(Duration::from_secs(2)));
    other.query("rollback");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
    c.query("set statement_timeout = '5s'");
    for a in [2048, 3072, 4096, 5000] {
        let sql = format!("update t set b = -b where a = {a}");
        assert_eq!(c.query(&sql)[0], "done UPDATE 1");
    }
}

/// AC-665: rows that lie elsewhere from now on are not those that the build knows.
#[test]
fn a_table_that_is_written_anew_ends_the_build() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    waits(&mut c, "alter table t alter c type real");
    holder.query("commit");
    assert_eq!(c.until_ready()[0], "done ALTER TABLE");
    let end = b.until_ready();
    // Else it came to its end before.
    if end[0] != "done CREATE INDEX" {
        has(&end, "| C 55000 |");
        assert!(!is_valid(&mut c));
    }
    c.query("update t set b = 6000 where a = 7");
    assert_eq!(c.query("select a from t where b = 7")[1], "done SELECT 0");
}

/// Who changes a row that has no entry doesn't wait for another that takes its key.
#[test]
fn an_entry_of_another_row_is_not_waited_for() {
    let (_server, [mut holder, mut b, mut c]) = held();
    hold(&mut holder);
    waits(&mut b, "create unique index concurrently x on t (b)");
    c.query("begin");
    assert_eq!(
        c.query("update t set b = 7 where a = 4")[0],
        "done UPDATE 1"
    );
    holder.send(b'Q', b"update t set b = -1 where a = 7\0");
    assert!(holder.answers(Duration::from_secs(5)));
    assert_eq!(holder.until_ready()[0], "done UPDATE 1");
    holder.query("commit");
    c.query("commit");
    assert_eq!(b.until_ready()[0], "done CREATE INDEX");
}

#[test]
fn a_build_waits_no_longer_than_the_session_does() {
    let (_server, [mut holder, mut b, _]) = held();
    holder.query("begin");
    holder.query("update t set b = -1 where a = 7");
    for (limit, least) in [("200ms", 200), ("1500ms", 1500)] {
        b.query(&format!("set lock_timeout = '{limit}'"));
        let since = Instant::now();
        has(
            &b.query("create index concurrently x on t (b)"),
            "| C 55P03 |",
        );
        let took = since.elapsed();
        assert!(took >= Duration::from_millis(least) && took < Duration::from_millis(least + 700));
    }
    // It gives up the table's lock again and again while it waits for the name: that is one wait.
    holder.query("rollback");
    holder.query("begin");
    holder.query("create table x (z int)");
    b.query("set lock_timeout = '1s'");
    let since = Instant::now();
    has(
        &b.query("create index concurrently x on t (b)"),
        "| C 55P03 |",
    );
    let took = since.elapsed();
    assert!(
        took >= Duration::from_secs(1) && took < Duration::from_millis(1700),
        "{took:?}"
    );
}
