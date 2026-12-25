//! Cost of `@@` by an index over words through a server, this one or Postgres 17 with GIN.
//! `scripts/matching-vs-pg.sh` runs it.
//!
//!   matching <rows> pscale
//!   matching <rows> <address of Postgres> <pid of its postmaster>
//!
//! Of the words in the rows, w1, w2 and so on, each is as many times rarer than the first as its number says.
//! It prints for queries that find more and more rows: how many these are, and the server's CPU time and the
//! time of the answer in microseconds, by the index and by a scan.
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

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use pscale_sim::Entropy;
use support::{execute, parse, run, ticks};

/// Serves until its input ends.
fn serve() {
    let data = running::directory("matching-bench");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let mut config = searching::config(&data, Some(&store));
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

fn load(c: &mut Client, rows: usize) {
    const AT_ONCE: usize = 1000;
    const WORDS: usize = 20;
    let mut r = Entropy::new(7);
    run(c, "drop table if exists docs");
    run(
        c,
        "create table docs (id int primary key, n int, body text, v tsvector)",
    );
    for from in (0..rows).step_by(AT_ONCE) {
        let one = |i: usize| {
            let word = |r: &mut Entropy| {
                // The word `k` with a chance of about 1/k, up to 50,000.
                let k = 50_000_f64.powf(r.below(1 << 20) as f64 / (1 << 20) as f64);
                format!("w{}", k as u32)
            };
            let body = (0..WORDS)
                .map(|_| word(&mut r))
                .collect::<Vec<_>>()
                .join(" ");
            format!("({i},{},'{body}',to_tsvector('simple','{body}'))", i % 100)
        };
        let all: Vec<_> = (from..rows.min(from + AT_ONCE)).map(one).collect();
        run(c, &format!("insert into docs values {}", all.join(",")));
    }
}

/// The CPU time and the time in microseconds that statement `i` takes: it is run until half a second went by.
fn cost((c, pid): (&mut Client, u32), i: usize) -> (f64, f64) {
    assert!(execute(c, i, &[]));
    let (before, begun, mut n) = (ticks(pid), Instant::now(), 0);
    while begun.elapsed().as_millis() < 500 {
        assert!(execute(c, i, &[]));
        n += 1;
    }
    let took = begun.elapsed().as_micros() as f64 / f64::from(n);
    ((ticks(pid) - before) as f64 * 10_000.0 / f64::from(n), took)
}

const QUERIES: [&str; 9] = [
    "w40000",
    "w300",
    "w30",
    "w10",
    "w3",
    "w10 & w30",
    "w3 <-> w10",
    "w3 & w3000",
    "w100 | w200 | w300",
];

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--bench")
        .collect();
    if args.first().is_some_and(|a| a == "serve") {
        return serve();
    }
    // `cargo test --benches` runs it without any.
    let [rows, of @ ..] = &args[..] else {
        return;
    };
    let rows = rows.parse().expect("a number");
    let (mut server, address, pid) = match of {
        [address, pid] => (None, address.clone(), pid.parse().expect("a number")),
        _ => {
            let (server, address) = child();
            let pid = server.id();
            (Some(server), address, pid)
        }
    };
    let mut c = support::login(&address, "postgres");
    let ours = server.is_some();
    if !ours {
        for sql in [
            "set maintenance_work_mem = '4GB'",
            "set jit = off",
            "set max_parallel_workers_per_gather = 0",
        ] {
            run(&mut c, sql);
        }
    }
    let timed = |c: &mut Client, what: &str, run: &dyn Fn(&mut Client)| {
        let (begun, before) = (Instant::now(), ticks(pid));
        run(c);
        let (took, cpu) = (begun.elapsed().as_secs_f64(), ticks(pid) - before);
        println!("{what}: {took:.1} s, {:.1} s of CPU", cpu as f64 / 100.0);
    };
    timed(&mut c, "load", &|c| load(c, rows));
    for (name, key) in [("v", "v"), ("body", "to_tsvector('simple', body)")] {
        timed(&mut c, &format!("index {name}"), &|c| {
            run(
                c,
                &format!("create index docs_{name} on docs using gin ({key})"),
            );
            if ours {
                searching::until(c, &format!("docs_{name}"), "ready");
            }
        });
    }
    if !ours {
        run(&mut c, "vacuum analyze docs");
    }
    println!(
        "{:<44} {:>7} {:>9} {:>9} {:>10} {:>10}",
        "", "rows", "cpu us", "time us", "scan cpu", "scan time"
    );
    for (of, select) in [
        ("v", "sum(n)"),
        ("v", "id, ts_rank"),
        ("to_tsvector('simple', body)", "count(*)"),
    ] {
        for query in QUERIES {
            let found = format!("{of} @@ '{query}'");
            let sql = match select {
                "id, ts_rank" => format!(
                    "select id from docs where {found} order by ts_rank(v, '{query}') desc limit 10"
                ),
                all => format!("select {all} from docs where {found}"),
            };
            let count = searching::ask(&mut c, &format!("select count(*) from docs where {found}"));
            let mut costs = Vec::new();
            for settings in [
                "set enable_seqscan = on; set enable_indexscan = on; set enable_bitmapscan = on",
                "set enable_seqscan = on; set enable_indexscan = off; set enable_bitmapscan = off",
            ] {
                run(&mut c, "deallocate all");
                for setting in settings.split("; ") {
                    // This server has no bitmaps to do without.
                    let _ = searching::ask(&mut c, setting);
                }
                parse(&mut c, &[&sql]);
                costs.push(cost((&mut c, pid), 0));
            }
            println!(
                "{:<44} {:>7} {:>9.0} {:>9.0} {:>10.0} {:>10.0}",
                format!("{select} {} {query}", &of[..of.len().min(11)]),
                count.unwrap()[0],
                costs[0].0,
                costs[0].1,
                costs[1].0,
                costs[1].1
            );
        }
    }
    drop(c);
    if let Some(server) = &mut server {
        drop(server.stdin.take());
        server.wait().expect("ends");
    }
}
