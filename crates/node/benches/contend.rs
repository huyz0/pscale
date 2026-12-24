//! Clients at SERIALIZABLE that are in each other's way, beside Postgres's SSI:
//! `scripts/contend-vs-pg.sh` runs it (AC-67 of the spec for SERIALIZABLE across groups).
//!
//!   contend <seconds> pscale <binary> <directory>
//!   contend <seconds> postgres <address>
//!
//! With `pscale` the tables `l` and `r` are in groups that two nodes lead.
//!
//! - `pairs`: eight clients read one of 16 pairs of rows, one of each table, and update one of the two.
//!   Whoever is refused tries the same again until it commits.
//! - `read`: eight clients read one row of `l` all the time, and update a row of their own in each table.
//!   A ninth updates the row that they read.
//! - `alone`: one client reads a row of `r` and updates one of `l`; `lower` is the same at REPEATABLE READ,
//!   where the group of `r` has no part in the commit.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/cluster.rs"]
#[allow(dead_code)]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[allow(dead_code)]
mod support;

use std::io::Write as _;
use std::time::{Duration, Instant};

use client::Client;
use nodes::{made, soon, start};
use support::{login, run, try_run};

const CLIENTS: u64 = 8;
const PAIRS: u64 = 16;
const SERIAL: &str = "serializable";

/// What a client did.
#[derive(Default)]
struct Did {
    refused: u64,
    /// From the first `BEGIN` of each transaction until it committed.
    took: Vec<Duration>,
}

/// Runs `sqls` as one transaction until it commits.
fn commit(c: &mut Client, level: &str, sqls: &[String], did: &mut Did) {
    let since = Instant::now();
    'again: loop {
        let begin = format!("begin isolation level {level}");
        for sql in [&begin].into_iter().chain(sqls).chain([&"commit".into()]) {
            if !try_run(c, sql) {
                did.refused += 1;
                run(c, "rollback");
                continue 'again;
            }
        }
        did.took.push(since.elapsed());
        return;
    }
}

fn update(table: &str, id: u64) -> String {
    format!("update {table} set v = v + 1 where id = {id}")
}

fn read(table: &str, id: u64) -> String {
    format!("select v from {table} where id = {id}")
}

/// Everything that `work` does for `time`, one client after another.
fn all(
    open: &(impl Fn() -> Client + Sync),
    n: u64,
    time: Duration,
    work: impl Fn(u64, u64, &mut Client, &mut Did) + Sync,
) -> Vec<Did> {
    let until = Instant::now() + time;
    let one = |who: u64| {
        let (mut c, mut did) = (open(), Did::default());
        let mut x = (who + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        while Instant::now() < until {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            work(who, x >> 8, &mut c, &mut did);
        }
        did
    };
    let one = &one;
    std::thread::scope(|s| {
        let running: Vec<_> = (0..n).map(|who| s.spawn(move || one(who))).collect();
        let done = running.into_iter().map(|r| r.join().expect("a client"));
        done.collect()
    })
}

/// Commits a second, refusals for each, and in ms the time of the middle one, of one in a hundred and
/// of the slowest.
fn say(what: &str, time: Duration, did: &[Did]) {
    let mut took: Vec<_> = did.iter().flat_map(|d| &d.took).collect();
    took.sort();
    let refused: u64 = did.iter().map(|d| d.refused).sum();
    let n = took.len();
    let at = |i: usize| took[i.min(n - 1)].as_secs_f64() * 1e3;
    let _ = writeln!(
        std::io::stdout(),
        "{what} {:.0} {:.3} {:.2} {:.2} {:.2}",
        n as f64 / time.as_secs_f64(),
        refused as f64 / n as f64,
        at(n / 2),
        at(n * 99 / 100),
        at(n)
    );
}

fn contend(who: &str, time: Duration, open: &(impl Fn() -> Client + Sync)) {
    let rows = |c: &mut Client| {
        for t in ["l", "r"] {
            let sql = format!("insert into {t} select i, 0 from generate_series(0, 199) i");
            run(c, &sql);
        }
    };
    rows(&mut open());
    let did = all(open, CLIENTS, time, |_, x, c, did| {
        let (pair, side) = (x % PAIRS, ["l", "r"][(x / PAIRS % 2) as usize]);
        let sqls = [read("l", pair), read("r", pair), update(side, pair)];
        commit(c, SERIAL, &sqls, did);
    });
    say(&format!("{who} pairs"), time, &did);
    let did = all(open, CLIENTS + 1, time, |who, _, c, did| {
        if who == CLIENTS {
            commit(c, SERIAL, &[update("l", 0)], did);
            std::thread::sleep(Duration::from_millis(20));
        } else {
            let own = 100 + who;
            let sqls = [read("l", 0), update("l", own), update("r", own)];
            commit(c, SERIAL, &sqls, did);
        }
    });
    let (readers, writer) = did.split_at(CLIENTS as usize);
    say(&format!("{who} readers"), time, readers);
    say(&format!("{who} writer"), time, writer);
    for (what, level) in [("alone", SERIAL), ("lower", "repeatable read")] {
        let did = all(open, 1, time, |_, x, c, did| {
            commit(c, level, &[read("r", x % 100), update("l", x % 100)], did);
        });
        say(&format!("{who} {what}"), time, &did);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().filter(|a| a != "--bench").collect();
    let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let time = |s: &str| Duration::from_secs(s.parse().expect("seconds"));
    const TABLE: &str = "(id int primary key, v int)";
    match args[..] {
        [seconds, "pscale", binary, dir] => {
            let (_nodes, at) = start(binary, dir, "1");
            let mut c = made(&at[0], "spread = true anchor = 1");
            let sql = format!("create table r {TABLE} with (pscale.group = 2)");
            // The second group may have no leader yet.
            soon(|| match c.query(&sql) {
                end if end[0].starts_with("error") => Err(end[0].clone()),
                _ => Ok(()),
            });
            run(&mut c, &format!("create table l {TABLE}"));
            contend("pscale", time(seconds), &|| login(&at[0], "bank"));
        }
        [seconds, "postgres", address] => {
            let mut c = login(address, "postgres");
            run(&mut c, "drop table if exists l, r");
            for t in ["l", "r"] {
                run(&mut c, &format!("create table {t} {TABLE}"));
            }
            contend("postgres", time(seconds), &|| login(address, "postgres"));
        }
        _ => {
            let _ = writeln!(
                std::io::stdout(),
                "contend: needs servers: scripts/contend-vs-pg.sh"
            );
        }
    }
}
