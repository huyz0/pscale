//! What ends a statement, and what a node refuses, each leaving the session or the node to go on:
//! cancels and timeouts in every kind of running query, the memory caps, the connection cap.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::{Client, thousand};
use pscale_gateway::Settings;
use server::{Running, common, start, start_on, start_with};

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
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
        "select a::text::char(3000000) from t",
        "select count(*) from t where a::text::char(3000000) = 'x'",
        // What a recursion has given, its last step's rows, and a query's that is read twice.
        "with recursive r (n) as (select 1 union select n + 1 from r) select count(*) from r",
        "with recursive r (n) as (select 1 union all select n from r, (values (1), (2)) v) \
         select count(*) from r",
        // Batches of one row of many short columns.
        &format!(
            "with w as materialized (select {}, set_config('a.b', 'c', false) as s from t x, t y) \
             select (select count(s) from w), (select count(b0) from w)",
            (0..60)
                .map(|i| format!("x.a > {i} as b{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        "with w as (select x.a from t x, t y) select count(*) from w x, w y where x.a = y.a",
    ] {
        let end = c.query(sql);
        assert!(
            end.iter().any(|l| l.contains("| C 53200 |")),
            "{sql}: {end:?}"
        );
        assert_eq!(c.query("select count(*) from t")[1], "row 1000");
    }
    // A batch too large goes in pieces.
    let end = c.query("select count(*) from t where a::text::char(100000) <> 'x'");
    assert_eq!(end[1], "row 1000");
}

/// Rows a write returns are kept until it ends.
#[test]
fn returned_rows_past_the_querys_memory_fail_the_write() {
    let settings = Settings {
        query_memory: 1 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    thousand(&mut c, ", c text");
    // Short rows fit: each takes its bytes and what holds them.
    let short = "x".repeat(80);
    let end = c.query(&format!("update t set c = '{short}' returning a"));
    assert_eq!(end[end.len() - 2], "done UPDATE 1000");
    let long = "x".repeat(4_000);
    c.query(&format!("update t set c = '{long}'"));
    for sql in [
        "delete from t returning *",
        "update t set b = 1 returning *",
        // What the rows are joined to counts as well.
        "update t set b = 1 from t o where o.a = t.a returning t.a, o.c",
    ] {
        let end = c.query(sql);
        assert!(end[0].contains("| C 53200 |"), "{sql}: {:.200}", end[0]);
        assert_eq!(c.query("select count(*) from t")[1], "row 1000");
    }
    // Rows in the way of others are kept until they are updated together.
    let upsert = "insert into t select a, b, c from t on conflict (a) do update set b = 1 \
                  where t.b > 1000000";
    let end = c.query(upsert);
    assert_eq!(end[0], "done INSERT 0 0", "{:.200}", end[0]);
    let end = c.query(&format!("{upsert} or true returning *"));
    assert!(end[0].contains("| C 53200 |"), "{:.200}", end[0]);
    assert_eq!(c.query("delete from t")[0], "done DELETE 1000");
}

/// Long rows in the way of short ones are updated a few at a time, however many there are.
#[test]
fn long_rows_in_the_way_are_not_held_all_at_once() {
    let settings = Settings {
        query_memory: 4 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    thousand(&mut c, ", c text");
    let long = "x".repeat(20_000);
    let end = c.query(&format!("update t set c = '{long}'"));
    assert_eq!(end[0], "done UPDATE 1000");
    let upsert = "insert into t select a from t on conflict (a) do update set b = 7";
    assert_eq!(c.query(upsert)[0], "done INSERT 0 1000");
    let left = c.query("select count(*), min(b), max(b), min(length(c)) from t");
    assert_eq!(left[1], "row 1000 | 7 | 7 | 20000");
}

/// So are short rows in the way of long ones.
#[test]
fn long_rows_that_others_are_in_the_way_of_are_not_held_all_at_once() {
    let settings = Settings {
        query_memory: 4 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    thousand(&mut c, ", c text");
    let upsert = "insert into t select a, 1, repeat('x', 2000) from t \
                  on conflict (a) do update set b = length(excluded.c)";
    assert_eq!(c.query(upsert)[0], "done INSERT 0 1000");
    let left = c.query("select count(*), min(b), max(b), count(c) from t");
    assert_eq!(left[1], "row 1000 | 2000 | 2000 | 0");
}

/// A row in the way counts against the query's memory, and one that is left alone is not read.
#[test]
fn a_row_in_the_way_past_the_querys_memory_is_refused() {
    let settings = Settings {
        query_memory: 700 << 10,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    c.query("create table t (a int primary key, b int, c text)");
    for a in 1..=4 {
        let long = "x".repeat(400_000);
        let end = c.query(&format!("insert into t values ({a}, 0, '{long}')"));
        assert_eq!(end[0], "done INSERT 0 1");
    }
    let from = "insert into t select a from generate_series(1, 4) a on conflict (a)";
    let end = c.query(&format!("{from} do update set b = 1"));
    assert!(end[0].contains("| C 53200 |"), "{:.200}", end[0]);
    let end = c.query(&format!("{from} do nothing"));
    assert_eq!(end[0], "done INSERT 0 0");
}

#[test]
fn a_session_past_its_memory_refuses_more_statements() {
    let settings = Settings {
        session_memory: 1 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    let parse = |c: &mut Client, name: &str| {
        c.send(
            b'P',
            format!("{name}\0select {}\0\0\0", "1,".repeat(500) + "1").as_bytes(),
        );
        c.send(b'S', &[]);
        c.until_ready()
    };
    // One without a statement is kept too.
    let blank = |c: &mut Client, i: u32| {
        c.send(
            b'P',
            format!("e{i}\0{}\0\0\0", " ".repeat(100 << 10)).as_bytes(),
        );
        c.send(b'S', &[]);
        c.until_ready()[0].clone()
    };
    let end = (0..20)
        .map(|i| blank(&mut c, i))
        .find(|e| e.starts_with("error"));
    assert!(end.expect("nothing is refused").contains("| C 53200 |"));
    assert_eq!(c.query("deallocate all")[0], "done DEALLOCATE ALL");
    let refused = (0..10_000).find_map(|i| {
        let end = parse(&mut c, &format!("s{i}"));
        end[0].starts_with("error").then_some((i, end))
    });
    let (made, end) = refused.expect("nothing is refused");
    assert!(end[0].contains("| C 53200 |"), "{end:?}");
    assert!(made > 5, "only {made}");
    // Another session has its own, and this one goes on once it drops them.
    let mut other = login(&server);
    assert!(parse(&mut other, "s0")[0].starts_with("parse"));
    assert_eq!(c.query("deallocate all")[0], "done DEALLOCATE ALL");
    assert!(parse(&mut c, "s0")[0].starts_with("parse"));
    let long = "x".repeat(400 << 10);
    let end: Vec<_> = (0..4)
        .map(|i| c.query(&format!("set a.b{i} = '{long}'"))[0].clone())
        .collect();
    assert_eq!(end[..2], ["done SET", "done SET"]);
    assert!(end[3].contains("| C 53200 |"), "{end:?}");
}

/// Portals keep their statement, and a savepoint the settings from before it.
#[test]
fn portals_and_savepoints_count_against_the_sessions_memory() {
    let settings = Settings {
        session_memory: 1 << 20,
        ..Settings::default()
    };
    let server = start(settings);
    let mut c = login(&server);
    c.query("create table t (a int)");
    let refused = |c: &mut Client, turn: &mut dyn FnMut(&mut Client, usize) -> Vec<String>| {
        c.query("begin");
        let found = (0..2_000).find_map(|i| {
            let end = turn(c, i);
            let e = end.iter().find(|l| l.starts_with("error"))?;
            assert!(e.contains("| C 53200 |"), "{e}");
            Some(i)
        });
        c.query("rollback");
        found.expect("nothing is refused")
    };
    let sql = format!("\0insert into t values {}(1)\0\0\0", "(1),".repeat(1_000));
    let portals = refused(&mut c, &mut |c, i| {
        c.send(b'P', sql.as_bytes());
        c.send(b'B', format!("p{i}\0\0\0\0\0\0\0\0").as_bytes());
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert!((1..200).contains(&portals), "{portals}");
    // What is bound counts too.
    let long = "x".repeat(100 << 10);
    let bound = refused(&mut c, &mut |c, i| {
        c.send(b'P', b"s\0insert into t select 1 where $1 = 'x'\0\0\0");
        let mut b = format!("p{i}\0s\0\0\0\0\x01").into_bytes();
        b.extend_from_slice(&(100u32 << 10).to_be_bytes());
        b.extend_from_slice(long.as_bytes());
        b.extend_from_slice(&[0, 0]);
        c.send(b'B', &b);
        c.send(b'C', b"Ss\0");
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert!((5..11).contains(&bound), "{bound}");
    // So does the room for many parameters without a value.
    let many: Vec<String> = (1..=1_000).map(|i| format!("${i}")).collect();
    let sql = format!(
        "n\0insert into t select 1 where 'x' in ({})\0\0\0",
        many.join(",")
    );
    c.send(b'P', sql.as_bytes());
    c.send(b'S', &[]);
    c.until_ready();
    let nulls = refused(&mut c, &mut |c, i| {
        let mut b = format!("p{i}\0n\0\0\0").into_bytes();
        b.extend_from_slice(&1_000u16.to_be_bytes());
        b.extend_from_slice(&[0xFF; 4_000]);
        b.extend_from_slice(&[0, 0]);
        c.send(b'B', &b);
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert!((10..60).contains(&nulls), "{nulls}");
    c.query("deallocate all");
    // A prepared command keeps its text.
    let commands = refused(&mut c, &mut |c, i| {
        c.send(b'P', format!("c{i}\0set a.b = '{long}'\0\0\0").as_bytes());
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert_eq!(commands, 2, "each counts four times its text");
    c.query("deallocate all");
    let name = "s".repeat(58);
    let path: Vec<String> = (0..2_000).map(|i| format!("s{i}")).collect();
    for set in [
        format!("set application_name = '{long}'"),
        format!("set search_path = {}", path.join(",")),
    ] {
        let points = refused(&mut c, &mut |c, i| {
            c.query(&format!("{set}; savepoint {name}{i}"))
        });
        assert!((2..11).contains(&points), "{points}");
    }
    // What the block sets and what the session keeps after it both count.
    let both = refused(&mut c, &mut |c, i| {
        c.query(&format!(
            "set application_name = '{long}{i}'; set local application_name = '{long}yy{i}'; \
             savepoint a"
        ))
    });
    assert!((2..7).contains(&both), "{both}");
    // A plan made anew is charged for, as is the one that a portal still runs.
    let ones = "1+1,".repeat(300) + "1";
    c.send(b'P', format!("w\0select {ones}\0\0\0").as_bytes());
    c.send(b'S', &[]);
    c.until_ready();
    let plans = refused(&mut c, &mut |c, i| {
        c.query(&format!("set search_path = s{i}"));
        c.send(b'B', format!("p{i}\0w\0\0\0\0\0\0\0").as_bytes());
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert!((1..100).contains(&plans), "{plans}");
    for i in 0..20 {
        c.send(b'P', format!("k{i}\0select 1\0\0\0").as_bytes());
    }
    c.send(b'S', &[]);
    c.until_ready();
    c.query(&format!("set search_path = {}", path.join(",")));
    let paths = refused(&mut c, &mut |c, i| {
        c.send(b'D', format!("Sk{}\0", i % 20).as_bytes());
        c.send(b'S', &[]);
        c.until_ready()
    });
    assert!((2..20).contains(&paths), "{paths}");
    c.query("deallocate all");
    // Savepoints that change no setting are cheap.
    c.query("begin");
    for i in 0..500 {
        let end = c.query(&format!("savepoint {name}{i}"));
        assert_eq!(end[0], "done SAVEPOINT");
    }
    c.query("rollback");
    // Nor do those after a setting that both the block and the session keep.
    c.query(&format!("set application_name = '{long}'"));
    c.query(&format!(
        "begin; set local application_name = '{long}y'; savepoint a"
    ));
    for i in 0..50 {
        let end = c.query(&format!("savepoint s{i}"));
        assert_eq!(end[0], "done SAVEPOINT", "{i}");
    }
    c.query("rollback; reset application_name");
    // A setting takes its name's length and its value's, not more.
    let long = vec![name.as_str(); 34].join(".");
    for i in 0..10 {
        let end = c.query(&format!("set a.{long}.s{i} = '{long}'"));
        assert_eq!(end[0], "done SET", "{end:?}");
    }
    // All of it was given back.
    assert_eq!(c.query("begin; savepoint a; select 1; commit")[3], "row 1");
}

/// Planning a long text holds neither the plan cache nor a thread that others need.
#[test]
fn others_go_on_while_a_long_statement_is_planned() {
    let server = start(Settings::default());
    let mut c = login(&server);
    c.query("create table t (a int, b int)");
    let mut others: Vec<Client> = (0..2).map(|_| login(&server)).collect();
    let rows: Vec<String> = (0..60_000).map(|i| format!("({i},{i})")).collect();
    let sql = format!("insert into t values {}\0", rows.join(","));
    c.send(b'Q', sql.as_bytes());
    let mut turns = 0;
    while !c.answers(Duration::from_millis(1)) {
        for (i, o) in others.iter_mut().enumerate() {
            let k = turns * 2 + i;
            assert_eq!(o.query(&format!("select {k} + 0"))[1], format!("row {k}"));
        }
        turns += 1;
    }
    assert!(turns > 5, "{turns}");
    assert_eq!(c.until_ready()[0], "done INSERT 0 60000");
}

/// A long scan of a key range leaves its thread to others as one of the whole table does.
#[test]
fn others_go_on_while_a_key_range_is_scanned() {
    let server = start_with(
        common::open(&common::Disk::default()),
        Settings::default(),
        1,
    );
    let mut c = login(&server);
    c.query("create table t (id int primary key, n int)");
    for i in 0..5 {
        let rows: Vec<String> = (0..40_000)
            .map(|k| format!("({},{k})", i * 40_000 + k))
            .collect();
        c.query(&format!("insert into t values {}", rows.join(",")));
    }
    let mut other = login(&server);
    // How many questions of another session are answered while one scan runs. A scan that kept the
    // only thread would answer one at its end, so the most of several scans tells, however fast.
    let mut scan = || {
        c.send(
            b'Q',
            b"select * from t where id > 0 and n::text || id::text || n::text || id::text = 'x'\0",
        );
        let mut turns = 0;
        while !c.answers(Duration::from_millis(1)) {
            assert_eq!(other.query("select 7")[1], "row 7");
            turns += 1;
        }
        assert!(c.until_ready().contains(&"done SELECT 0".to_string()));
        turns
    };
    let most = (0..10).map(|_| scan()).max();
    assert!(most >= Some(3), "{most:?}");
}

/// The time counts from the first message to the Sync, not from the Execute.
#[test]
fn a_timeout_counts_the_wait_between_messages() {
    let server = start(Settings::default());
    let mut c = login(&server);
    c.query("set statement_timeout = 200");
    c.send(b'P', b"\0select 1\0\0\0");
    c.send(b'H', &[]);
    std::thread::sleep(Duration::from_millis(400));
    c.send(b'B', &[0; 8]);
    c.send(b'E', &[0; 5]);
    c.send(b'S', &[]);
    let end = c.until_ready();
    assert!(end.iter().any(|l| l.contains("| C 57014 |")), "{end:?}");
    assert_eq!(c.query("select 1")[1], "row 1");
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
    assert_eq!(second.query("show max_connections")[1], "row 2");
    drop(first);
    let again = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        Client::login(&server.addr, &[("database", "o")]).is_ok()
    });
    assert!(again, "the place stays taken");
}

/// What a client sets counts as it is kept: a search path as it was written, and the names of
/// settings whose values are gone.
#[test]
fn settings_past_a_megabyte_are_refused() {
    let server = start(Settings::default());
    let mut c = login(&server);
    let path = "set_config('search_path', 'a' || repeat(' ', 2000000), false)";
    let end = c.query(&format!("select {path}")).join("\n");
    assert!(end.contains("| C 53200 |"), "{end:.200}");
    let set = |n: u32| {
        let name = format!("'app.n{n}' || repeat('n', 300000)");
        format!("begin; select set_config({name}, 'x', true) is null; commit")
    };
    for n in 0..3 {
        assert!(c.query(&set(n)).contains(&"done COMMIT".into()), "{n}");
    }
    let end = c.query(&set(3)).join("\n");
    assert!(end.contains("| C 53200 |"), "{end:.200}");
    c.query("rollback");
    assert_eq!(c.query("select 1")[1], "row 1");
}
