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
use running::directory;
use searching::{ask, done, login, start_cached, stop, until};

const NEAR: &str = "select id from t order by v <-> (select v from t where id = 3) limit 3";
const DIMS: usize = 1536;

/// Rows with the numbers `from..to`, of 6 KiB each.
fn fill(c: &mut Client, from: usize, to: usize) {
    done(
        c,
        &format!(
            "insert into t select i, (select array_agg((i * j % 101)::real) from generate_series(1, {DIMS}) j)::vector from generate_series({from}, {to} - 1) i"
        ),
    );
}

/// How long [`NEAR`] takes to say that it was ended after `after`, or nothing if it was done before.
fn ended(c: &mut Client, after: u64, cancel: bool) -> Option<Duration> {
    if !cancel {
        done(c, &format!("set statement_timeout = {after}"));
    }
    let begun = Instant::now();
    let answer = if cancel {
        c.send(b'Q', format!("{NEAR}\0").as_bytes());
        std::thread::sleep(Duration::from_millis(after));
        c.cancel();
        let lines = c.until_ready();
        lines.into_iter().find(|l| l.starts_with("error"))
    } else {
        ask(c, NEAR).err()
    };
    let took = begun.elapsed();
    if !cancel {
        done(c, "set statement_timeout = 0");
    }
    let error = answer?;
    assert!(error.contains("57014"), "{error}");
    Some(took.saturating_sub(Duration::from_millis(after)))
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
    let begin = || start_cached(&data, Some(&store), 1 << 30, 2 << 30);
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
            let took = ended(&mut c, after, cancel);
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
        let took = ended(&mut c, after, cancel);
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
