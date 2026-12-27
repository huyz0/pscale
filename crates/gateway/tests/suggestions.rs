//! `pscale.index_suggestions`: the indexes that would have saved what scans read for nothing.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    let row = |l: String| l.strip_prefix("row ").map(str::to_string);
    a.into_iter().filter_map(row).collect()
}

fn table(c: &mut Client, name: &str) {
    let columns = "id int primary key, a int, b int, s varchar(9), w timestamp, j json, note text";
    rows(c, &format!("create table {name} ({columns})"));
    let values = "i, i * 7919 % 200, i % 90, 's' || i * 31 % 150, timestamp '2026-01-01' + i * interval '1 min', \
                  '{}', repeat('x', i % 9) || i";
    rows(
        c,
        &format!("insert into {name} select {values} from generate_series(1, 20000) i"),
    );
}

/// So many scans of 20,000 rows have wasted what an index costs, 0.9 ms each less the rows it finds.
const ENOUGH: usize = 240;

fn run(c: &mut Client, sql: &str, times: usize) {
    (0..times).for_each(|_| _ = rows(c, sql));
}

fn suggested(c: &mut Client, table: &str) -> Vec<String> {
    let sql = format!(
        "select definition from pscale.index_suggestions where tablename = '{table}' order by saved_ms desc"
    );
    rows(c, &sql)
}

#[test]
fn a_condition_gives_the_index_that_its_statement_then_uses() {
    let server = start(Settings::default());
    let some = [
        ("a = any('{1,2}')", "a"),
        ("b = 3 and a = 7", "a, b"),
        ("7 = a and note like '%1%'", "a"),
        ("a = 7 and b > 80", "a, b"),
        ("b between 3 and 4 and id > 5 and s = 's3'", "s, b"),
        ("a in (1, 2) and b < 9", "a"),
        ("w < '2026-01-01 03:00'", "w"),
    ];
    let gives = &|i: usize, (condition, columns): (&str, &str)| {
        let mut c = login(&server);
        let t = format!("t{i}");
        table(&mut c, &t);
        let sql = format!("select sum(id) from {t} where {condition}");
        let before = rows(&mut c, &sql);
        run(&mut c, &sql, ENOUGH);
        let want = format!("CREATE INDEX ON public.{t} ({columns})");
        assert_eq!(suggested(&mut c, &t).join("; "), want, "{condition}");
        rows(&mut c, &want);
        let plan = rows(&mut c, &format!("explain {sql}")).join("\n");
        assert!(plan.contains("Index"), "{condition}: {plan}");
        assert_eq!(rows(&mut c, &sql), before);
        // It is there now.
        assert!(suggested(&mut c, &t).is_empty(), "{condition}");
    };
    let gives_none = &|i: usize, condition: &str| {
        let mut c = login(&server);
        let t = format!("none{i}");
        table(&mut c, &t);
        run(
            &mut c,
            &format!("select sum(id) from {t} where {condition}"),
            ENOUGH,
        );
        let got = suggested(&mut c, &t);
        assert!(got.is_empty(), "{condition}: {got:?}");
    };
    let none = [
        "a + 1 = 8",
        "note like '%123%'",
        "a <> 3",
        "a = 1 or b = 2",
        "a = b",
        "j::text = '1'",
        "a = (random() * 100000)::int",
        "b >= 0",
        "id = 4",
        "s is null",
    ];
    // Each takes a while, so together.
    std::thread::scope(|s| {
        for (i, case) in some.into_iter().enumerate() {
            s.spawn(move || gives(i, case));
        }
        for (i, condition) in none.into_iter().enumerate() {
            s.spawn(move || gives_none(i, condition));
        }
    });
}

#[test]
fn what_it_says_of_an_index_is_what_was_read() {
    let server = start(Settings::default());
    let mut c = login(&server);
    rows(&mut c, "create schema \"My\"");
    table(&mut c, "\"My\".\"T\"");
    run(&mut c, "select id from \"My\".\"T\" where a = 7", ENOUGH);
    run(
        &mut c,
        "select id from \"My\".\"T\" where a = 7 and b = 7",
        1,
    );
    // Another session sees it too.
    let mut c = login(&server);
    rows(&mut c, "update \"My\".\"T\" set b = 1 where id < 11");
    rows(&mut c, "update \"My\".\"T\" set note = '' where id < 11");
    rows(&mut c, "delete from \"My\".\"T\" where id = 1");
    let all = "select schemaname, tablename, definition, scans, rows_read, rows_found, entries_written, index_bytes \
               from pscale.index_suggestions";
    let (scans, read) = (ENOUGH + 1, (ENOUGH + 1) * 20_000);
    let found = rows(&mut c, all);
    let [found] = &found[..] else {
        panic!("{found:?}")
    };
    let fields: Vec<&str> = found.split(" | ").map(str::trim).collect();
    let want = [
        "My",
        "T",
        "CREATE INDEX ON \"My\".\"T\" (a, b)",
        &scans.to_string(),
        &read.to_string(),
    ];
    assert_eq!(fields[..5], want);
    assert_eq!(fields[6], "21", "two for each row with another b, and one");
    let bytes: u64 = fields[7].parse().unwrap();
    assert!((400_000..700_000).contains(&bytes), "{bytes}");
    rows(&mut c, "drop table \"My\".\"T\"");
    assert!(rows(&mut c, all).is_empty());
}

#[test]
fn nothing_is_counted_with_the_setting_off() {
    let server = start(Settings::default());
    let mut c = login(&server);
    table(&mut c, "t");
    rows(&mut c, "set pscale.auto_index = off");
    run(&mut c, "select id from t where a = 7", ENOUGH);
    assert!(suggested(&mut c, "t").is_empty());
    rows(&mut c, "set pscale.auto_index = suggest");
    run(&mut c, "select id from t where a = 7", ENOUGH / 2);
    assert!(suggested(&mut c, "t").is_empty());
    run(&mut c, "select id from t where a = 7", ENOUGH / 2);
    assert_eq!(suggested(&mut c, "t").len(), 1);
    let on = c.query("set pscale.auto_index = on");
    assert!(on[0].contains("22023"), "{on:?}");
}

#[test]
fn the_view_is_found_by_its_whole_name_alone() {
    let server = start(Settings::default());
    let mut c = login(&server);
    assert!(rows(&mut c, "select * from pscale.index_suggestions").is_empty());
    let bare = c.query("select * from index_suggestions");
    assert!(bare[0].contains("42P01"), "{bare:?}");
    let other = c.query("select * from pscale.other");
    assert!(other[0].contains("42P01"), "{other:?}");
    for of in [
        "pg_class where relname like '%suggest%'",
        "pg_namespace where nspname = 'pscale'",
        "information_schema.tables where table_name like '%suggest%'",
        "pg_views where viewname like '%suggest%'",
    ] {
        assert_eq!(
            rows(&mut c, &format!("select count(*) from {of}")),
            ["0"],
            "{of}"
        );
    }
    // A user's own goes first.
    rows(&mut c, "create schema pscale");
    rows(
        &mut c,
        "create view pscale.index_suggestions as select 1 as one",
    );
    assert_eq!(
        rows(&mut c, "select one from pscale.index_suggestions"),
        ["1"]
    );
    rows(&mut c, "drop view pscale.index_suggestions");
    rows(&mut c, "create table pscale.index_suggestions (two int)");
    assert!(rows(&mut c, "select two from pscale.index_suggestions").is_empty());
}

#[test]
fn the_one_partition_that_is_read_stands_for_its_table() {
    let server = start(Settings::default());
    let mut c = login(&server);
    rows(
        &mut c,
        "create table p (o int, id int, a int, primary key (o, id)) partition by hash (o)",
    );
    for i in 0..3 {
        let part =
            format!("create table p{i} partition of p for values with (modulus 3, remainder {i})");
        rows(&mut c, &part);
    }
    rows(
        &mut c,
        "insert into p select i % 2, i, i * 7919 % 200 from generate_series(1, 40000) i",
    );
    // Each is found by the primary key, and then looked at.
    run(
        &mut c,
        "select sum(id) from p where o = 1 and a = 7",
        ENOUGH,
    );
    assert_eq!(suggested(&mut c, "p"), ["CREATE INDEX ON public.p (o, a)"]);
}

#[test]
fn every_way_to_write_a_row_counts() {
    let server = start(Settings::default());
    let mut c = login(&server);
    table(&mut c, "t");
    rows(
        &mut c,
        "create table u (id int primary key, t int references t on delete cascade, a int)",
    );
    run(&mut c, "select id from t where a = 7", ENOUGH);
    rows(
        &mut c,
        "insert into u select i, i % 100 + 1, i from generate_series(1, 20000) i",
    );
    run(&mut c, "select id from u where a = 7", ENOUGH);
    let written = |c: &mut Client, table: &str| {
        let sql = format!(
            "select entries_written from pscale.index_suggestions where tablename = '{table}'"
        );
        rows(c, &sql).join(",").parse::<u64>().unwrap()
    };
    assert_eq!((written(&mut c, "t"), written(&mut c, "u")), (0, 0));
    rows(
        &mut c,
        "with x as (insert into t (id, a) values (30001, 1), (30002, 1) returning id) \
                  insert into u values (30001, 1, 1)",
    );
    assert_eq!((written(&mut c, "t"), written(&mut c, "u")), (2, 1));
    // What a foreign key takes along: 201 rows.
    rows(&mut c, "delete from t where id = 1");
    assert_eq!((written(&mut c, "t"), written(&mut c, "u")), (3, 202));
    let merge = "merge into t using (values (2), (40000)) v (i) on id = i";
    rows(
        &mut c,
        &format!("{merge} when matched then update set b = 1"),
    );
    assert_eq!(written(&mut c, "t"), 3);
    rows(
        &mut c,
        &format!("{merge} when not matched then insert (id, a) values (i, 1)"),
    );
    assert_eq!(written(&mut c, "t"), 4);
    // A changed value has an entry that goes and one that comes.
    rows(
        &mut c,
        &format!("{merge} when matched then update set a = 2"),
    );
    assert_eq!(written(&mut c, "t"), 8);
    c.send(b'Q', b"copy t (id, a) from stdin\0");
    c.send(b'd', b"50001\t1\n50002\t1\n50003\t1\n");
    c.send(b'c', b"");
    assert!(c.until_ready().contains(&"done COPY 3".to_string()));
    assert_eq!(written(&mut c, "t"), 11);
    rows(&mut c, "alter table t drop column a");
    let left = rows(&mut c, "select tablename from pscale.index_suggestions");
    assert_eq!(left, ["u"]);
}
