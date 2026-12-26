//! `DROP INDEX` in a database spread over groups, beside SERIALIZABLE transactions that read by it:
//! the index lies with its table in one group, and the catalog in another.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use client::Client;
use nodes::Nodes;

fn done(c: &mut Client, sql: &str) {
    let answer = c.query(sql);
    let failed = answer.iter().any(|l| l.starts_with("error"));
    assert!(!failed, "{sql}: {answer:?}");
}

/// Whether `sql` goes through; otherwise it got `40001`, and its transaction is over.
fn goes(c: &mut Client, sql: &str) -> bool {
    let answer = c.query(sql);
    let Some(e) = answer.iter().find(|l| l.starts_with("error")) else {
        return true;
    };
    assert!(e.contains("C 40001"), "{sql}: {answer:?}");
    c.query("rollback");
    false
}

const BEGIN: &str = "begin isolation level serializable";
const READ: &str = "select a from t where b = 7";
/// What lets the index go, or stores its entries or the rows anew.
const CHANGES: [&str; 3] = [
    "drop index tb",
    "alter table t alter b type bigint",
    "alter table t drop constraint t_pkey",
];
/// Statements that read of the rows themselves.
const OF_ROWS: [&str; 2] = [
    "select b from t where a = 1",
    "select count(*) from t where b + 0 = 7",
];

#[test]
fn a_drop_hides_no_cycle_over_groups() {
    let nodes = Nodes::spread("dropped-index");
    let mut all: Vec<Client> = (1..=3).map(|n| nodes.client_of(n, "o")).collect();
    let [d, r, w] = &mut all[..] else {
        unreachable!()
    };
    for c in [&mut *d, &mut *r, &mut *w] {
        done(c, "set enable_seqscan = off");
    }
    done(
        d,
        "create table u (a int primary key) with (pscale.group = 3)",
    );
    for group in 1..=3 {
        let with = format!("with (pscale.group = {group})");
        done(
            d,
            &format!("create table t (a int primary key, b int) {with}"),
        );
        let of_rows = CHANGES[1..]
            .iter()
            .flat_map(|c| OF_ROWS.map(|r| (*c, r, false)));
        let of_index = CHANGES
            .iter()
            .flat_map(|c| [false, true].map(|undone| (*c, READ, undone)));
        for (change, read, undone) in of_index.chain(of_rows) {
            done(d, "drop table t");
            done(
                d,
                &format!("create table t (a int primary key, b int) {with}"),
            );
            done(d, "create index tb on t (b)");
            done(r, BEGIN);
            done(r, "insert into u values (1)");
            if undone {
                done(r, "savepoint a");
            }
            done(r, read);
            if undone {
                done(r, "rollback to a");
            }
            done(d, change);
            done(w, BEGIN);
            done(w, "select a from u");
            done(w, "insert into t values (1, 7)");
            done(w, "commit");
            assert!(!goes(r, "commit"), "{group} {undone}: {change}, {read}");
        }
        // A table that goes takes what was read of it along, as if its rows were deleted.
        done(r, BEGIN);
        done(r, "insert into u values (1)");
        done(r, READ);
        done(d, "drop table t");
        assert!(!goes(r, "commit"), "{group}");
        done(
            d,
            &format!("create table t (a int primary key, b int) {with}"),
        );
        // Who only read is not refused, and nobody waits for it.
        done(d, "create index tb on t (b)");
        done(r, BEGIN);
        done(r, READ);
        done(r, "select a from u");
        done(d, "drop index tb");
        done(d, "insert into t values (1, 7)");
        done(r, READ);
        done(r, "commit");
        done(d, "drop table t");
    }
}
