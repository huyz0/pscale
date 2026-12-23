//! Load on a server that is running, this one or Postgres 17: transactions per second, and the
//! CPU time that the server's processes took for each. `scripts/server-vs-pg.sh` runs it.
//!
//!   load <address> <pid> setup | setup-small
//!   load <address> <pid> <workload> <transactions> <clients>
//!   load <address> <pid> mixed <workload> <clients> <per second> <scans> <helpers> <seconds>
//!
//! `mixed` is short statements among long ones: `clients` run the workload, each `per second`
//! times or, with 0, one after another, while `scans` clients run `agg_scan`, or what
//! PSCALE_LONG names, with up to `helpers` helpers. It prints the workload's transactions per second, their median, 99th and
//! 99.9th percentile in microseconds, the scans per second and the server's CPU time in cores.
//!
//! The workloads are pgbench's with `-M prepared`, message for message: `Bind`, `Describe`,
//! `Execute` and `Sync` a statement.

#[path = "../../gateway/tests/support/client.rs"]
mod client;

use std::io::Write;
use std::time::{Duration, Instant};

use client::Client;

const ACCOUNTS: u64 = 100_000;
const BIG: u64 = 1_000_000;

const WORKLOADS: [(&str, &[&str]); 13] = [
    (
        "select_pk",
        &["select abalance from accounts where aid = $1"],
    ),
    (
        "select_range",
        &["select aid, abalance from accounts where aid between $1 and $1 + 99"],
    ),
    (
        "tpcb_like",
        &[
            "begin",
            "update accounts set abalance = abalance + $1 where aid = $2",
            "select abalance from accounts where aid = $1",
            "update tellers set tbalance = tbalance + $1 where tid = $2",
            "update branches set bbalance = bbalance + $1 where bid = $2",
            "insert into history (tid, bid, aid, delta, mtime) \
             values ($1, $2, $3, $4, '2024-02-29 12:00:00')",
            "commit",
        ],
    ),
    (
        "insert_one",
        &["insert into one (id, a, b) values ($1, $2, 'a text of some length')"],
    ),
    (
        "insert_indexed",
        &["insert into indexed (id, a, b, c) values ($1, $2, $2 % 1000, 'a text of some length')"],
    ),
    (
        "insert_100",
        &[
            "insert into one (id, a, b) select $1 + a.i * 10 + b.i, $2, 'a text of some length' \
           from ten a, ten b",
        ],
    ),
    (
        "update_pk",
        &["update accounts set abalance = abalance + $1 where aid = $2"],
    ),
    (
        "update_100",
        &["update accounts set abalance = abalance + $1 where aid between $2 and $2 + 99"],
    ),
    ("delete_pk", &["delete from one where id = $1"]),
    (
        "delete_100",
        &["delete from one where id between $1 and $1 + 99"],
    ),
    (
        "copy_10k",
        &[
            "begin",
            "insert into bulk select aid, bid, abalance, filler from accounts where aid <= 10000",
            "update bulk set abalance = abalance + 1",
            "delete from bulk",
            "commit",
        ],
    ),
    (
        "agg_scan",
        &["select b, count(*), sum(v) from big group by b"],
    ),
    (
        "big_sort",
        &["select v, id from big order by v desc, id offset 999990"],
    ),
];

fn login(address: &str) -> Client {
    Client::login(address, &[("database", "postgres")]).expect("logs in")
}

fn run(c: &mut Client, sql: &str) {
    let end = c.query(sql);
    assert!(
        !end.iter().any(|l| l.starts_with("error")),
        "{sql}: {end:?}"
    );
}

/// The tables; the one for `agg_scan` is filled only if `big`.
fn setup(c: &mut Client, big: bool) {
    for t in [
        "accounts", "tellers", "branches", "history", "one", "indexed", "bulk", "big", "ten",
    ] {
        run(c, &format!("drop table if exists {t}"));
    }
    run(c, "create table ten (i int primary key)");
    run(
        c,
        "insert into ten values (0),(1),(2),(3),(4),(5),(6),(7),(8),(9)",
    );
    let filler = "x".repeat(84);
    for sql in [
        "create table accounts (aid int primary key, bid int, abalance int, filler text)",
        "create table tellers (tid int primary key, bid int, tbalance int, filler text)",
        "create table branches (bid int primary key, bbalance int, filler text)",
        "create table history (tid int, bid int, aid int, delta int, mtime timestamp)",
        "create table one (id int primary key, a int, b text)",
        "create table indexed (id int primary key, a int, b int, c text)",
        "create index on indexed (a)",
        "create index on indexed (b)",
        "create table bulk (aid int primary key, bid int, abalance int, filler text)",
        "create table big (id int primary key, b int, v int)",
        &format!(
            "insert into accounts select a.i*10000+b.i*1000+c.i*100+d.i*10+e.i+1, 1, 0, '{filler}'
             from ten a, ten b, ten c, ten d, ten e"
        ),
        &format!("insert into tellers select i + 1, 1, 0, '{filler}' from ten"),
        "insert into branches values (1, 0, '')",
    ] {
        run(c, sql);
    }
    for k in 0..if big { BIG / 100_000 } else { 0 } {
        run(
            c,
            &format!(
                "insert into big select {k}*100000 + aid, aid % 100, aid % 1000 from accounts"
            ),
        );
    }
}

/// `Bind` of statement `s{i}`, `Describe`, `Execute` and `Sync`, and their answers.
fn execute(c: &mut Client, i: usize, params: &[String]) {
    let mut b = format!("\0s{i}\0\0\0").into_bytes();
    b.extend_from_slice(&(params.len() as u16).to_be_bytes());
    for p in params {
        b.extend_from_slice(&(p.len() as u32).to_be_bytes());
        b.extend_from_slice(p.as_bytes());
    }
    b.extend_from_slice(&[0, 0]);
    let mut all = client::message(b'B', &b);
    all.extend_from_slice(&client::message(b'D', b"P\0"));
    all.extend_from_slice(&client::message(b'E', &[0; 5]));
    all.extend_from_slice(&client::message(b'S', b""));
    c.raw(&all);
    loop {
        let (tag, body) = c.message().expect("answers");
        assert!(tag != b'E', "{}", String::from_utf8_lossy(&body));
        if tag == b'Z' {
            return;
        }
    }
}

/// Empties the table that `name` inserts into, or fills the one it deletes from with `count` rows
/// or ranges for each of `n` clients; false if it needs neither, so that it may run beforehand.
fn prepare(c: &mut Client, name: &str, count: u64, n: u64) -> bool {
    match name {
        "insert_one" | "insert_100" => run(c, "delete from one"),
        "insert_indexed" => run(c, "delete from indexed"),
        "delete_pk" | "delete_100" => {
            run(c, "delete from one");
            let rows = if name == "delete_pk" {
                count
            } else {
                count * 100
            };
            assert!(rows <= ACCOUNTS, "{name}: at most {ACCOUNTS} rows a client");
            for who in 100..100 + n {
                run(
                    c,
                    &format!(
                        "insert into one select {who} * 10000000 + aid - 1, 1, \
                         'a text of some length' from accounts where aid <= {rows}"
                    ),
                );
            }
        }
        _ => return false,
    }
    true
}

/// One client's transactions; `who` tells its keys from the others'.
fn work(c: &mut Client, name: &str, count: u64, who: u64) {
    let mut x = who.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut random = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    for k in 0..count {
        let aid = (random(ACCOUNTS - 100) + 1).to_string();
        match name {
            "tpcb_like" => {
                let delta = (random(10_000) as i64 - 5_000).to_string();
                let tid = (random(10) + 1).to_string();
                let bid = "1".to_string();
                execute(c, 0, &[]);
                execute(c, 1, &[delta.clone(), aid.clone()]);
                execute(c, 2, std::slice::from_ref(&aid));
                execute(c, 3, &[delta.clone(), tid.clone()]);
                execute(c, 4, &[delta.clone(), bid.clone()]);
                execute(c, 5, &[tid, bid, aid, delta]);
                execute(c, 6, &[]);
            }
            "insert_one" | "insert_indexed" => {
                execute(c, 0, &[(who * 10_000_000 + k).to_string(), aid]);
            }
            "insert_100" => {
                execute(c, 0, &[(who * 10_000_000 + k * 100).to_string(), aid]);
            }
            "update_pk" | "update_100" => execute(c, 0, &["1".to_string(), aid]),
            "delete_pk" => execute(c, 0, &[(who * 10_000_000 + k).to_string()]),
            "delete_100" => execute(c, 0, &[(who * 10_000_000 + k * 100).to_string()]),
            "copy_10k" => (0..5).for_each(|i| execute(c, i, &[])),
            "agg_scan" | "big_sort" => execute(c, 0, &[]),
            _ => execute(c, 0, &[aid]),
        }
    }
}

/// CPU time of process `pid` and all below it, in 1/100 s, dead children included.
fn ticks(pid: u32) -> u64 {
    let mut all = Vec::new();
    for e in std::fs::read_dir("/proc").expect("/proc").flatten() {
        let Ok(text) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        let (Some(id), Some((_, rest))) = (text.split(' ').next(), text.rsplit_once(") ")) else {
            continue;
        };
        let f: Vec<&str> = rest.split(' ').collect();
        let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        if id.parse() == Ok(pid) {
            all.push(n(11) + n(12) + n(13) + n(14));
        } else if f[1].parse() == Ok(pid) {
            all.push(n(11) + n(12));
        }
    }
    all.iter().sum()
}

/// Prepares the statements of workload `name`.
fn parse(c: &mut Client, name: &str) {
    let (_, sqls) = WORKLOADS.iter().find(|w| w.0 == name).expect("a workload");
    for (i, sql) in sqls.iter().enumerate() {
        c.send(b'P', format!("s{i}\0{sql}\0\0\0").as_bytes());
        c.send(b'S', b"");
        let end = c.until_ready();
        assert!(end[0].starts_with("parse"), "{end:?}");
    }
}

/// Short statements among long ones.
struct Mixed<'a> {
    name: &'a str,
    clients: u64,
    rate: f64,
    scans: u64,
    helpers: &'a str,
    time: Duration,
}

impl Mixed<'_> {
    /// When one client sent each statement, or was to, and had its answer.
    fn short(&self, address: &str, who: u64, start: Instant) -> Vec<Duration> {
        let mut c = login(address);
        parse(&mut c, self.name);
        let mut took = Vec::new();
        for k in 0.. {
            let mut at = Instant::now();
            if self.rate > 0.0 {
                // A late answer delays none of the next, whose time counts from when it was due.
                let turn = (k as f64 + who as f64 / self.clients as f64) / self.rate;
                let due = start + Duration::from_secs_f64(turn);
                std::thread::sleep(due.saturating_duration_since(at));
                at = due;
            }
            if at >= start + self.time {
                break;
            }
            work(&mut c, self.name, 1, who * 1_000_003 + k);
            took.push(at.elapsed());
        }
        took
    }

    fn long(&self, address: &str, start: Instant) -> u64 {
        let mut c = login(address);
        let most = self.helpers;
        run(
            &mut c,
            &format!("set max_parallel_workers_per_gather = {most}"),
        );
        // A sort of all rows in memory, by either server.
        run(&mut c, "set work_mem = '256MB'");
        let long = std::env::var("PSCALE_LONG");
        let long = long.as_deref().unwrap_or("agg_scan");
        parse(&mut c, long);
        let mut n = 0;
        while start.elapsed() < self.time {
            work(&mut c, long, 1, 0);
            n += 1;
        }
        n
    }

    fn run(&self, address: &str, pid: u32) -> String {
        let (cpu, start) = (ticks(pid), Instant::now());
        let (mut took, scans) = std::thread::scope(|s| {
            let short: Vec<_> = (0..self.clients)
                .map(|who| s.spawn(move || self.short(address, who, start)))
                .collect();
            let long: Vec<_> = (0..self.scans)
                .map(|_| s.spawn(|| self.long(address, start)))
                .collect();
            let took: Vec<_> = short
                .into_iter()
                .flat_map(|t| t.join().expect("runs"))
                .collect();
            let scans: u64 = long.into_iter().map(|t| t.join().expect("runs")).sum();
            (took, scans)
        });
        let (wall, cpu) = (start.elapsed().as_secs_f64(), ticks(pid) - cpu);
        took.sort_unstable();
        let at = |part: f64| {
            let i = (took.len() as f64 * part) as usize;
            took.get(i).map_or(0, Duration::as_micros)
        };
        format!(
            "{} {:.0} {} {} {} {:.2} {:.2}",
            self.name,
            took.len() as f64 / wall,
            at(0.5),
            at(0.99),
            at(0.999),
            scans as f64 / wall,
            cpu as f64 / 100.0 / wall
        )
    }
}

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--bench")
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut out = std::io::stdout();
    match args[..] {
        [address, _, "setup"] => setup(&mut login(address), true),
        [address, _, "setup-small"] => setup(&mut login(address), false),
        [
            address,
            pid,
            "mixed",
            name,
            clients,
            rate,
            scans,
            helpers,
            seconds,
        ] => {
            let mixed = Mixed {
                name,
                clients: clients.parse().expect("clients"),
                rate: rate.parse().expect("a rate"),
                scans: scans.parse().expect("scans"),
                helpers,
                time: Duration::from_secs_f64(seconds.parse().expect("seconds")),
            };
            let _ = writeln!(out, "{}", mixed.run(address, pid.parse().expect("a pid")));
        }
        [address, pid, name, count, clients] => {
            let pid: u32 = pid.parse().expect("a pid");
            let (count, n): (u64, u64) = (count.parse().expect("n"), clients.parse().expect("n"));
            let fresh = prepare(&mut login(address), name, count / n, n);
            let mut all: Vec<Client> = (0..n).map(|_| login(address)).collect();
            for (who, c) in (0..).zip(&mut all) {
                parse(c, name);
                if !fresh {
                    work(c, name, (count / 20).min(500), who);
                }
            }
            // pscale treats a session as the only one at work a second after the last other one.
            std::thread::sleep(Duration::from_millis(1_100));
            let (cpu, start) = (ticks(pid), Instant::now());
            std::thread::scope(|s| {
                for (who, c) in (0..).zip(&mut all) {
                    s.spawn(move || work(c, name, count / n, who + 100));
                }
            });
            let (wall, cpu) = (start.elapsed(), ticks(pid) - cpu);
            let done = (count / n * n) as f64;
            let _ = writeln!(
                out,
                "{name} {n} {:.0} {:.1}",
                done / wall.as_secs_f64(),
                cpu as f64 * 10_000.0 / done
            );
        }
        _ => {
            let _ = writeln!(out, "load: needs a running server: scripts/server-vs-pg.sh");
        }
    }
}
