//! Recall and cost of the nearest rows by a vector index through a server, this one or Postgres 17 with
//! pgvector. `scripts/nearest-vs-pg.sh` runs it.
//!
//!   nearest <rows> <dims> pscale
//!   nearest <rows> <dims> pscale plain
//!   nearest <rows> <dims> <address of Postgres> <pid of its postmaster>
//!
//! The rows are clustered: of each a thousandth lies about one centre. For conditions that every row
//! meets, one in two, in ten, in a hundred and in a thousand it asks for the ten nearest rows of a hundred
//! places, by the index and by a scan, and prints: the condition, `hnsw.ef_search`, the recall, and the
//! server's CPU time and the time of the answer in microseconds, of the index and of the scan. The index
//! of this server includes the column of the conditions, but for `plain`.
//!
//! This server runs in a process of its own with an object store in memory.

#![allow(clippy::print_stdout)]

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "../tests/support/searching.rs"]
#[allow(dead_code)]
mod searching;
mod support;

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use pscale_sim::Entropy;
use support::{execute, parse, run, ticks};

const PLACES: usize = 100;
const K: usize = 10;

struct Vectors {
    r: Entropy,
    centres: Vec<Vec<f32>>,
}

impl Vectors {
    fn new(dims: usize) -> Self {
        let mut r = Entropy::new(7);
        let mut centre = || (0..dims).map(|_| even(&mut r)).collect();
        let centres = (0..1000).map(|_| centre()).collect();
        Vectors { r, centres }
    }

    /// The next one, as text.
    fn next(&mut self) -> String {
        let centre = &self.centres[self.r.below(1000) as usize];
        let mut out = String::from("[");
        for c in centre {
            let noise = (0..3).map(|_| even(&mut self.r)).sum::<f32>() / 2.0;
            write!(out, "{:.3},", c + noise).unwrap();
        }
        out.pop();
        out.push(']');
        out
    }
}

/// From -1 to 1.
fn even(r: &mut Entropy) -> f32 {
    r.below(1 << 20) as f32 / (1 << 19) as f32 - 1.0
}

/// Serves until its input ends.
fn serve() {
    let data = running::directory("nearest-bench");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let mut config = searching::config(&data, Some(&store));
    config.password = "secret".into();
    (config.data_memory, config.cache.memory) = (1 << 30, 4 << 30);
    let running = searching::start_as(config);
    println!("{}", running.0.address());
    let _ = std::io::stdin().read_line(&mut String::new());
    searching::stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

fn child() -> (Child, String) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut address)
        .unwrap();
    (child, address.trim().to_string())
}

fn load(c: &mut Client, rows: usize, dims: usize, of: &mut Vectors) {
    const AT_ONCE: usize = 250;
    run(c, "drop table if exists items");
    run(
        c,
        &format!("create table items (id int primary key, n int, v vector({dims}))"),
    );
    for from in (0..rows).step_by(AT_ONCE) {
        let mut sql = String::from("insert into items values ");
        for i in from..rows.min(from + AT_ONCE) {
            write!(sql, "({i},{},'{}'),", i % 1000, of.next()).unwrap();
        }
        sql.pop();
        run(c, &sql);
    }
}

/// The first column of the rows of statement `i` for `place`.
fn answer(c: &mut Client, i: usize, place: &str) -> Vec<String> {
    let mut b = format!("\0s{i}\0\0\0\0\x01").into_bytes();
    b.extend_from_slice(&(place.len() as u32).to_be_bytes());
    b.extend_from_slice(place.as_bytes());
    b.extend_from_slice(&[0, 0]);
    let mut all = client::message(b'B', &b);
    all.extend_from_slice(&client::message(b'E', &[0; 5]));
    all.extend_from_slice(&client::message(b'S', b""));
    c.raw(&all);
    let mut rows = Vec::new();
    loop {
        let (tag, body) = c.message().expect("answers");
        match tag {
            b'D' => {
                let len = u32::from_be_bytes(body[2..6].try_into().unwrap()) as usize;
                rows.push(String::from_utf8_lossy(&body[6..6 + len]).into_owned());
            }
            b'E' => panic!("{}", String::from_utf8_lossy(&body)),
            b'Z' => return rows,
            _ => {}
        }
    }
}

/// The CPU time and the time in microseconds that statement `i` takes for one of `places`: it is asked
/// for them until a second went by.
fn cost((c, pid): (&mut Client, u32), i: usize, places: &[String]) -> (f64, f64) {
    let (before, begun, mut n) = (ticks(pid), Instant::now(), 0);
    while begun.elapsed().as_secs() < 1 {
        for p in places {
            assert!(execute(c, i, std::slice::from_ref(p)));
        }
        n += places.len();
    }
    let took = begun.elapsed().as_micros() as f64 / n as f64;
    ((ticks(pid) - before) as f64 * 10_000.0 / n as f64, took)
}

/// This server, where it listens and its process.
fn started() -> (Option<Child>, String, u32) {
    let (server, address) = child();
    let pid = server.id();
    (Some(server), address, pid)
}

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--bench")
        .collect();
    if args.first().is_some_and(|a| a == "serve") {
        return serve();
    }
    // `cargo test --benches` runs it without any.
    let [rows, dims, of @ ..] = &args[..] else {
        return;
    };
    let number = |a: &String| a.parse::<usize>().expect("a number");
    let (rows, dims) = (number(rows), number(dims));
    let plain = of.last().is_some_and(|a| a == "plain");
    let (mut server, address, pid) = match of {
        [_, _] if plain => started(),
        [address, pid] => (None, address.clone(), number(pid) as u32),
        _ => started(),
    };
    let mut c = support::login(&address, "postgres");
    let ours = server.is_some();
    if !ours {
        for sql in [
            "create extension if not exists vector",
            "set maintenance_work_mem = '4GB'",
            "set jit = off",
            "set max_parallel_workers_per_gather = 0",
            // Or it orders the rows that the index finds by the second key, and calls that exact.
            "set enable_incremental_sort = off",
        ] {
            run(&mut c, sql);
        }
    }
    let mut vectors = Vectors::new(dims);
    let (begun, before) = (Instant::now(), ticks(pid));
    load(&mut c, rows, dims, &mut vectors);
    let loaded = (begun.elapsed(), ticks(pid) - before);
    let (begun, before) = (Instant::now(), ticks(pid));
    let include = if ours && !plain { " include (n)" } else { "" };
    let index = format!("create index near on items using hnsw (v vector_l2_ops){include}");
    run(&mut c, &index);
    if ours {
        searching::until(&mut c, "near", "ready");
    } else {
        run(&mut c, "vacuum analyze items");
    }
    let built = (begun.elapsed(), ticks(pid) - before);
    for (what, (took, cpu)) in [("load", loaded), ("index", built)] {
        println!(
            "{what}: {:.1} s, {:.1} s of CPU",
            took.as_secs_f64(),
            cpu as f64 / 100.0
        );
    }
    let places: Vec<_> = (0..PLACES).map(|_| vectors.next()).collect();
    let conditions = [
        "",
        "where n < 500",
        "where n < 100",
        "where n < 10",
        "where n = 7",
    ];
    // With a second key to order by, no index of vectors is of use.
    let sqls: Vec<_> = ["", ", id"]
        .iter()
        .flat_map(|key| {
            conditions.map(|w| format!("select id from items {w} order by v <-> $1{key} limit {K}"))
        })
        .collect();
    parse(&mut c, &sqls.iter().map(|s| &s[..]).collect::<Vec<_>>());
    println!("condition        ef_search  recall     cpu us    time us    scan cpu  scan time");
    for (i, condition) in conditions.iter().enumerate() {
        let scan = i + conditions.len();
        let right: Vec<_> = places.iter().map(|p| answer(&mut c, scan, p)).collect();
        let scan = cost((&mut c, pid), scan, &places[..10]);
        if !ours {
            run(&mut c, "set hnsw.iterative_scan = relaxed_order");
        }
        let depths: &[u32] = if ours {
            &[40, 200]
        } else {
            &[20, 40, 80, 160, 320]
        };
        for ef in depths {
            run(&mut c, &format!("set hnsw.ef_search = {ef}"));
            let mut found = 0;
            for (p, right) in places.iter().zip(&right) {
                let rows = answer(&mut c, i, p);
                assert_eq!(rows.len(), K, "{condition}");
                found += rows.iter().filter(|r| right.contains(r)).count();
            }
            let (cpu, took) = cost((&mut c, pid), i, &places);
            println!(
                "{condition:<16} {ef:>9} {:>7.3} {cpu:>10.0} {took:>10.0} {:>11.0} {:>10.0}",
                found as f64 / (PLACES * K) as f64,
                scan.0,
                scan.1
            );
        }
    }
    drop(c);
    if let Some(server) = &mut server {
        drop(server.stdin.take());
        server.wait().expect("ends");
    }
}
