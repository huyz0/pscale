//! What a node keeps in memory of databases that were used once, and what the next use of one costs.
//!
//!   idle [databases]
//!
//! Each database (1,000 unless told) has 40 tables with 80 indexes. After a restart, twice: all are opened, each by a session that
//! runs 40 joins and leaves, and then nobody comes until all are closed. Prints the server's memory at each point in MB, and the
//! time in microseconds from the connection to the answer of the first join, for a database that was closed
//! and for one that is open.
//!
//! The server is the `pscale` binary, whose allocator gives back what is free after some seconds. It keeps what it noted of the
//! memory it had at most, about 2% of that. Fails if a tenth of what the open databases took is still there.

#![allow(clippy::print_stdout)]

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/running.rs"]
#[allow(dead_code)]
mod running;

use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use client::Client;
use running::Running;

const TABLES: usize = 40;
const CLIENTS: usize = 4;
/// As short as it can be told: a run waits for it.
const CLOSE: Duration = Duration::from_secs(10);

fn run(c: &mut Client, sql: &str) {
    let end = c.query(sql);
    assert!(
        end.iter().all(|l| !l.starts_with("error")),
        "{sql}: {end:?}"
    );
}

/// Runs `f` for each database, by some clients at once: what it returns.
fn each(databases: usize, f: impl Fn(usize) -> [f64; 2] + Sync) -> Vec<[f64; 2]> {
    let f = &f;
    std::thread::scope(|s| {
        let some = |k| s.spawn(move || (k..databases).step_by(CLIENTS).map(f).collect::<Vec<_>>());
        let all: Vec<_> = (0..CLIENTS).map(some).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    })
}

fn start(data: &Path) -> Running {
    let close = format!("--close-idle={}", CLOSE.as_secs());
    Running::with(data, &[&close, "--data-memory=8192"])
}

fn login(server: &Running, database: usize) -> Client {
    let name = format!("d{database}");
    Client::login(&server.address, &[("database", &name)]).unwrap()
}

/// The server's memory in MB.
fn memory(server: &Running) -> f64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", server.pid())).unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
    let kb = line.unwrap().trim().trim_end_matches(" kB");
    kb.parse::<f64>().unwrap() / 1024.0
}

fn schema() -> String {
    let mut sql = String::new();
    for t in 0..TABLES {
        write!(sql, "create table t{t} (id bigint primary key, tenant bigint not null, name text not null default 'x',").unwrap();
        for c in 0..9 {
            write!(sql, "c{c} int,").unwrap();
        }
        sql.push_str("unique (tenant, id));");
    }
    sql
}

fn join(t: usize) -> String {
    let u = (t + 1) % TABLES;
    format!(
        "select a.name, b.c1 from t{t} a join t{u} b on a.id = b.id where a.tenant = 1 and b.c2 > 0 order by a.id limit 5"
    )
}

/// From the connection to the first answer, in microseconds.
fn first(server: &Running, database: usize) -> (Client, f64) {
    let begun = Instant::now();
    let mut c = login(server, database);
    run(&mut c, &join(0));
    (c, begun.elapsed().as_secs_f64() * 1e6)
}

fn main() {
    let databases = std::env::args().nth(1).and_then(|n| n.parse().ok());
    let databases: usize = databases.unwrap_or(1_000);
    let data = running::directory("idle-bench");
    let server = start(&data);
    let mut c = Client::login(&server.address, &[("database", "postgres")]).unwrap();
    for d in 0..databases {
        run(&mut c, &format!("create database d{d}"));
    }
    let schema = schema();
    each(databases, |d| {
        run(&mut login(&server, d), &schema);
        [0.0; 2]
    });
    drop((c, server));

    let server = start(&data);
    // One of its own, so that what is made once is there.
    run(
        &mut Client::login(&server.address, &[("database", "postgres")]).unwrap(),
        "select 1",
    );
    std::thread::sleep(Duration::from_secs(2));
    let before = memory(&server);
    println!("before: {before:.0} MB");
    for round in 1..=2 {
        let mut times = each(databases, |d| {
            let (mut c, closed) = first(&server, d);
            (1..TABLES).for_each(|t| run(&mut c, &join(t)));
            drop(c);
            [closed, first(&server, d).1]
        });
        let open = memory(&server);
        println!("round {round}, open: {open:.0} MB");
        for (i, what) in ["closed", "open"].into_iter().enumerate() {
            times.sort_by(|a, b| a[i].total_cmp(&b[i]));
            let at = |part: usize| times[(times.len() - 1) * part / 100][i];
            println!(
                "first answer, {what}: p50 {:.0} us, p99 {:.0} us",
                at(50),
                at(99)
            );
        }
        // And the allocator's time.
        std::thread::sleep(CLOSE + Duration::from_secs(15));
        let closed = memory(&server);
        println!("round {round}, closed: {closed:.0} MB");
        assert!(
            closed - before < (open - before) / 10.0,
            "it must be given back"
        );
    }
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}
