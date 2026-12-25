//! `ALTER TABLE` beside writers: no row is ever in the table that a constraint of it forbids, and
//! every statement answers for one form of the table.

#[path = "support/altered.rs"]
mod altered;
#[path = "support/client.rs"]
mod client;
#[path = "support/rewritten.rs"]
mod rewritten;
#[path = "support/server.rs"]
mod server;

use altered::{LEVELS, done, state};
use client::Client;
use pscale_gateway::Settings;

fn sessions(n: usize) -> (Vec<Client>, server::Running) {
    let server = server::start(Settings::default());
    let login = |_| Client::login(&server.addr, &[("database", "o")]).unwrap();
    ((0..n).map(login).collect(), server)
}

#[test]
fn no_row_slips_past_a_constraint_that_is_added() {
    let (all, _server) = sessions(5);
    altered::no_row_slips_past_a_constraint(all, "", 60);
}

#[test]
fn no_value_moves_when_a_column_changes() {
    let (all, _server) = sessions(4);
    altered::no_value_moves_when_a_column_changes(all, "", 45);
}

#[test]
fn every_row_has_an_added_column() {
    let (all, _server) = sessions(4);
    altered::every_row_has_an_added_column(all, "", 50);
}

#[test]
fn no_row_is_lost_or_doubled() {
    let (all, _server) = sessions(4);
    rewritten::no_row_is_lost_or_doubled(all, "", 30);
}

/// Who reads one snapshot is refused the rows that were stored anew since, and no others. Postgres
/// shows such a reader an empty table.
#[test]
fn a_snapshot_is_refused_what_was_stored_anew() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    done(&mut ddl, "create table u (a int primary key)");
    done(&mut ddl, "insert into u values (1)");
    for level in &LEVELS[1..] {
        for change in [
            "alter table t alter b type text",
            "alter table t drop constraint t_pkey",
            "alter table t drop constraint t_pkey, add primary key (b)",
        ] {
            done(&mut ddl, "create table t (a int primary key, b int unique)");
            done(&mut ddl, "insert into t values (1, 10), (2, 20)");
            done(&mut c, &format!("begin isolation level {level}"));
            done(&mut c, "select from u");
            done(&mut ddl, change);
            done(&mut c, "savepoint s");
            for sql in [
                "select * from t",
                "select a from t where a = 1",
                "select b from t where b = '10'",
                "insert into t values (3, '30')",
                "insert into t values (3, '10') on conflict do nothing",
                "update t set a = 5",
                "delete from t where a = 2",
            ] {
                let answer = c.query(sql);
                assert_eq!(state(&answer), Some("40001"), "{level}: {sql}: {answer:?}");
                done(&mut c, "rollback to s");
            }
            assert_eq!(done(&mut c, "select * from u")[1], "row 1");
            done(&mut c, "commit");
            assert_eq!(done(&mut c, "select * from t order by a")[2], "row 2 | 20");
            done(&mut ddl, "drop table t");
        }
    }
}

/// The entry in the way says that a row is there, and the row itself is stored anew.
#[test]
fn a_row_in_the_way_is_not_taken_for_one_of_the_snapshot() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    done(&mut ddl, "create table u (a int primary key)");
    for level in &LEVELS[1..] {
        done(
            &mut ddl,
            "create table t (a int primary key, b int unique, c int)",
        );
        done(&mut ddl, "insert into t values (1, 10, 1)");
        done(&mut c, &format!("begin isolation level {level}"));
        done(&mut c, "select from u");
        // The index of `b` stays.
        done(&mut ddl, "alter table t alter c type text");
        done(&mut c, "savepoint s");
        for end in ["(b) do nothing", "do nothing", "(b) do update set c = 'y'"] {
            let sql = format!("insert into t values (2, 10, 'x') on conflict {end}");
            let answer = c.query(&sql);
            assert_eq!(state(&answer), Some("40001"), "{level}: {sql}: {answer:?}");
            done(&mut c, "rollback to s");
        }
        done(&mut c, "commit");
        done(&mut ddl, "drop table t");
    }
}

/// They are as long as the default that they lack, whatever is stored of them.
#[test]
fn rows_that_lack_a_long_default_are_updated_a_few_at_a_time() {
    let settings = Settings {
        query_memory: 8 << 20,
        ..Settings::default()
    };
    let server = server::start(settings);
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    done(&mut c, "create table t (a int primary key, b int)");
    done(
        &mut c,
        "insert into t select i, 0 from generate_series(1, 30) i",
    );
    done(
        &mut c,
        "alter table t add c text default repeat('x', 900000)",
    );
    done(&mut c, "alter table t alter c drop default");
    let upsert = "insert into t select i, 1 from generate_series(1, 40) i on conflict (a) do update set b = length(t.c)";
    done(&mut c, upsert);
    let counted = done(
        &mut c,
        "select b, count(*), count(c) from t group by b order by b",
    );
    assert_eq!(counted[1..3], ["row 1 | 10 | 0", "row 900000 | 30 | 30"]);
}

/// No row is written where the values are stored alike: who reads an older snapshot goes on.
#[test]
fn what_is_stored_alike_is_not_written() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    for (from, to, value) in [
        ("varchar(5)", "text", "x"),
        ("text", "varchar", "x"),
        ("varchar", "text", "x"),
        ("varchar(5)", "varchar(9)", "x"),
        ("varchar(5)", "varchar", "x"),
        ("numeric(5,2)", "numeric(7,2)", "1.50"),
        ("numeric(5,2)", "numeric", "1.50"),
        ("timestamp", "timestamp(6)", "2024-01-02 03:04:05.6"),
        ("timestamptz(2)", "timestamptz(4)", "2024-01-02 03:04:05+00"),
        ("time(2)", "time(3)", "03:04:05.67"),
        ("varbit(5)", "varbit(7)", "101"),
        ("int", "int", "7"),
    ] {
        done(
            &mut ddl,
            &format!("create table t (a int primary key, b {from})"),
        );
        done(&mut ddl, "create index tb on t (b)");
        done(&mut ddl, &format!("insert into t values (1, '{value}')"));
        done(&mut c, "begin isolation level repeatable read");
        done(&mut c, "select 1");
        done(&mut ddl, &format!("alter table t alter b type {to}"));
        let seen = c.query("select a from t");
        assert_eq!(seen[1], "row 1", "{from} to {to}");
        done(&mut c, "commit");
        let found = done(&mut c, &format!("select b from t where b = '{value}'"));
        assert!(found[1].starts_with(&format!("row {value}")), "{found:?}");
        done(&mut ddl, "drop table t");
    }
}

/// The row ids of a table whose key went are where those before the key were.
#[test]
fn a_table_whose_key_came_and_went_works() {
    let (mut all, _server) = sessions(1);
    let mut c = all.pop().unwrap();
    done(&mut c, "create table t (a int primary key, b int)");
    done(&mut c, "insert into t values (1, 10), (2, 20)");
    for _ in 0..3 {
        done(
            &mut c,
            "alter table t drop constraint t_pkey, add primary key (a)",
        );
    }
    done(&mut c, "alter table t drop constraint t_pkey");
    done(&mut c, "insert into t values (1, 11), (1, 11)");
    let all = done(&mut c, "select a, b from t order by a, b");
    assert_eq!(
        all[1..=4],
        ["row 1 | 10", "row 1 | 11", "row 1 | 11", "row 2 | 20"]
    );
    done(&mut c, "alter table t add c int default 5");
    assert_eq!(
        done(&mut c, "select * from t where a = 2")[1],
        "row 2 | 20 | 5"
    );
}

/// Unlike Postgres, a change waits for nobody who only read: who reads one snapshot sees the rows
/// that were in it, while what it writes has to pass what holds now.
#[test]
fn a_change_waits_for_no_reader() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    for level in &LEVELS[1..] {
        done(&mut ddl, "create table t (a int primary key, b int, c int)");
        done(&mut ddl, "insert into t values (1, null, 1), (2, 20, 2)");
        done(&mut c, &format!("begin isolation level {level}"));
        let all = done(&mut c, "select a, b from t order by a");
        done(&mut ddl, "delete from t where b is null");
        done(&mut ddl, "update t set b = 2");
        done(
            &mut ddl,
            "alter table t alter b set not null, add check (b < 10), drop column c",
        );
        // The rows of the snapshot, by the names of now.
        assert_eq!(done(&mut c, "select * from t order by a"), all, "{level}");
        let nulls = done(&mut c, "select a from t where b is null");
        assert_eq!(nulls[1], "row 1", "{level}");
        assert_eq!(done(&mut c, "select a from t where b > 10")[1], "row 2");
        for (sql, rows) in [
            ("select count(*), count(b) from t", "row 2 | 1"),
            // Nothing is known to be not in a list with a null.
            (
                "select count(*) from t where a not in (select b from t)",
                "row 0",
            ),
            ("select count(*) from t where coalesce(b, 0) = 0", "row 1"),
        ] {
            assert_eq!(done(&mut c, sql)[1], rows, "{level}: {sql}");
        }
        let answer = c.query("insert into t (a, b) values (3, 30)");
        let refused = state(&answer);
        assert!(matches!(refused, Some("23514" | "40001")), "{answer:?}");
        done(&mut c, "rollback");
        done(&mut ddl, "drop table t");
    }
}

/// Postgres refuses a change of a table that a cursor of the session still reads (`55006`). Ours reads
/// on in the table that it was declared for.
#[test]
fn an_open_cursor_reads_on_in_the_table_as_it_was() {
    let (mut all, _server) = sessions(1);
    let mut c = all.pop().unwrap();
    done(&mut c, "create table t (a int primary key, b int)");
    // More than a batch, so that some are read after the change.
    let rows = "insert into t select i, i from generate_series(1, 20000) i";
    done(&mut c, rows);
    done(&mut c, "begin");
    done(&mut c, "declare c cursor for select * from t order by a");
    assert_eq!(done(&mut c, "fetch 1 from c")[1], "row 1 | 1");
    for (at, change) in [
        (2, "alter table t add d int default 5"),
        (3, "alter table t drop b"),
        (4, "create index on t (d)"),
        (5, "alter table t alter a type bigint"),
        (6, "alter table t drop constraint t_pkey"),
        (7, "drop table t"),
    ] {
        done(&mut c, change);
        let row = format!("row {at} | {at}");
        assert_eq!(done(&mut c, "fetch 1 from c")[1], row, "{change}");
    }
    let rest = done(&mut c, "fetch all from c");
    assert_eq!(
        rest.iter().filter(|l| l.starts_with("row ")).count(),
        19_993
    );
    assert!(rest.iter().any(|l| l == "row 20000 | 20000"));
    done(&mut c, "rollback");
    assert_eq!(done(&mut c, "select * from t where a = 1")[1], "row 1 | 1");
}

/// The rows of a snapshot hold their nulls too for who defines the `NOT NULL` itself.
#[test]
fn a_snapshot_keeps_its_nulls_after_its_own_change() {
    let (mut all, _server) = sessions(2);
    let mut other = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    done(&mut other, "create table t (a int primary key, b int)");
    done(&mut other, "insert into t values (1, null), (2, 20)");
    done(&mut c, "begin isolation level repeatable read");
    done(&mut c, "select from t");
    done(&mut other, "delete from t where b is null");
    done(&mut c, "alter table t alter b set not null");
    let unknown = "select count(*) from t where a not in (select b from t)";
    assert_eq!(done(&mut c, unknown)[1], "row 0");
    assert_eq!(
        state(&c.query("insert into t values (3, null)")),
        Some("23502")
    );
    done(&mut c, "rollback");
    assert_eq!(done(&mut c, unknown)[1], "row 1");
}

/// Who reads one snapshot sees its rows with what a column that came since gives them; where each
/// row was given a value of its own, those of the snapshot have none.
#[test]
fn a_snapshot_has_the_columns_added_since() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    for level in &LEVELS[1..] {
        done(&mut ddl, "create table t (a int primary key, b int)");
        done(&mut ddl, "insert into t values (1, 10), (2, 20)");
        done(&mut c, &format!("begin isolation level {level}"));
        done(&mut c, "select from t");
        done(&mut ddl, "alter table t add c int default 7, add d int");
        done(&mut ddl, "create index on t (c)");
        done(&mut ddl, "delete from t");
        // No row of now is null here, those of the snapshot are.
        done(&mut ddl, "alter table t add e int not null");
        done(&mut ddl, "insert into t values (3, 30, 8, 5, 1)");
        for (sql, rows) in [
            (
                "select * from t order by a",
                &[
                    "row 1 | 10 | 7 | null | null",
                    "row 2 | 20 | 7 | null | null",
                ][..],
            ),
            (
                "select a from t where c = 7 order by a",
                &["row 1", "row 2"],
            ),
            ("select count(*) from t where e is null", &["row 2"]),
            (
                "select count(*) from t where a not in (select e from t)",
                &["row 0"],
            ),
            ("select c, e from t where a = 1", &["row 7 | null"]),
        ] {
            assert_eq!(&done(&mut c, sql)[1..=rows.len()], rows, "{level}: {sql}");
        }
        done(&mut ddl, "alter table t add f serial");
        let answer = c.query("select * from t");
        assert_eq!(state(&answer), Some("40001"), "{level}: {answer:?}");
        done(&mut c, "rollback");
        assert_eq!(
            done(&mut c, "select * from t")[1],
            "row 3 | 30 | 8 | 5 | 1 | 1"
        );
        done(&mut ddl, "drop table t");
    }
}

/// What rows lack is made for each that is read, so it is no more than a row may have. Postgres knows
/// no such limit.
#[test]
fn what_rows_lack_has_a_limit() {
    let (mut all, _server) = sessions(1);
    let mut c = all.pop().unwrap();
    done(&mut c, "create table t (a int primary key)");
    done(&mut c, "insert into t select generate_series(1, 800)");
    let add = |c: &mut Client, name| {
        c.query(&format!(
            "alter table t add {name} text default repeat('x', 400000)"
        ))
    };
    for name in ["b", "c"] {
        assert_eq!(state(&add(&mut c, name)), None);
    }
    assert_eq!(state(&add(&mut c, "d")), Some("54000"));
    let long = "select count(length(b)), sum(length(c)) from t";
    assert_eq!(done(&mut c, long)[1], "row 800 | 320000000");
    done(
        &mut c,
        "alter table t add check (a > 0), alter a set not null",
    );
    // Of all tables together there is a limit, too.
    done(&mut c, "begin");
    let refused = (0..40).find(|i| {
        done(&mut c, &format!("create table u{i} (a int)"));
        let sql = format!("alter table u{i} add b text default repeat('x', 900000)");
        state(&c.query(&sql)) == Some("54000")
    });
    assert_eq!(refused, Some(17));
    done(&mut c, "rollback");
    // A dropped one gives its room back.
    done(&mut c, "alter table t drop b");
    assert_eq!(state(&add(&mut c, "d")), None);
    assert_eq!(
        done(&mut c, "select sum(length(d)) from t")[1],
        "row 320000000"
    );
}
