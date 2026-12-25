//! `DROP INDEX` beside SERIALIZABLE transactions: what one read of an index tells which writes it
//! missed, though those come once the index is gone.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use client::Client;

/// Sessions of a server with a table `t`, an index `tb` of its column `b`, and a table `u`.
struct Sessions(
    Vec<Client>,
    #[allow(dead_code, reason = "it stops when dropped")] server::Running,
);

impl Sessions {
    fn start(n: usize) -> Self {
        let server = server::start(pscale_gateway::Settings::default());
        let login = |_| Client::login(&server.addr, &[("database", "o")]).unwrap();
        let mut all = Sessions((0..n).map(login).collect(), server);
        all.done(0, "create table t (a int primary key, b int)");
        all.done(0, "create table u (a int primary key)");
        all.done(0, "create table v (x int primary key)");
        all.done(0, "insert into v values (7)");
        all.done(0, "create index tb on t (b)");
        for i in 0..n {
            all.done(i, "set enable_seqscan = off");
        }
        all
    }

    fn done(&mut self, who: usize, sql: &str) -> Vec<String> {
        let answer = self.0[who].query(sql);
        assert!(
            !answer.iter().any(|l| l.starts_with("error")),
            "{sql}: {answer:?}"
        );
        answer
    }

    /// Whether each of these goes through; the rest is not asked for once one gets `40001`.
    fn goes(&mut self, who: usize, all: &[&str]) -> bool {
        for sql in all {
            let answer = self.0[who].query(sql);
            if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
                assert!(e.contains("C 40001"), "{sql}: {answer:?}");
                self.done(who, "rollback");
                return false;
            }
        }
        true
    }
}

const BEGIN: &str = "begin isolation level serializable";
/// These read no row of `t` by the index, so that nothing but the range says what was read.
const READS: &[&[&str]] = &[
    &["select a from t where b = 7"],
    // The client has seen what a statement read that is undone.
    &[
        "savepoint a",
        "select a from t where b = 7",
        "rollback to a",
    ],
    &["select t.a from v join t on t.b = v.x"],
];

/// One reads `t` by the index and writes `u`, the other reads `u` and writes `t`: with the index
/// dropped at any point between them, one of the two fails.
#[test]
fn a_drop_hides_no_cycle() {
    let mut s = Sessions::start(3);
    for read in READS {
        for reader_first in [false, true] {
            for dropped_at in 0..4 {
                let what = format!("{read:?} {reader_first} {dropped_at}");
                s.done(1, BEGIN);
                s.done(1, "insert into u values (1)");
                s.done(2, BEGIN);
                s.done(2, "select a from u");
                read.iter().for_each(|sql| drop(s.done(1, sql)));
                let mut on = [true; 2];
                let steps: [(usize, &[&str]); 3] = match reader_first {
                    true => [
                        (1, &["commit"]),
                        (2, &["insert into t values (1, 7)"]),
                        (2, &["commit"]),
                    ],
                    false => [
                        (2, &["insert into t values (1, 7)"]),
                        (2, &["commit"]),
                        (1, &["commit"]),
                    ],
                };
                for (at, (who, sql)) in steps.into_iter().enumerate() {
                    // Not while the other one writes the table: it would wait for that.
                    let writes = on[1] && at == if reader_first { 2 } else { 1 };
                    if at == dropped_at && !writes {
                        s.done(0, "drop index tb");
                    }
                    if on[who - 1] {
                        on[who - 1] = s.goes(who, sql);
                    }
                }
                assert!(on[0] != on[1], "{what}: {on:?}");
                s.done(0, "drop index if exists tb");
                s.done(0, "create index tb on t (b)");
                s.done(0, "delete from t");
                s.done(0, "delete from u");
            }
        }
    }
}

/// What stores the rows or the index's entries anew, and what takes them back to where they were.
const REWRITES: [[&str; 2]; 2] = [
    [
        "alter table t alter b type bigint",
        "alter table t alter b type int",
    ],
    [
        "alter table t drop constraint t_pkey",
        "alter table t add primary key (a)",
    ],
];

/// One read `t` before its rows were stored anew and wrote `u`; who comes after reads `u` and writes
/// what the first one missed.
#[test]
fn a_rewrite_hides_no_cycle() {
    let mut s = Sessions::start(3);
    let rows: &[&[&str]] = &[
        &["select b from t where a = 1"],
        &["select count(*) from t where b + 0 = 7"],
    ];
    for read in READS.iter().chain(rows) {
        for change in REWRITES {
            for (times, change) in [&change[..1], &change[..]].into_iter().enumerate() {
                s.done(1, BEGIN);
                s.done(1, "insert into u values (1)");
                read.iter().for_each(|sql| drop(s.done(1, sql)));
                change.iter().for_each(|sql| drop(s.done(0, sql)));
                s.done(2, BEGIN);
                s.done(2, "select a from u");
                s.done(2, "insert into t values (1, 7)");
                s.done(2, "commit");
                assert!(!s.goes(1, &["commit"]), "{read:?} {change:?}");
                s.done(0, "delete from t");
                s.done(0, "delete from u");
                if times == 0 {
                    s.done(0, REWRITES.iter().find(|r| r[0] == change[0]).unwrap()[1]);
                }
            }
        }
    }
}

/// Who only read by the index goes on, and is not waited for.
#[test]
fn a_drop_waits_for_no_reader() {
    let mut s = Sessions::start(2);
    for level in ["read committed", "repeatable read", "serializable"] {
        s.done(1, &format!("begin isolation level {level}"));
        READS[0].iter().for_each(|sql| drop(s.done(1, sql)));
        s.done(0, "drop index tb");
        s.done(0, "insert into t values (1, 7)");
        READS[2].iter().for_each(|sql| drop(s.done(1, sql)));
        s.done(1, "commit");
        s.done(0, "delete from t");
        s.done(0, "create index tb on t (b)");
    }
}

/// A drop that is on its way to the log is in the snapshots taken meanwhile: a plan made then does
/// not read by the index, which lacks the rows written after it was dropped.
#[test]
fn a_snapshot_has_no_index_that_was_dropped_before_it() {
    let mut s = Sessions::start(3);
    let mut others = s.0.split_off(1);
    let over = AtomicBool::new(false);
    std::thread::scope(|threads| {
        for (c, level) in others.iter_mut().zip(["repeatable read", "serializable"]) {
            let over = &over;
            threads.spawn(move || {
                while !over.load(Relaxed) {
                    c.query(&format!("begin isolation level {level}"));
                    let by_index = c.query("select count(*) from t where b = 7");
                    let by_row = c.query("select count(*) from t where b + 0 = 7");
                    c.query("rollback");
                    // One at SERIALIZABLE may fail instead.
                    if !by_index[0].starts_with("error") && !by_row[0].starts_with("error") {
                        assert_eq!(by_index, by_row, "{level}");
                    }
                }
            });
        }
        for a in 0..300 {
            s.done(0, "begin");
            s.done(0, "drop index tb");
            s.done(0, &format!("insert into t values ({a}, 7)"));
            s.done(0, "commit");
            s.done(0, "create index tb on t (b)");
        }
        over.store(true, Relaxed);
    });
}
