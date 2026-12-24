//! How soon a search in an index ends once its statement is to end (AC-90). To be run by hand in a
//! release build: `cargo test --release -p pscale-node --test nearest_stops -- --ignored --nocapture`.

#![allow(clippy::print_stdout)]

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
use pscale_node::{Node, runtime};
use running::directory;
use searching::{ask, config, done, login, start_as, stop, until};

const NEAR: &str = "select id from t order by v <-> (select v from t where id = 3) limit 3";
/// So few rows pass that it searches for more and more, and scans at last.
const RARE: &str = "select id from t where id % 10000 = 9999 order by v <-> (select v from t where id = 3) limit 10";
const DIMS: usize = 1536;

/// Rows with the numbers `from..to`, of 6 KiB each.
fn fill(c: &mut Client, from: usize, to: usize) {
    done(
        c,
        &format!(
            "insert into t select i, ('[' || repeat((i::bigint * 7919 % 1009)::text || ',', 512) || repeat((i::bigint * 104729 % 997)::text || ',', 512) || repeat((i * 31 % 1013)::text || ',', 511) || i || ']')::vector from generate_series({from}, {to} - 1) i"
        ),
    );
}

/// How long `sql` takes to say that it was ended after `after`, or nothing if it was done before.
fn ended(c: &mut Client, sql: &str, after: u64, cancel: bool) -> Option<Duration> {
    if !cancel {
        done(c, &format!("set statement_timeout = {after}"));
    }
    let begun = Instant::now();
    let answer = if cancel {
        c.send(b'Q', format!("{sql}\0").as_bytes());
        std::thread::sleep(Duration::from_millis(after));
        c.cancel();
        let lines = c.until_ready();
        lines.into_iter().find(|l| l.starts_with("error"))
    } else {
        ask(c, sql).err()
    };
    let took = begun.elapsed();
    // Of use only in a transaction, which goes on.
    c.query("rollback to s");
    if !cancel {
        done(c, "set statement_timeout = 0");
    }
    let error = answer?;
    assert!(error.contains("57014"), "{error}");
    Some(took.saturating_sub(Duration::from_millis(after)))
}

/// An index that opens has a core busy for seconds. A session has a thread of its own, but its login has
/// not: a node with one thread for what all share still takes others meanwhile.
#[test]
#[ignore = "a measurement, in a release build"]
fn others_go_on_while_an_index_opens() {
    let data = directory("nearest-opens");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let begin = || {
        let mut c = config(&data, Some(&store));
        (c.data_memory, c.cache.memory) = (1 << 30, 2 << 30);
        c.sql.search_wait = Duration::ZERO;
        let rt = runtime(Some(1)).unwrap();
        (rt.block_on(Node::start(c)).unwrap(), rt)
    };
    let running = begin();
    let mut c = login(&running);
    // Short ones: for as many bytes there is more to do.
    let fill = |c: &mut Client, from: usize, to: usize| {
        done(
            c,
            &format!(
                "insert into t select i, ('[' || i % 1009 || ',' || i % 997 || ']')::vector from generate_series({from}, {to} - 1) i"
            ),
        );
    };
    done(&mut c, "create table t (id int primary key, v vector(2))");
    fill(&mut c, 0, 1000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    fill(&mut c, 1000, 500_000);
    drop(c);
    stop(running);
    let running = begin();
    let mut c = login(&running);
    c.send(b'Q', format!("{NEAR}\0").as_bytes());
    let begun = Instant::now();
    let mut worst = Duration::ZERO;
    while begun.elapsed() < Duration::from_secs(3) {
        let asked = Instant::now();
        ask(&mut login(&running), "select 1").unwrap();
        worst = worst.max(asked.elapsed());
    }
    println!("another's login took {worst:?} at worst");
    c.until_ready();
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
    assert!(worst < Duration::from_millis(100), "{worst:?}");
}

fn time(c: &mut Client) -> Duration {
    let begun = Instant::now();
    ask(c, NEAR).unwrap();
    begun.elapsed()
}

#[test]
#[ignore = "a measurement, in a release build"]
fn a_search_ends_soon_when_it_is_to_end() {
    let data = directory("nearest-stops");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let begin = || {
        let mut c = config(&data, Some(&store));
        (c.data_memory, c.cache.memory) = (1 << 30, 2 << 30);
        start_as(c)
    };
    let mut running = begin();
    let mut c = login(&running);
    done(
        &mut c,
        &format!("create table t (id int primary key, v vector({DIMS}))"),
    );
    fill(&mut c, 0, 20_000);
    done(&mut c, "create index i on t using hnsw (v vector_l2_ops)");
    until(&mut c, "i", "ready");
    ask(&mut c, NEAR).unwrap();
    println!("warm: {:?}", time(&mut c));
    let mut worst = Duration::ZERO;
    let begun = Instant::now();
    ask(&mut c, RARE).unwrap();
    println!("few pass: {:?}", begun.elapsed());
    let mut stopped = 0;
    for after in 1..=24 {
        let took = ended(&mut c, RARE, after, after % 2 == 0);
        stopped += u32::from(took.is_some());
        println!("few pass, after {after} ms: {took:?}");
        worst = worst.max(took.unwrap_or_default());
    }
    assert!(stopped > 0, "each was done before");
    let mut next = 20_000;
    const COMMIT: usize = (64 << 20) / (4 * DIMS);
    for (what, commits) in [("one commit", 1), ("many commits", 64), ("opening", 0)] {
        for (after, cancel) in [(5, false), (5, true), (20, false), (60, true), (150, false)] {
            for _ in 0..commits {
                fill(&mut c, next, next + COMMIT / commits);
                next += COMMIT / commits;
            }
            if commits == 0 {
                drop(c);
                stop(running);
                running = begin();
                c = login(&running);
                ask(&mut c, "select v from t where id = 3").unwrap();
            }
            let took = ended(&mut c, NEAR, after, cancel);
            println!(
                "{what}, after {after} ms: {took:?}, then {:?}",
                time(&mut c)
            );
            worst = worst.max(took.unwrap_or_default());
        }
        done(&mut c, "delete from t where id >= 20000");
    }
    done(&mut c, "begin");
    fill(&mut c, next, next + (15 << 20) / (4 * DIMS));
    for (after, cancel) in [(5, false), (5, true), (20, false), (60, true), (150, false)] {
        done(&mut c, "savepoint s");
        let took = ended(&mut c, NEAR, after, cancel);
        done(&mut c, "rollback to s");
        println!(
            "own rows, after {after} ms: {took:?}, all {:?}",
            time(&mut c)
        );
        worst = worst.max(took.unwrap_or_default());
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
    assert!(worst < Duration::from_millis(100), "{worst:?}");
}
