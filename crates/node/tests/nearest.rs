//! `ORDER BY` a distance `LIMIT` a few through a search index on a running node: the rows are those that a
//! scan of the same transaction finds.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use client::Client;
use pscale_blob::{Faults, MemStore, TokioTimer};
use pscale_sim::Entropy;
use running::directory;
use searching::{ask, done, left, login, start, start_with, status, stop, until};

/// A search that fails if it looks at a row far away, as a scan does.
const NEAR: &str =
    "select id from t where 10 / (id - 900) is not null order by v <-> '[7.2,0]' limit 3";

#[test]
fn an_index_that_serves_is_read_and_one_that_does_not_is_not_missed() {
    let data = directory("nearest");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v vector(2), n int)",
    );
    done(
        &mut c,
        "insert into t select i, ('[' || i || ',0]')::vector, i % 3 from generate_series(0, 999) i",
    );
    assert!(ask(&mut c, NEAR).unwrap_err().contains("22012"));
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    let near = |c: &mut Client| ask(c, NEAR);
    assert_eq!(near(&mut c).unwrap(), ["7", "8", "6"]);
    // What this transaction did is there, and for no other.
    let mut other = login(&running);
    done(
        &mut c,
        "begin; delete from t where id = 7; insert into t values (2000, '[7.1,0]', 0); update t set n = 9 where id = 8",
    );
    assert_eq!(near(&mut c).unwrap(), ["2000", "8", "6"]);
    done(
        &mut c,
        "savepoint s; update t set v = null where id = 8; insert into t values (2001, '[7.2,0]', 0)",
    );
    assert_eq!(near(&mut c).unwrap(), ["2001", "2000", "6"]);
    done(&mut c, "rollback to s");
    assert_eq!(near(&mut c).unwrap(), ["2000", "8", "6"]);
    assert_eq!(near(&mut other).unwrap(), ["7", "8", "6"]);
    done(&mut c, "commit");
    assert_eq!(near(&mut other).unwrap(), ["2000", "8", "6"]);
    drop((c, other));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// The rows from before a column of vectors have what its default gave them, or none.
#[test]
fn an_index_over_an_added_column_has_the_rows_from_before() {
    let data = directory("nearest-added");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    for sql in [
        "create table t (id int primary key)",
        "insert into t select i from generate_series(1, 20) i",
        "alter table t add v vector(2) default '[7.2,0]', add w vector(2)",
        "insert into t select i, ('[' || i || ',0]')::vector, ('[' || i || ',0]')::vector from generate_series(100, 999) i",
        "create index i on t using hnsw (v vector_l2_ops)",
        "create index j on t using hnsw (w vector_l2_ops)",
    ] {
        done(&mut c, sql);
    }
    until(&mut c, "i", "ready");
    until(&mut c, "j", "ready");
    // Both fail if they look at a row far away, as a scan does.
    let near = |of: &str, n: usize| {
        format!(
            "select id from t where 10 / (id - 900) is not null order by {of} <-> '[7.2,0]' limit {n}"
        )
    };
    let mut before = ask(&mut c, &near("v", 20)).unwrap();
    before.sort_by_key(|id| id.parse::<u32>().unwrap());
    let all: Vec<String> = (1..=20).map(|i| i.to_string()).collect();
    assert_eq!(before, all);
    assert_eq!(ask(&mut c, &near("w", 3)).unwrap(), ["100", "101", "102"]);
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A portal goes on with what its session had written when it was bound.
#[test]
fn what_is_written_after_a_portal_was_opened_is_not_in_it() {
    let data = directory("nearest-portal");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, v vector(2))");
    done(
        &mut c,
        "insert into t select i, ('[' || i || ',0]')::vector from generate_series(0, 999) i",
    );
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    done(&mut c, "begin; insert into t values (2000, '[7.1,0]')");
    c.send(b'P', format!("\0{NEAR}\0\0\0").as_bytes());
    c.send(b'B', b"p\0\0\0\0\0\0\0\0");
    c.send(b'S', b"");
    c.until_ready();
    done(
        &mut c,
        "insert into t values (2001, '[7.2,0]'); delete from t where id in (7, 2000)",
    );
    c.send(b'E', b"p\0\0\0\0\0");
    c.send(b'S', b"");
    let rows = c.until_ready();
    assert_eq!(rows[..3], ["row 2000", "row 7", "row 8"], "{rows:?}");
    assert_eq!(ask(&mut c, NEAR).unwrap(), ["2001", "8", "6"]);
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// What came of all the searches of a run.
#[derive(Debug, Default)]
struct Seen {
    /// Rows found, and those among them that are as near as the scan's.
    found: usize,
    right: usize,
    /// Searches that did not look at a row far away.
    served: usize,
}

/// Searches with the index and without in one transaction, and compares.
fn compare(c: &mut Client, open: &mut bool, r: &mut Entropy, seen: &mut Seen) {
    let vector = |r: &mut Entropy| {
        let of: Vec<_> = (0..4)
            .map(|_| (r.below(21) as i64 - 10).to_string())
            .collect();
        format!("'[{}]'", of.join(","))
    };
    let query = match r.below(12) {
        0 => "null::vector".to_string(),
        1 => "'[0,0,0,0]'".to_string(),
        _ => vector(r),
    };
    let op = ["<->", "<#>", "<=>"][r.below(3) as usize];
    let filter = [
        "true",
        "n < 5",
        "n = 0",
        "n = 77",
        "10 / (id + 1) is not null",
        "10 / (id + 1) + n is not null",
    ][r.below(6) as usize];
    let limit = [1, 2, 5, 15, 100][r.below(5) as usize];
    let offset = [0, 3][r.below(2) as usize];
    let all = format!("select id, v {op} {query} from t where {filter}");
    let some = format!("{all} order by v {op} {query} limit {limit} offset {offset}");
    if filter.starts_with("10") {
        // An error would end the transaction.
        if !*open {
            let answer = ask(c, &some);
            seen.served += usize::from(answer.is_ok());
            assert!(answer.is_ok() || answer.unwrap_err().contains("22012"));
        }
        return;
    }
    // More clusters than an index was calibrated for, or not.
    let (ef, probes) = (
        [1, 40, 200][r.below(3) as usize],
        [1, 4][r.below(2) as usize],
    );
    done(
        c,
        &format!("set hnsw.ef_search = {ef}; set ivfflat.probes = {probes}"),
    );
    let mut answers = || {
        let by_index = ask(c, &some)?;
        done(c, "set enable_indexscan = off");
        let (by_scan, all) = (ask(c, &some)?, ask(c, &all)?);
        done(c, "set enable_indexscan = on");
        Ok::<_, String>((by_index, by_scan, all))
    };
    let (by_index, by_scan, all) = match answers() {
        Ok(rows) => rows,
        // A transaction that cannot be serialized may learn so when it reads.
        Err(e) => {
            assert!(*open && e.contains("40001"), "{some}: {e}");
            done(c, "rollback");
            *open = false;
            return;
        }
    };
    assert_eq!(by_index.len(), by_scan.len(), "{some}");
    let all: BTreeSet<_> = all.into_iter().collect();
    let distinct: BTreeSet<_> = by_index.iter().collect();
    assert_eq!(distinct.len(), by_index.len(), "{some}: {by_index:?}");
    let missing: Vec<_> = by_index.iter().filter(|r| !all.contains(*r)).collect();
    assert!(missing.is_empty(), "{some}: no scan has {missing:?}");
    // Null after NaN after all others, as `ORDER BY` has them.
    let distance = |r: &String| match r.split_once(" | ").unwrap().1 {
        "null" => (2, 0.0),
        "NaN" => (1, 0.0),
        d => (0, d.parse::<f64>().unwrap()),
    };
    let distances: Vec<_> = by_index.iter().map(distance).collect();
    assert!(distances.is_sorted(), "{some}: {by_index:?}");
    seen.found += by_scan.len();
    let pairs = distances.iter().zip(by_scan.iter().map(distance));
    seen.right += pairs.filter(|(a, b)| *a == b).count();
}

/// AC-85, AC-88: whatever the transactions do, whatever goes to files, and whether the index serves, is
/// built or is behind.
fn random(seed: u64) {
    let data = directory(&format!("nearest-random-{seed}"));
    let store = MemStore::new(Arc::new(TokioTimer::new()), seed);
    let mut running = start_with(&data, Some(&store), 1 << 20);
    let mut r = Entropy::new(seed);
    let mut seen = Seen::default();
    let mut c: Vec<_> = (0..3).map(|_| login(&running)).collect();
    done(
        &mut c[0],
        "create table t (id int primary key, v vector(4), n int, pad text)",
    );
    done(
        &mut c[0],
        "insert into t values (-1, '[900,900,900,900]', -1, '')",
    );
    done(
        &mut c[0],
        "insert into t select i, ('[' || i % 21 - 10 || ',' || i % 17 - 8 || ',' || i % 13 - 6 || ',' || i % 5 || ']')::vector, i % 10, '' from generate_series(0, 599) i",
    );
    for (name, class) in [("l2", "l2"), ("ip", "ip"), ("cos", "cosine")] {
        done(
            &mut c[0],
            &format!("create index {name} on t using hnsw (v vector_{class}_ops)"),
        );
    }
    let mut open = [false; 3];
    for step in 0..500 {
        let at = r.below(3) as usize;
        // Each has keys of its own, so none waits for another.
        let id = r.below(300) * 3 + at as u64;
        let vector = match r.below(10) {
            0 => "null".to_string(),
            1 => "'[0,0,0,0]'".to_string(),
            _ => format!(
                "'[{},{},1,{}]'",
                r.below(21) as i64 - 10,
                r.below(9),
                r.below(5)
            ),
        };
        let sql = match r.below(16) {
            0 if !open[at] => {
                let level =
                    ["read committed", "repeatable read", "serializable"][r.below(3) as usize];
                open[at] = true;
                format!("begin isolation level {level}")
            }
            1 if open[at] => "savepoint s".to_string(),
            2 if open[at] => "rollback to s".to_string(),
            0..=2 => {
                open[at] = false;
                ["commit", "commit", "rollback"][r.below(3) as usize].to_string()
            }
            3 => format!("delete from t where id = {id}"),
            4 => format!("update t set n = {} where id = {id}", r.below(10)),
            5 => format!("update t set pad = repeat('x', 3000) where id % 3 = {at} and id < {id}"),
            6..=8 => format!(
                "delete from t where id = {id}; insert into t values ({id}, {vector}, {}, '')",
                r.below(10)
            ),
            _ => {
                compare(&mut c[at], &mut open[at], &mut r, &mut seen);
                continue;
            }
        };
        let answer = c[at].query(&sql);
        if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
            // No such savepoint, a transaction that cannot be serialized, or no memory until files have some.
            assert!(
                ["3B001", "40001", "53200"]
                    .iter()
                    .any(|code| e.contains(code)),
                "{sql}: {e}"
            );
            c[at].query("rollback");
            open[at] = false;
        }
        if step % 120 == 60 {
            for name in ["l2", "ip", "cos"] {
                until(&mut c[0], name, "ready");
            }
        }
        if step % 170 == 169 {
            c.clear();
            stop(running);
            running = start_with(&data, Some(&store), 1 << 20);
            c = (0..3).map(|_| login(&running)).collect();
            open = [false; 3];
        }
    }
    drop(c);
    stop(running);
    assert!(seen.served > 10 && seen.found > 500, "{seen:?}");
    assert!(seen.right * 100 >= seen.found * 95, "{seen:?}");
    std::fs::remove_dir_all(&data).unwrap();
}

/// An index build between two turns has a snapshot open, and with it the store. The node stops as soon as it
/// waits for the object store, which is while one of the builds has its turn.
#[test]
fn a_node_that_stops_while_it_builds_indexes_lets_go_of_its_files() {
    let data = directory("nearest-stopped");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    store.set_faults(Faults {
        latency: Duration::from_millis(20),
        ..Faults::NONE
    });
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v vector(64)); insert into t select i, ('[' || repeat(i % 97 || ',', 63) || i || ']')::vector from generate_series(1, 5000) i",
    );
    for name in ["a", "b", "c", "d"] {
        let sql = format!("create index {name} on t using hnsw (v vector_l2_ops)");
        done(&mut c, &sql);
    }
    until(&mut c, "a", "ready");
    let last = status(&mut c, "d");
    drop(c);
    stop(running);
    assert_eq!(last, "building");
    assert!(left(&data));
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn searches_find_what_scans_of_the_same_transaction_find() {
    random(1);
}

#[test]
fn they_do_so_for_other_seeds() {
    random(2);
    random(3);
}
