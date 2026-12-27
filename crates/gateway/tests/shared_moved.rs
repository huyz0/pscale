//! Databases whose rows or entries were written anew, or lack what a column was added with, still run each other's
//! plans, and each reads what is its own (OQ-122).

#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "support/server.rs"]
mod server;
#[path = "support/sessions.rs"]
#[allow(dead_code)]
mod sessions;
#[path = "support/sharing.rs"]
mod sharing;

use pscale_gateway::Settings;
use server::{cell, common};
use sharing::{Client, Node, over_threads};

const TABLES: &str = "create table t (id bigserial primary key, a int, b text, c int unique);
     create index t_a on t (a, b);
     create index t_b on t (b);
     create table s (id int primary key, t bigint references t, v text);
     create index s_t on s (t);
     create materialized view m as select id, a, b from t;
     create unique index m_id on m (id);
     create index m_a on m (a)";

/// Rows of database `d`, as many as say that a `TRUNCATE` leaves them behind.
fn fill(d: &str) -> String {
    format!(
        "insert into t (a, b, c) select i % 90, '{d}' || i % 70, i from generate_series(1, 700) i;
         insert into s select row_number() over (order by id), id, '{d}' || a from t order by id limit 600"
    )
}

/// What each database may have done without having another schema for it.
const ANEW: [&[&str]; 6] = [
    &["truncate t cascade", "FILL"],
    &["truncate t restart identity cascade", "FILL"],
    &["refresh materialized view m"],
    &["refresh materialized view concurrently m"],
    &["alter table t add column at text default current_database()"],
    &[
        "alter table t add column at text default current_database()",
        "truncate s, t restart identity",
        "FILL",
        "refresh materialized view m",
    ],
];

/// Each way to rows, in what a session reads and writes.
const ASKED: [&str; 25] = [
    "select * from t where id = 7",
    "select count(*), min(b), max(b) from t",
    "select * from t where a = 7 order by id",
    "select a, b from t where a = 7 order by b",
    "select b from t where a > 5 and a < 9 order by a, b limit 9",
    "select * from t order by a desc, b desc limit 5",
    "select * from t where c in (3, 5, 8) order by c",
    "select * from t where b = 'x7' or b = 'y7' or b = 'z7' order by id",
    "select t.*, s.v from t join s on s.t = t.id where t.a = 7 order by t.id, s.id",
    "select t.b, s.v from s join t on s.t = t.id where s.id < 9 order by s.id",
    "select count(*) from t where not exists (select 1 from s where s.t = t.id)",
    "select t.b, t.c from t where id = (select min(t) from s)",
    "select * from m where id = 7",
    "select * from m where a = 7 order by id",
    "select count(*), max(b) from m",
    "select t.b, m.b from t join m on m.id = t.id where t.a = 5 order by t.id",
    "select id, b from t where a = 7 order by id for update",
    "update t set b = b || '!' where id = 7 returning *",
    "update t set b = b || '?' where a = 8 returning id, b",
    "insert into t (id, a, b, c) values (9000, 7, 'more', 7) on conflict (c) do update set b = excluded.b returning id, a, b, c",
    "insert into t (a, b) values (7, 'last') returning *",
    "insert into s values (9001, 9001, 'none')",
    "delete from s where t = 11 returning v",
    "delete from t where id = 11 returning b, c",
    "delete from t where id = 12",
];

async fn anew(c: &mut Client<'_>, d: &str, change: &[&str]) {
    for sql in change {
        match *sql {
            "FILL" => c.done(&fill(d)).await,
            sql => c.done(sql).await,
        };
    }
}

/// AC-812, AC-813: `y` was only defined after the change that `x` had, or had it several times, and runs what `x` planned: no
/// more plans are held, and the answers are those of a node that shares none.
#[test]
fn what_was_written_anew_is_read_by_the_plans_of_others() {
    over_threads(async {
        for change in ANEW {
            let nodes = [16 << 20, 0].map(|common_plans| {
                Node::new(Settings {
                    common_plans,
                    ..Settings::default()
                })
            });
            let mut answers = Vec::new();
            for node in &nodes {
                let mut all = Vec::new();
                for (d, times) in [("x", 1), ("y", 2), ("z", 1)] {
                    let mut c = node.login(d).await;
                    c.done(TABLES).await;
                    c.done(&fill(d)).await;
                    c.done("refresh materialized view m").await;
                    if times == 2 {
                        // Its numbers are not those of the others.
                        for sql in ["truncate t cascade", "FILL", "refresh materialized view m"] {
                            anew(&mut c, d, &[sql]).await;
                        }
                    }
                    anew(&mut c, d, change).await;
                    all.push(c);
                }
                let mut held = Vec::new();
                let mut told = Vec::new();
                for (c, d) in all.iter_mut().zip(["x", "y", "z"]) {
                    for sql in ASKED {
                        let answer = c.query(sql).await;
                        told.push((d, sql, answer));
                        if let Some(at) = sql.find("= 7") {
                            let sql = [&sql[..at], "= $1", &sql[at + 3..]].concat();
                            told.push((d, "prepared", c.prepared(&sql, "7").await));
                        }
                    }
                    held.push(node.held());
                }
                answers.push(told);
                if node.held() > 0 {
                    // One that was made by what runs counted takes the place of another.
                    assert!(held.iter().all(|h| *h <= held[0]), "{change:?} {held:?}");
                }
            }
            assert!(nodes[0].held() > 0 && nodes[1].held() == 0);
            for (ours, theirs) in answers[0].iter().zip(&answers[1]) {
                assert_eq!(ours, theirs, "{change:?}");
            }
            // Each has met its own rows.
            for (d, sql, answer) in &answers[0] {
                if *sql == ASKED[1] {
                    let row = answer.iter().find(|m| m.starts_with('D')).unwrap();
                    assert!(row.contains(&format!("{d}0")), "{change:?} {row}");
                }
            }
        }
    });
}

/// AC-813: a statement that a session has prepared reads the rows that are there when it runs, wherever they are now.
#[test]
fn a_prepared_statement_follows_the_rows() {
    over_threads(async {
        let node = Node::new(Settings::default());
        let mut c = node.login("x").await;
        let mut other = node.login("x").await;
        c.done(TABLES).await;
        c.done(&fill("x")).await;
        c.done("prepare p as select b from t where a = $1 order by id limit 1")
            .await;
        c.done("prepare q as select b from m where a = $1 order by id limit 1")
            .await;
        for n in 0..4 {
            for (change, own) in [
                ("truncate t cascade", false),
                ("FILL", true),
                ("refresh materialized view m", true),
            ] {
                let d = format!("n{n}_");
                anew(if n % 2 == 0 { &mut c } else { &mut other }, &d, &[change]).await;
                let mut found = Vec::new();
                for sql in ["execute p (7)", "execute q (7)"] {
                    let answer = c.done(sql).await;
                    let row = answer.iter().find(|m| m.starts_with('D')).cloned();
                    found.push(row.is_some_and(|r| r.ends_with(&format!("{d}7"))));
                }
                assert_eq!(found[0], own, "{n} {change}");
                assert_eq!(found[1], change.starts_with("refresh"), "{n} {change}");
            }
        }
    });
}

/// AC-813: who began before keeps what it saw, or is told that it cannot be read any more.
#[test]
fn a_snapshot_from_before_is_not_shown_what_came_after() {
    over_threads(async {
        for (change, code) in [
            (ANEW[0], "40001"),
            (ANEW[1], "40001"),
            // Those are done with the rows where they were.
            (&["create index t_c on t (c, a)"][..], ""),
        ] {
            let node = Node::new(Settings::default());
            let (mut c, mut old) = (node.login("x").await, node.login("x").await);
            c.done(TABLES).await;
            c.done(&fill("x")).await;
            let asked = [ASKED[0], ASKED[2], ASKED[6], ASKED[1]];
            old.done("begin isolation level repeatable read; select 1 from s limit 1")
                .await;
            let mut before = Vec::new();
            for sql in asked {
                before.push(c.done(sql).await);
            }
            anew(&mut c, "later", change).await;
            for (sql, before) in asked.iter().zip(before) {
                old.done("savepoint a").await;
                let answer = old.query(sql).await;
                match code {
                    "" => assert_eq!(
                        answer.last().map(|_| &answer[..answer.len() - 1]),
                        Some(&before[..before.len() - 1]),
                        "{sql}"
                    ),
                    code => {
                        assert!(answer.iter().any(|m| m.contains(code)), "{sql} {answer:?}");
                        old.done("rollback to a").await;
                    }
                }
            }
        }
    });
}

/// AC-813: an entry that comes into the way after the statement began is known for one of the index that
/// `ON CONFLICT` names, wherever its entries are.
#[test]
fn what_comes_into_the_way_is_known() {
    over_threads(async {
        let node = Node::new(Settings::default());
        let (mut c, mut other) = (node.login("x").await, node.login("x").await);
        c.done(TABLES).await;
        for d in ["x", "y"] {
            c.done(&fill(d)).await;
            c.done("truncate t cascade").await;
        }
        for (n, act) in ["nothing", "update set b = excluded.b"].iter().enumerate() {
            c.done(&format!(
                "begin; insert into t (b, c) values ('first', {n})"
            ))
            .await;
            let sql =
                format!("insert into t (b, c) values ('second', {n}) on conflict (c) do {act}");
            let mut waits = std::pin::pin!(other.done(&sql));
            let soon = std::time::Duration::from_millis(200);
            let early = tokio::time::timeout(soon, waits.as_mut()).await;
            assert!(early.is_err(), "{early:?}");
            c.done("commit").await;
            waits.await;
            let found = c.query(&format!("select b from t where c = {n}")).await;
            let wanted = ["first", "second"][n];
            assert!(found.iter().any(|m| m.contains(wanted)), "{found:?}");
        }
    });
}

/// AC-811: an index keeps its number in all that names it by that.
#[test]
fn an_index_that_is_named_by_its_number_is_written_anew() {
    over_threads(async {
        let node = Node::new(Settings::default());
        let mut c = node.login("x").await;
        c.done(TABLES).await;
        c.done(&fill("x")).await;
        c.done(
            "create view names as select 't_a'::regclass as a, 't_c_key'::regclass as c;
             create table uses (a oid default 't_a'::regclass)",
        )
        .await;
        let sql =
            "select a::text || ' ' || c::text, a::oid::text || ' ' || c::oid::text from names";
        let before = c.done(sql).await;
        assert!(
            before.iter().any(|m| m.contains("t_a t_c_key")),
            "{before:?}"
        );
        for change in ["alter table t alter c type bigint", "truncate t cascade"] {
            c.done(change).await;
            assert_eq!(c.done(sql).await, before, "{change}");
        }
        c.done("insert into uses default values").await;
        let same = "select 1 from uses, pg_class where uses.a = pg_class.oid and relname = 't_a'";
        assert!(c.done(same).await.iter().any(|m| m.starts_with('D')));
    });
}

/// AC-813: a foreign key that refers to a unique index finds its entries wherever they are.
#[test]
fn a_reference_is_found_by_an_index_written_anew() {
    over_threads(async {
        let node = Node::new(Settings::default());
        let mut c = node.login("x").await;
        c.done(TABLES).await;
        c.done("create table r (c int references t (c))").await;
        for d in ["x", "y", "z"] {
            c.done(&fill(d)).await;
            c.done("insert into r values (7)").await;
            let none = c.query("insert into r values (7000)").await;
            assert!(none.iter().any(|m| m.contains("23503")), "{d} {none:?}");
            c.done("delete from s").await;
            let referred = c.query("delete from t where c = 7").await;
            assert!(
                referred.iter().any(|m| m.contains("23503")),
                "{d} {referred:?}"
            );
            c.done("delete from r; delete from t where c = 7").await;
            c.done("truncate t cascade").await;
        }
    });
}
