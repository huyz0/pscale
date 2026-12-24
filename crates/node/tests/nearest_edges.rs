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

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, done, login, start, start_with, stop, until};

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
        "insert into t select i, ('[' || i || ',0]')::vector, '' from generate_series(0, 999) i",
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
