//! Tables divided by a hash over groups that each one node has, as clients see them.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::time::Duration;

use client::Client;
use nodes::Nodes;

fn done(c: &mut Client, sql: &str) -> Vec<String> {
    let answer = c.query(sql);
    assert!(
        answer.iter().any(|l| l.starts_with("done")),
        "{sql}: {answer:?}"
    );
    answer
}

/// A prepared statement with the parameter `$1`.
fn prepared(c: &mut Client, name: &str, value: &str) -> Vec<String> {
    let n = u32::try_from(value.len()).unwrap();
    let head = [b"\0", name.as_bytes(), b"\0\0\0\0\x01"].concat();
    let body = [&head[..], &n.to_be_bytes(), value.as_bytes(), b"\0\0"].concat();
    c.send(b'B', &body);
    c.send(b'E', &[0; 5]);
    c.send(b'S', &[]);
    c.until_ready()
}

/// Three groups of one node each and, in a database whose anchor is the first, `t` and `s`, each divided
/// into three partitions; with a client at that node.
fn divided(name: &str) -> (Nodes, Client) {
    let groups = "group 1 1\ngroup 2 2\ngroup 3 3\nmax_offset 5000\n";
    let mut nodes = Nodes::new(name, 3);
    let (places, _) = nodes.files.text.split_once("group").unwrap();
    nodes.files.text = format!("{places}{groups}");
    std::fs::write(nodes.files.path("cluster"), &nodes.files.text).unwrap();
    nodes.clock_error = Some(Duration::from_micros(500));
    (1..=3).for_each(|n| nodes.start(n));
    (1..=3).for_each(|g| assert_eq!(nodes.leader_of(g), g));
    done(
        &mut nodes.client(1),
        "create database o with spread = true anchor = 1",
    );
    let mut c = nodes.client_of(1, "o");
    for (t, columns) in [
        ("t", "a int, b int, c text, primary key (a, b)"),
        ("s", "a int, b int, c text, primary key (b, a)"),
    ] {
        done(
            &mut c,
            &format!("create table {t} ({columns}) partition by hash (a)"),
        );
        for r in 0..3 {
            let of = format!("partition of {t} for values with (modulus 3, remainder {r})");
            done(&mut c, &format!("create table {t}{r} {of}"));
        }
        done(&mut c, &format!("create index on {t} (c)"));
        let rows = "select i, i % 7, 'c' || i % 5 from generate_series(1, 300) i";
        done(&mut c, &format!("insert into {t} {rows}"));
    }
    (nodes, c)
}

/// The least key in a table.
fn first(c: &mut Client, table: &str) -> String {
    let sql = format!("select min(a) from {table}");
    done(c, &sql)[1].strip_prefix("row ").unwrap().to_string()
}

/// AC-95: a statement that names the partition's key asks the group of that partition and no other,
/// whose only node is gone here. So does a transaction over tables that are divided alike (AC-94).
#[test]
fn a_key_leads_to_one_group() {
    let (mut nodes, c) = divided("divided-one");
    let c = &mut { c };
    let (home, there, lost) = (first(c, "t0"), first(c, "t1"), first(c, "t2"));
    let statements = [
        "select c from t where a = $1",
        "select c from t where a = $1 and b = $1::int % 7",
        "select c from s where a = $1 and c like 'c%' order by b",
        "select count(*) from t where a = $1 and c = 'c' || $1::int % 5",
        "select t.c, s.c from t join s on s.a = t.a and s.b = t.b where t.a = $1 and s.a = $1",
        "select c from s where a = $1 for update",
        "select c from t where a = $1 for key share",
        "update t set c = 'new' where a = $1",
        "update s set c = 'new' where a = $1 and b = $1::int % 7 returning c",
        "update t set b = b + 10 where a = $1",
        "insert into t values ($1, 99, 'more')",
        "insert into s values ($1, 99, 'more') on conflict (b, a) do update set c = 'met'",
        "insert into s values ($1, 99, 'more') on conflict (b, a) do update set c = 'met'",
        // Nobody knows where it goes before it comes.
        "insert into t select a, 98, 'more' from generate_series($1::int, $1::int) a",
        "delete from t where a = $1 and b > 90",
        "delete from s where a = $1",
    ];
    for (i, sql) in statements.iter().enumerate() {
        c.send(
            b'P',
            &[format!("p{i}").as_bytes(), b"\0", sql.as_bytes(), b"\0\0\0"].concat(),
        );
        c.send(b'S', &[]);
        assert_eq!(c.until_ready(), ["parsed", "ready I"], "{sql}");
    }
    nodes.stop(3);
    // The sizes that joins were ordered by when they were prepared hold for a second.
    done(c, "select pg_sleep(1.1)");
    done(c, "set statement_timeout = '2s'");
    for way in ["", "begin"] {
        for key in [&there, &home, &there] {
            if !way.is_empty() {
                done(c, way);
            }
            for (i, sql) in statements.iter().enumerate() {
                let answer = match (i % 2 == 0) == way.is_empty() {
                    true => prepared(c, &format!("p{i}"), key),
                    false => c.query(&sql.replace("$1", key)),
                };
                let went = answer.iter().any(|l| l.starts_with("done"));
                assert!(went, "{key}, {way}, {sql}: {answer:?}");
            }
            if !way.is_empty() {
                done(c, "commit");
            }
        }
    }
    // The test sees what goes there.
    for sql in ["select c from t", &statements[0].replace("$1", &lost)] {
        let answer = c.query(sql);
        assert!(answer.iter().any(|l| l.starts_with("error")), "{answer:?}");
    }
}

/// AC-95: and it takes as many messages as with a table that lies whole in that group. A transaction over
/// two tables that are divided alike takes as many as over two that lie there (AC-94): one group commits it.
#[test]
fn a_partition_costs_what_a_table_does() {
    let (nodes, mut c) = divided("divided-count");
    let c = &mut c;
    for (t, of, key) in [("w", "t1", "a, b"), ("x", "s1", "b, a")] {
        let columns = format!("a int, b int, c text, primary key ({key})");
        done(
            c,
            &format!("create table {t} ({columns}) with (pscale.group = 2)"),
        );
        done(c, &format!("create index on {t} (c)"));
        done(c, &format!("insert into {t} select * from {of}"));
    }
    let key = first(c, "t1");
    // A message that may wait goes alone or with the next: the least of some runs has none alone.
    let mut least = |sql: &str, [one, other]: [&str; 2]| {
        let sql = sql.replace('@', one).replace('#', other);
        let sql = sql.replace("$1", &key);
        let runs = (0..8).map(|_| {
            let before = nodes.up[&1].0.asked();
            sql.split("; ").for_each(|s| drop(done(c, s)));
            nodes.up[&1].0.asked() - before
        });
        runs.min().unwrap()
    };
    for sql in [
        "select c from @ where a = $1",
        "select c from @ where a = $1 and b = $1 % 7",
        "select count(*) from @ where a = $1 and c like 'c%'",
        "update @ set c = 'new' where a = $1 and b = $1 % 7",
        "update @ set c = 'new' where a = $1",
        "begin; select c from @ where a = $1 and b = $1 % 7 for update; rollback",
        "begin; insert into @ values ($1, 99, 'more'); rollback",
        "begin; insert into @ values ($1, 99, 'more'), ($1, 98, 'more'); commit; delete from @ where a = $1 and b > 90",
        "begin; update @ set b = b + 10 where a = $1; delete from @ where a = $1 and b > 9; rollback",
        "begin; update @ set c = 'met' where a = $1; update # set c = 'met' where a = $1; commit",
        "begin; insert into @ values ($1, 99, 'm'); delete from # where a = $1 and b = 98; insert into # values ($1, 98, 'm'); delete from @ where a = $1 and b = 99; commit",
    ] {
        let (part, whole) = (least(sql, ["t", "s"]), least(sql, ["w", "x"]));
        assert!(whole > 0, "{sql}");
        assert_eq!(part, whole, "{sql}");
    }
}

/// AC-97: a table that never had a row goes, as it is attached, where a partition with its share is made; one
/// with rows stays, and whoever knew the table where it was finds it.
#[test]
fn an_empty_table_is_attached_where_its_share_goes() {
    let (nodes, mut c) = divided("divided-attach");
    let c = &mut c;
    let mut other = nodes.client_of(3, "o");
    let mut whole = nodes.client_of(2, "o");
    done(
        c,
        "create table p (a int not null, b text) partition by hash (a)",
    );
    for r in 0..3 {
        done(c, &format!("create table p{r} (a int not null, b text)"));
    }
    let rows = |r: u32| {
        let of = format!("satisfies_hash_partition('p'::regclass, 3, {r}, i)");
        format!("insert into p{r} select i, 'p' from generate_series(1, 60) i where {of}")
    };
    // Its rows are where the table was made, and those that are gone are there for others.
    done(c, &rows(1));
    done(c, &rows(2));
    done(&mut whole, "begin isolation level repeatable read");
    let before = done(&mut whole, "select count(*) from p2");
    done(c, "delete from p2");
    for t in ["p0", "p1", "p2"] {
        done(&mut other, &format!("select * from {t}"));
    }
    for r in 0..3 {
        let of = format!("for values with (modulus 3, remainder {r})");
        done(c, &format!("alter table p attach partition p{r} {of}"));
    }
    assert_eq!(done(&mut whole, "select count(*) from p2"), before);
    done(&mut whole, "commit");
    done(
        c,
        "create table d (a int not null, b text) partition by hash (a)",
    );
    for r in 0..3 {
        done(
            &mut other,
            &format!("create table d{r} (a int not null, b text)"),
        );
        done(&mut other, &format!("select * from d{r}"));
        let of = format!("for values with (modulus 3, remainder {r})");
        done(c, &format!("alter table only d attach partition d{r} {of}"));
        done(
            &mut other,
            &rows(r)
                .replace("into p", "into d")
                .replace("'p'::", "'d'::"),
        );
    }
    for t in ["p", "d"] {
        done(c, &format!("alter table {t} add primary key (a)"));
        done(
            c,
            &format!(
                "insert into {t} select i, 'new' from generate_series(1, 60) i on conflict do nothing"
            ),
        );
        let all = done(&mut other, &format!("select count(*), sum(a) from {t}"));
        assert_eq!(all[1], "row 60 | 1830");
    }
    // A key of `d` and of `t`, which was made whole, is in one group.
    let mut least = |sql: &str| {
        let runs = (0..8).map(|_| {
            let before = nodes.up[&1].0.asked();
            sql.split("; ").for_each(|s| drop(done(c, s)));
            nodes.up[&1].0.asked() - before
        });
        runs.min().unwrap()
    };
    for r in 0..3 {
        let own = done(&mut other, &format!("select min(a) from d{r}"));
        let key = own[1].strip_prefix("row ").unwrap();
        let one = |t: &str| format!("update {t} set b = 'x' where a = {key}");
        let alone = least(&format!("begin; {}; {}; commit", one("d"), one("d")));
        let both = format!(
            "begin; {}; update t set c = 'x' where a = {key}; commit",
            one("d")
        );
        assert_eq!(least(&both), alone, "{r}");
    }
}

/// Whoever waits for the lock of a table while it is attached, and by that goes to another group, has it there
/// before it goes on: an index that is made meanwhile has every row.
#[test]
fn a_writer_follows_a_table_to_its_new_group() {
    let (nodes, mut c) = divided("divided-follow");
    let c = &mut c;
    let mut others = [1, 2].map(|n| nodes.client_of(n, "o"));
    let [writer, maker] = &mut others;
    done(
        c,
        "create table p (a int not null, b int) partition by hash (a)",
    );
    let row = "select i, i from generate_series(1, 9) i where satisfies_hash_partition('p'::regclass, 3, 1, i) limit 1";
    // Each has the statement parsed, planned by the table where it was, and without either.
    let ask = |c: &mut Client, way: usize, sql: &str| match way {
        0 => c.send(b'Q', &[sql.as_bytes(), b"\0"].concat()),
        _ => {
            c.send(b'B', b"\0one\0\0\0\0\0\0\0");
            c.send(b'E', &[0; 5]);
            c.send(b'S', &[]);
        }
    };
    for (round, first) in ["writer", "maker", "writer", "maker"].iter().enumerate() {
        let way = round / 2;
        done(c, "create table p1 (a int not null, b int)");
        let write = format!("insert into p1 {row}");
        let index = "create index on p1 (b)";
        if way == 1 {
            writer.send(b'P', &[b"one\0", write.as_bytes(), b"\0\0\0"].concat());
            writer.send(b'S', &[]);
            assert_eq!(writer.until_ready(), ["parsed", "ready I"]);
        }
        done(writer, "begin");
        done(c, "begin");
        done(
            c,
            "alter table p attach partition p1 for values with (modulus 3, remainder 1)",
        );
        if *first == "maker" {
            // The writer comes before the index is there for others.
            done(maker, "begin");
            ask(maker, 0, index);
        } else {
            ask(writer, way, &write);
        }
        std::thread::sleep(Duration::from_millis(300));
        done(c, "commit");
        if *first == "maker" {
            let made = maker.until_ready();
            assert!(made.iter().any(|l| l.starts_with("done")), "{made:?}");
            ask(writer, way, &write);
            std::thread::sleep(Duration::from_millis(300));
            done(maker, "commit");
        }
        let wrote = writer.until_ready();
        assert!(
            wrote.iter().any(|l| l.starts_with("done INSERT 0 1")),
            "{wrote:?}"
        );
        if *first != "maker" {
            ask(maker, 0, index);
            std::thread::sleep(Duration::from_millis(300));
        }
        done(writer, "commit");
        if *first != "maker" {
            let made = maker.until_ready();
            assert!(made.iter().any(|l| l.starts_with("done")), "{made:?}");
        }
        done(c, "set enable_seqscan = off");
        let found = done(c, "select count(*) from p1 where b > 0");
        assert_eq!(found[1], "row 1", "{round} {first}");
        if way == 1 {
            done(writer, "deallocate one");
        }
        done(c, "drop table p1");
    }
}
