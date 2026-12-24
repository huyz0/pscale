//! A transfer between two tables that different servers have, and the CPU time that all their
//! processes take for one: `scripts/transfer-vs-pg.sh` runs it (AC-56 of the spec for spread
//! databases).
//!
//!   transfer <transactions> <clients> pscale <binary> <directory> <voters>
//!   transfer <transactions> <clients> <two-phase | fdw> <address> <pid> <address> <pid>
//!   transfer hold <binary> <directory>
//!   transfer hold-whole <binary> <directory>
//!   transfer hold-many <binary> <directory> <databases>
//!
//! `PSCALE_LEVEL` is the isolation level that each transaction asks for, if it is set.
//!
//! - `pscale`: a table in each of two groups, on two nodes with a voter of one group each, or on three
//!   with one of both.
//! - `two-phase`: two Postgres servers with a table each. The client updates both and commits with
//!   `PREPARE TRANSACTION` and `COMMIT PREPARED` at each. What a coordinator would have to write
//!   down in between is left out, which favours Postgres.
//! - `fdw`: the client is at the first, and the second's table is a `postgres_fdw` one there. Its
//!   commit is not atomic: `postgres_fdw` cannot prepare.
//! - `hold`: starts the two nodes, makes the database `bank` in the group of the first, prints each
//!   node's address and process, and keeps them until its input ends: `scripts/relay-vs-pgbouncer.sh`
//!   has load relayed by the second.
//! - `hold-whole`: the same with three nodes that each have all of one group, the one that leads it
//!   first, for `scripts/replicated-vs-pg.sh`.
//! - `hold-many`: three nodes with twelve groups that each have a voter on all, and as many databases
//!   as asked for, `tenant0` and so on; prints `node <address> <pid>` for each node, then each database
//!   and the node that leads it.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
mod support;

use std::io::Write as _;
use std::process::Child;
use std::time::{Duration, Instant};

use client::Client;
use nodes::{made, soon, start};
use support::{execute, login, parse, run, ticks, try_run};

const ROWS: u64 = 100_000;
const TABLE: &str = "(id int primary key, balance int, filler text)";
const TAKE: &str = "update accounts set balance = balance - $1 where id = $2";
const GIVE: &str = "update savings set balance = balance + $1 where id = $2";

/// How each transaction begins.
fn begin() -> String {
    match std::env::var("PSCALE_LEVEL") {
        Ok(level) => format!("begin isolation level {level}"),
        Err(_) => "begin".into(),
    }
}

fn fill(c: &mut Client, table: &str) {
    for k in 0..ROWS / 1_000 {
        let rows: Vec<String> = (k * 1_000..(k + 1) * 1_000)
            .map(|i| format!("({i}, 0, '{:084}')", 0))
            .collect();
        run(c, &format!("insert into {table} values {}", rows.join(",")));
    }
}

/// The transfers of client `who` of `n`, over one session or one at each server. Each client has
/// accounts of its own: a row that two want is refused where it is read at one snapshot. Returns how
/// many were refused, and done again: Postgres refuses for rows of one page of an index at SERIALIZABLE.
fn work(all: &mut [Client], count: u64, (who, n): (u64, u64)) -> u64 {
    let mut refused = 0;
    let mut x = who.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut account = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        ["7".to_string(), (x % (ROWS / n) * n + who).to_string()]
    };
    for k in 0..count {
        let (from, to) = (account(), account());
        while !transfer(all, &format!("t{who}_{k}"), &from, &to) {
            refused += 1;
        }
    }
    refused
}

/// One transfer; false if it is refused, and rolled back.
fn transfer(all: &mut [Client], name: &str, from: &[String], to: &[String]) -> bool {
    match all {
        [c] => {
            let done = execute(c, 0, &[]) && execute(c, 1, from) && execute(c, 2, to);
            if done && execute(c, 3, &[]) {
                return true;
            }
            run(c, "rollback");
            false
        }
        [a, b] => {
            let mut done = execute(a, 0, &[]) && execute(b, 0, &[]);
            done = done && execute(a, 1, from) && execute(b, 1, to);
            let prepare = format!("prepare transaction '{name}'");
            let held = [&mut *a, &mut *b].map(|c| {
                done = done && try_run(c, &prepare);
                done
            });
            let end = if done { "commit" } else { "rollback" };
            for (c, held) in [a, b].into_iter().zip(held) {
                let end = if held {
                    format!("{end} prepared '{name}'")
                } else {
                    "rollback".into()
                };
                run(c, &end);
            }
            done
        }
        _ => unreachable!("one or two servers"),
    }
}

/// Prints transfers per second, microseconds of CPU for each of `count` transfers by `n` clients, and how
/// many were refused for each.
fn measure(what: &str, (count, n): (u64, u64), pids: &[u32], open: impl Fn() -> Vec<Client>) {
    let mut all: Vec<Vec<Client>> = (0..n).map(|_| open()).collect();
    for (who, c) in (0..).zip(&mut all) {
        work(c, 200, (who, n));
    }
    std::thread::sleep(Duration::from_millis(1_100));
    let cpu = || pids.iter().map(|p| ticks(*p)).sum::<u64>();
    let (before, start) = (cpu(), Instant::now());
    let refused: u64 = std::thread::scope(|s| {
        let each = (0..).zip(&mut all);
        let each = each.map(|(who, c)| s.spawn(move || work(c, count / n, (who, n))));
        let each: Vec<_> = each.collect();
        each.into_iter().map(|c| c.join().expect("a client")).sum()
    });
    let (wall, cpu) = (start.elapsed(), cpu() - before);
    let done = (count / n * n) as f64;
    let _ = writeln!(
        std::io::stdout(),
        "{what} {n} {:.0} {:.1} {:.3}",
        done / wall.as_secs_f64(),
        cpu as f64 * 10_000.0 / done,
        refused as f64 / done
    );
}

fn postgres(what: &str, size: (u64, u64), [a, b]: [&str; 2], pids: [&str; 2]) {
    let (mut first, mut second) = (login(a, "postgres"), login(b, "postgres"));
    run(&mut first, "drop server if exists other cascade");
    for (c, table) in [(&mut first, "accounts"), (&mut second, "savings")] {
        run(c, &format!("drop table if exists {table}"));
        run(c, &format!("create table {table} {TABLE}"));
        fill(c, table);
        run(c, &format!("vacuum analyze {table}"));
    }
    if what == "fdw" {
        let (host, port) = b.split_once(':').expect("host:port");
        for sql in [
            "create extension if not exists postgres_fdw",
            &format!(
                "create server other foreign data wrapper postgres_fdw
                 options (host '{host}', port '{port}', dbname 'postgres')"
            ),
            "create user mapping for postgres server other options (user 'postgres')",
            "import foreign schema public limit to (savings) from server other into public",
        ] {
            run(&mut first, sql);
        }
    }
    let pids = pids.map(|p| p.parse().expect("a pid"));
    measure(what, size, &pids, || {
        let mut one = login(a, "postgres");
        if what == "fdw" {
            parse(&mut one, &[&begin(), TAKE, GIVE, "commit"]);
            return vec![one];
        }
        let mut two = login(b, "postgres");
        parse(&mut one, &[&begin(), TAKE]);
        parse(&mut two, &[&begin(), GIVE]);
        vec![one, two]
    });
}

/// Which of `nodes` runs the sessions of `bank`: a client there keeps no other node busy.
fn leader(nodes: &[Child], at: &[String], of: &str) -> usize {
    let pids: Vec<u32> = nodes.iter().map(Child::id).collect();
    let cpu = || -> Vec<u64> { pids.iter().map(|p| ticks(*p)).collect() };
    soon(|| {
        for (i, address) in at.iter().enumerate() {
            let mut c = login(address, of);
            parse(&mut c, &["select 1"]);
            let before = cpu();
            (0..5_000).for_each(|_| assert!(execute(&mut c, 0, &[]), "refused"));
            let spent: Vec<u64> = cpu().iter().zip(before).map(|(a, b)| a - b).collect();
            if spent.iter().sum::<u64>() < spent[i] * 5 / 4 {
                return Ok(i);
            }
        }
        Err("each node passes its clients on".into())
    })
}

fn main() {
    let args: Vec<String> = std::env::args().filter(|a| a != "--bench").collect();
    let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let size = |count: &str, n: &str| (count.parse().expect("n"), n.parse().expect("n"));
    match args[..] {
        [count, n, "pscale", binary, dir, voters] => {
            let (nodes, at) = start(binary, dir, voters);
            let mut c = made(&at[0], "spread = true anchor = 1");
            let sql = format!("create table savings {TABLE} with (pscale.group = 2)");
            // The second group may have no leader yet.
            soon(|| match c.query(&sql) {
                end if end[0].starts_with("error") => Err(end[0].clone()),
                _ => Ok(()),
            });
            let c = &mut c;
            run(c, &format!("create table accounts {TABLE}"));
            fill(c, "accounts");
            fill(c, "savings");
            let pids: Vec<u32> = nodes.0.iter().map(Child::id).collect();
            measure(&format!("pscale-{voters}"), size(count, n), &pids, || {
                let mut c = login(&at[0], "bank");
                parse(&mut c, &[&begin(), TAKE, GIVE, "commit"]);
                vec![c]
            });
        }
        [how @ ("hold" | "hold-whole"), binary, dir] => {
            let whole = how == "hold-whole";
            let (nodes, at) = start(binary, dir, if whole { "whole" } else { "1" });
            made(&at[0], "anchor = 1");
            let first = if whole {
                leader(&nodes.0, &at, "bank")
            } else {
                0
            };
            let mut all: Vec<_> = nodes.0.iter().zip(&at).collect();
            all.swap(0, first);
            let mut out = std::io::stdout();
            for (node, at) in all {
                let _ = writeln!(out, "{at} {}", node.id());
            }
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        ["hold-many", binary, dir, count] => {
            let (nodes, at) = start(binary, dir, "many");
            let mut out = std::io::stdout();
            let mut c = made(&at[0], "anchor = 1");
            for (node, at) in nodes.0.iter().zip(&at) {
                let _ = writeln!(out, "node {at} {}", node.id());
            }
            for i in 0..count.parse().expect("a number of databases") {
                let name = format!("tenant{i}");
                run(&mut c, &format!("create database {name}"));
                soon(|| Client::login(&at[0], &[("database", &name)]).map(drop));
                let _ = writeln!(out, "{name} {}", at[leader(&nodes.0, &at, &name)]);
            }
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        [count, n, what @ ("two-phase" | "fdw"), a, a_pid, b, b_pid] => {
            postgres(what, size(count, n), [a, b], [a_pid, b_pid]);
        }
        _ => {
            let _ = writeln!(
                std::io::stdout(),
                "transfer: needs servers: scripts/transfer-vs-pg.sh"
            );
        }
    }
}
