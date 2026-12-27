//! What each more open database takes of a node's memory if others have the same schema (NFR-S8).
//!
//!   same_schema [databases] [kind]
//!
//! After a restart, databases of 40 tables and 80 indexes are opened, one kind after the other, so many of each (200 unless told):
//!
//! - `same`: all ran the same migrations.
//! - `failed`: likewise, but one of them failed first and was run again.
//! - `column`: one table has a column of the tenant's own.
//! - `anew`: the same migrations as each other, one of which added a column with `DEFAULT now()`, and each has emptied a large table.
//! - `table`: the tenant has tables of its own, up to 17, made before half of the others.
//!
//! Run it with `_RJEM_MALLOC_CONF=dirty_decay_ms:0,muzzy_decay_ms:0`, so that the server gives memory back at once.
//!
//! Then clients use the `same` ones in turns, with shared plans and without: each database's session prepares a join and
//! runs it, and the next does. Prints how many a second, and the server's CPU time for one: of the first 40 joins of each
//! database, which are planned if nothing is shared, and of the next.
//!
//! Each is used by a session that leaves. Prints the KB that one more takes: once it is open, and once 40 joins
//! with parameters were prepared and run in it too. The first ten of a kind are not counted: they bring what the rest share.

#![allow(clippy::print_stdout)]

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/running.rs"]
#[allow(dead_code)]
mod running;
#[allow(dead_code)]
mod support;

use std::fmt::Write;
use std::time::{Duration, Instant};

use client::Client;
use running::Running;
use support::ticks;

const TABLES: usize = 40;
const CLIENTS: usize = 4;
const FIRST: usize = 10;
/// So often each join runs where memory is measured: plans that are off for a database have been made anew by then.
const RUNS: usize = 3;
const KINDS: [&str; 5] = ["same", "failed", "column", "anew", "table"];

fn run(c: &mut Client, sql: &str) {
    let end = c.query(sql);
    assert!(
        end.iter().all(|l| !l.starts_with("error")),
        "{sql}: {end:?}"
    );
}

/// Runs `f` for each of `some`, by some clients at once.
fn each(some: std::ops::Range<usize>, f: impl Fn(usize) + Sync) {
    let f = &f;
    std::thread::scope(|s| {
        for k in 0..CLIENTS {
            let mine = some.clone().skip(k).step_by(CLIENTS);
            s.spawn(move || mine.for_each(f));
        }
    });
}

fn login(server: &Running, kind: &str, n: usize) -> Client {
    let name = format!("{kind}{n}");
    Client::login(&server.address, &[("database", &name)]).unwrap()
}

/// The server's memory in KB, once what is free was given back.
fn memory(server: &Running) -> f64 {
    let now = || {
        let status = std::fs::read_to_string(format!("/proc/{}/status", server.pid())).unwrap();
        let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
        let kb = line.unwrap().trim().trim_end_matches(" kB");
        kb.parse::<f64>().unwrap()
    };
    let mut last = [0.0, f64::MAX, now()];
    while last[2] < last[1] - 64.0 || last[2] < last[0] - 64.0 {
        std::thread::sleep(Duration::from_millis(1_500));
        last = [last[1], last[2], now()];
    }
    last[2]
}

fn half(tables: std::ops::Range<usize>) -> String {
    let mut sql = String::new();
    for t in tables {
        write!(sql, "create table t{t} (id bigint primary key, tenant bigint not null, name text not null default 'x',").unwrap();
        for c in 0..9 {
            write!(sql, "c{c} int,").unwrap();
        }
        write!(
            sql,
            "unique (tenant, id)); create index t{t}_name on t{t} (name);
             insert into t{t} (id, tenant, c1, c2) select i, i % 3, i, i from generate_series(1, 20) i;"
        )
        .unwrap();
    }
    sql
}

/// They differ in how much of a migration failed and in how many tables are its own.
fn migrate(c: &mut Client, kind: &str, n: usize) {
    run(c, &half(0..TABLES / 2));
    match kind {
        "failed" => {
            let failed = format!(
                "begin; {} select 1/0",
                half(TABLES / 2..TABLES / 2 + 1 + n % 17)
            );
            assert!(c.query(&failed).iter().any(|l| l.starts_with("error")));
            run(c, "rollback");
        }
        "column" => run(c, "alter table t3 add column own text"),
        "anew" => {
            // Some did it more often.
            for _ in 0..=n % 3 {
                run(
                    c,
                    "insert into t3 (id, tenant) select i, i from generate_series(100, 1099) i; truncate t3",
                );
            }
            run(c, "alter table t5 add column at timestamptz default now()");
        }
        "table" => {
            for t in 0..=n % 17 {
                run(
                    c,
                    &format!("create table own{t} (id int primary key, v text)"),
                );
            }
        }
        _ => {}
    }
    run(c, &half(TABLES / 2..TABLES));
}

/// Prepares a join and runs it.
fn join(c: &mut Client, t: usize) {
    let u = (t + 1) % TABLES;
    let sql = format!(
        "select a.name, b.c1 from t{t} a join t{u} b on a.id = b.id where a.tenant = $1 and b.c2 > $2 order by a.id"
    );
    let mut bind = b"\0\0\0\0\0\x02".to_vec();
    for value in [b"1", b"0"] {
        bind.extend_from_slice(&1i32.to_be_bytes());
        bind.extend_from_slice(value);
    }
    bind.extend_from_slice(b"\0\0");
    c.send(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat());
    c.send(b'B', &bind);
    c.send(b'E', b"\0\0\0\0\0");
    c.send(b'S', b"");
    let end = c.until_ready();
    assert!(
        end.iter().all(|l| !l.starts_with("error")),
        "{sql}: {end:?}"
    );
}

/// Joins a second of clients that use databases in turns, and the server's CPU time for one in µs.
fn turns(server: &Running, count: usize, shares: bool) -> [(f64, f64); 2] {
    let sessions: Vec<_> = (0..count)
        .map(|n| {
            let mut c = login(server, "same", n);
            let on = if shares { "on" } else { "off" };
            run(&mut c, &format!("set pscale.share_plans = {on}"));
            std::sync::Mutex::new(c)
        })
        .collect();
    let mut took = [(0.0, 0.0); 2];
    for (part, took) in took.iter_mut().enumerate() {
        let rounds = [1, 4][part];
        let (start, cpu) = (Instant::now(), ticks(server.pid()));
        for t in 0..rounds * TABLES {
            each(0..count, |n| {
                join(&mut sessions[n].lock().unwrap(), t % TABLES);
            });
        }
        let joins = (rounds * TABLES * count) as f64;
        let cpu = (ticks(server.pid()) - cpu) as f64 * 10_000.0;
        *took = (joins / start.elapsed().as_secs_f64(), cpu / joins);
    }
    took
}

fn main() {
    let count = std::env::args().nth(1).and_then(|n| n.parse().ok());
    let count: usize = count.unwrap_or(200);
    let only = std::env::args().nth(2);
    let kinds = KINDS
        .into_iter()
        .filter(|k| only.as_deref().is_none_or(|o| o == *k || o == "--bench"));
    let data = running::directory("same-schema-bench");
    let start = || {
        Running::with(
            &data,
            &[
                "--close-idle=0",
                "--data-memory=8192",
                "--max-connections=1200",
            ],
        )
    };
    let postgres = |s: &Running| Client::login(&s.address, &[("database", "postgres")]).unwrap();
    let server = start();
    let mut c = postgres(&server);
    for kind in kinds.clone() {
        for n in 0..count {
            run(&mut c, &format!("create database {kind}{n}"));
        }
        each(0..count, |n| migrate(&mut login(&server, kind, n), kind, n));
    }
    drop((c, server));

    let server = start();
    run(&mut postgres(&server), "select 1");
    for kind in kinds.clone() {
        let mut taken = Vec::new();
        for joins in [0, TABLES] {
            let visit = |n| {
                let mut c = login(&server, kind, n);
                run(&mut c, "select 1");
                (0..RUNS * joins).for_each(|t| join(&mut c, t % TABLES));
            };
            each(0..FIRST, visit);
            let before = memory(&server);
            each(FIRST..count, visit);
            taken.push((memory(&server) - before) / (count - FIRST) as f64);
        }
        println!(
            "{kind}: {:.1} KB open, {:.1} KB more for {TABLES} joins",
            taken[0], taken[1]
        );
    }
    drop(server);
    for round in 0..3 {
        for shares in [true, false] {
            // Each begins with nothing planned.
            let server = start();
            let [(first, cpu), (later, less)] = turns(&server, count, shares);
            println!(
                "{round} shared plans {shares}: {first:.0} joins a second, {cpu:.0} µs of CPU each; then {later:.0}, {less:.0} µs"
            );
        }
    }
    std::fs::remove_dir_all(&data).unwrap();
}
