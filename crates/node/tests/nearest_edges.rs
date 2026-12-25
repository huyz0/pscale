//! `ORDER BY` a distance `LIMIT` a few where its index does not serve, and where the statement is not to go on.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, config, done, login, start, start_as, start_with, stop, until};

fn store() -> MemStore {
    MemStore::new(Arc::new(TokioTimer::new()), 1)
}

/// Rows `from..to` at `[id, 0]`.
fn fill(c: &mut Client, from: u32, to: u32) {
    done(
        c,
        &format!(
            "insert into t select i, ('[' || i || ',0]')::vector from generate_series({from}, {to} - 1) i"
        ),
    );
}

/// Whether the rows nearest to `[at, 0]` came by the index: that they are the right ones is seen here.
fn by_index(c: &mut Client, at: u32) -> bool {
    let sql =
        |cond: &str| format!("select id from t where {cond} order by v <-> '[{at}.2,0]' limit 3");
    let right = [at, at + 1, at - 1].map(|i| i.to_string());
    assert_eq!(ask(c, &sql("true")).unwrap(), right);
    // Only who looks at a row far away divides by zero.
    match ask(c, &sql("10 / (id - 900) is not null")) {
        Ok(rows) => {
            assert_eq!(rows, right);
            true
        }
        Err(e) => {
            assert!(e.contains("22012"), "{e}");
            false
        }
    }
}

/// AC-88: no store, no index yet in the transaction's catalog, one that it made itself, one that is
/// gone, one of another measure, and more own rows than are laid over an index.
#[test]
fn an_index_that_does_not_serve_is_done_without() {
    const TABLE: &str = "create table t (id int primary key, v vector(2))";
    const INDEX: &str = "create index i on t using hnsw (v vector_l2_ops)";
    let data = directory("nearest-none");
    let running = start(&data, None);
    let mut c = login(&running);
    done(&mut c, TABLE);
    fill(&mut c, 0, 1000);
    done(&mut c, INDEX);
    assert!(!by_index(&mut c, 7));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();

    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    done(&mut c, TABLE);
    fill(&mut c, 0, 1000);
    let mut early = login(&running);
    done(&mut early, "begin isolation level repeatable read");
    assert_eq!(ask(&mut early, "select count(*) from t").unwrap(), ["1000"]);
    done(&mut c, "begin");
    done(&mut c, INDEX);
    assert!(!by_index(&mut c, 7));
    done(&mut c, "rollback");
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    assert!(by_index(&mut c, 7));
    assert!(!by_index(&mut early, 7));
    done(&mut early, "rollback");
    let other =
        "select id from t where 10 / (id - 900) is not null order by v <=> '[7.2,0]' limit 3";
    assert!(ask(&mut c, other).unwrap_err().contains("22012"));
    // Dropped in this transaction, and for all.
    done(&mut c, "begin; drop index i");
    assert!(!by_index(&mut c, 7));
    assert!(by_index(&mut early, 7));
    done(&mut c, "rollback; drop index i");
    assert!(!by_index(&mut early, 7));
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    assert!(by_index(&mut early, 7));
    drop((c, early));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Of rows as large as these a transaction has soon more than it lays over an index.
#[test]
fn many_own_rows_are_scanned_with_the_others() {
    let data = directory("nearest-own");
    let running = start_with(&data, Some(&store()), 256 << 20);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v vector(2), pad text)",
    );
    done(
        &mut c,
        "insert into t select i, ('[' || i || ',0]')::vector, '' from generate_series(0, 3999) i",
    );
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    done(&mut c, "begin; delete from t where id = 8");
    let pads = |c: &mut Client, from: u32| {
        done(
            c,
            &format!(
                "insert into t select i, '[7.3,0]', repeat('x', 100000) from generate_series({from}, {from} + 79) i"
            ),
        );
    };
    let near = "select count(*) from (select id from t where 10 / (id - 900) is not null order by v <-> '[7.3,0]' limit 100) s where id >= 5000";
    pads(&mut c, 5000);
    assert_eq!(ask(&mut c, near).unwrap(), ["80"]);
    pads(&mut c, 6000);
    pads(&mut c, 7000);
    assert!(ask(&mut c, near).unwrap_err().contains("22012"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A statement that has no memory for a search still has some for a scan.
#[test]
fn own_rows_without_memory_for_them_are_scanned_with_the_others() {
    let data = directory("nearest-memory");
    let mut of = config(&data, Some(&store()));
    of.sql.query_memory = 1 << 20;
    let running = start_as(of);
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, v vector(2))");
    fill(&mut c, 0, 1000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    assert!(by_index(&mut c, 7));
    done(&mut c, "begin");
    for from in (0..30_000).step_by(1000) {
        fill(&mut c, 2000 + from, 3000 + from);
    }
    assert!(!by_index(&mut c, 7));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// If it is others that have the memory for all queries, a search fails, and does not turn into a scan that is
/// slow for a reason nobody sees.
#[test]
fn a_search_without_memory_because_of_others_fails() {
    let data = directory("nearest-others");
    let mut of = config(&data, Some(&store()));
    of.sql.all_query_memory = 8 << 20;
    of.cache.memory = 1 << 30;
    let running = start_as(of);
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, v vector(2))");
    fill(&mut c, 0, 20_000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    let near = |rows: u32| {
        format!(
            "select id from t where 10 / (id - 900) is not null order by v <-> '[7.2,0]' limit {rows}"
        )
    };
    assert_eq!(ask(&mut c, &near(400)).unwrap().len(), 400);
    // Others take what one database may have, but for less than 64 KB.
    let mut others = Vec::new();
    let mut rows = 4096;
    while rows >= 64 {
        let mut other = login(&running);
        done(&mut other, "begin");
        let sorted = format!(
            "declare k cursor for select repeat('x', 1000) || i from generate_series(1, {rows}) i order by 1"
        );
        done(&mut other, &sorted);
        match ask(&mut other, "fetch 1 from k") {
            Ok(_) => others.push(other),
            Err(e) => {
                assert!(e.contains("53200"), "{e}");
                rows /= 2;
            }
        }
    }
    let refused = |c: &mut Client, sql: &str| {
        let e = ask(c, sql).unwrap_err();
        assert!(e.contains("memory for all queries"), "{e}");
    };
    assert!(by_index(&mut c, 7), "a small one goes on");
    refused(&mut c, &near(400));
    done(&mut c, "begin");
    fill(&mut c, 30_000, 32_000);
    refused(&mut c, &near(3));
    done(&mut c, "rollback");
    drop(others);
    let begun = Instant::now();
    while ask(&mut c, &near(400)).is_err() {
        assert!(begun.elapsed() < Duration::from_secs(60), "they are gone");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// An index that is not open yet makes no statement wait longer than a scan takes; it opens meanwhile.
#[test]
fn a_statement_does_not_wait_for_an_index_to_open() {
    let data = directory("nearest-opens");
    let store = store();
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, v vector(2))");
    fill(&mut c, 0, 3000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    drop(c);
    stop(running);
    let mut of = config(&data, Some(&store));
    of.sql.search_wait = Duration::ZERO;
    let running = start_as(of);
    let mut c = login(&running);
    // At this level nobody says how many rows there are, so it does not wait at all.
    done(&mut c, "begin isolation level serializable");
    let sql = "select id from t where 10 / (id - 900) is not null order by v <-> '[7.2,0]' limit 3";
    assert!(ask(&mut c, sql).unwrap_err().contains("22012"));
    done(&mut c, "rollback");
    // Nobody waits for it any more.
    let begun = Instant::now();
    while !by_index(&mut c, 7) {
        assert!(begun.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Long keys are counted: a search for many of them has no memory where one for a few has.
#[test]
fn long_keys_count_against_the_query() {
    let data = directory("nearest-keys");
    let mut of = config(&data, Some(&store()));
    of.cache.memory = 1 << 30;
    of.sql.query_memory = 4 << 20;
    let running = start_as(of);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id text primary key, n int, v vector(2))",
    );
    done(
        &mut c,
        "insert into t select repeat('k', 1000) || i, i, ('[' || i || ',0]')::vector from generate_series(0, 9999) i",
    );
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    let near = |rows: u32| {
        format!(
            "select n from t where 10 / (n - 9000) is not null order by v <-> '[7.2,0]' limit {rows}"
        )
    };
    assert_eq!(ask(&mut c, &near(2)).unwrap(), ["7", "8"]);
    assert_eq!(ask(&mut c, &near(300)).unwrap().len(), 300);
    assert!(ask(&mut c, &near(1000)).unwrap_err().contains("22012"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// What another index finds is read by that if it is little: only then do two serializable
/// transactions that read and write different rows not meet.
#[test]
fn a_few_rows_that_another_index_finds_are_read_by_it() {
    let data = directory("nearest-paths");
    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v vector(2), n int)",
    );
    done(
        &mut c,
        "insert into t select i, ('[' || i || ',0]')::vector, case when i < 990 then i % 10 else i end from generate_series(0, 14999) i",
    );
    done(&mut c, "create index n on t (n)");
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    let near =
        |cond: &str| format!("select id from t where {cond} order by v <-> '[501.2,0]' limit 2");
    for (cond, right) in [
        ("n = 3", ["503", "493"]),
        ("id = 7", ["7", ""]),
        ("n in (3, 4)", ["503", "504"]),
        ("n between 1100 and 1200", ["1100", "1101"]),
        // Many: the nearest of them are asked of the index.
        ("n < 9000 and 10 / (id - 8000) is not null", ["501", "502"]),
        ("n > 5000", ["5001", "5002"]),
    ] {
        let rows = ask(&mut c, &near(cond)).unwrap();
        let right: Vec<_> = right.into_iter().filter(|r| !r.is_empty()).collect();
        assert_eq!(rows, right, "{cond}");
    }
    for (cond, meet) in [("n = 3", false), ("id = 7", false), ("n < 9000", true)] {
        let mut two = [login(&running), login(&running)];
        for c in &mut two {
            done(c, "begin isolation level serializable");
            ask(c, &near(cond)).unwrap();
        }
        let mut ended = Vec::new();
        for (c, id) in two.iter_mut().zip([20_001, 20_002]) {
            let answer = ask(c, &format!("insert into t values ({id}, '[1,1]', 9999)"));
            ended.push(answer.and_then(|_| ask(c, "commit")));
        }
        assert_eq!(ended.iter().any(Result::is_err), meet, "{cond}: {ended:?}");
        done(&mut c, "delete from t where id > 20000");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-87: each reads the rows nearest to a place and adds one near the other's.
#[test]
fn write_skew_through_an_index_is_refused() {
    let data = directory("nearest-skew");
    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, v vector(2))");
    fill(&mut c, 0, 1000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    for (level, both) in [("serializable", false), ("repeatable read", true)] {
        let mut two = [login(&running), login(&running)];
        for (c, at) in two.iter_mut().zip([100, 500]) {
            done(c, &format!("begin isolation level {level}"));
            assert!(by_index(c, at));
        }
        let mut ended = Vec::new();
        for (c, (id, at)) in two.iter_mut().zip([(2001, 500), (2002, 100)]) {
            let answer = ask(c, &format!("insert into t values ({id}, '[{at}.1,0]')"));
            ended.push(answer.and_then(|_| ask(c, "commit")));
        }
        assert_eq!(ended.iter().all(Result::is_ok), both, "{ended:?}");
        let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
        assert!(failed.iter().all(|e| e.contains("40001")), "{failed:?}");
        done(&mut c, "delete from t where id > 2000");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
