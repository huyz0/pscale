//! Queries over tables that lie on three nodes, and the CPU time that each node takes for one, against
//! plain tables of a third of the rows, and all rows in Postgres 17. Each node has such a third in a database
//! of its own, and all three run the query at once: they share this machine's memory and caches then, too.
//! `scripts/fragments-vs-pg.sh` runs it (AC-131 of the spec for distributed joins).
//!
//!   fragments <rows> <rounds> <binary> <directory> <address of Postgres> <its process>

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
mod support;

use std::io::Write as _;
use std::process::Child;
use std::time::Instant;

use client::Client;
use nodes::{made, soon, start};
use support::{execute, login, parse, run, ticks};

/// Each query's name, and it over the tables `T` and `M`, whose key is the same, and `kinds`.
const QUERIES: [(&str, &str); 8] = [
    ("sum", "select count(*), sum(v), max(a) from T"),
    ("filter", "select count(*) from T where s like '%77%'"),
    ("group", "select a, count(*), sum(v) from T group by a"),
    (
        "first",
        "select id, v, s from T order by v desc, id limit 10",
    ),
    (
        "join",
        "select count(*), sum(m.n) from T t join M m using (id)",
    ),
    (
        "join_group",
        "select t.a, count(*), sum(m.n) from T t join M m using (id) group by t.a",
    ),
    (
        "anti",
        "select count(*) from T t where not exists (select from M m where m.id = t.id and m.n < 500)",
    ),
    (
        "kinds",
        "select k.name, count(*), sum(t.v) from T t join kinds k on k.a = t.a group by k.name",
    ),
];

/// How long each is run at a time, at least, in 1/100 s of CPU.
const ENOUGH: u64 = 100;

const COLUMNS: [&str; 2] = [
    "(id int primary key, a int, v int, s text)",
    "(id int primary key, n int)",
];

/// Fills `t` and `m` with every `by`th row of `rows`, some at a time.
fn fill(c: &mut Client, (t, m): (&str, &str), rows: u64, by: u64) {
    const SOME: u64 = 100_000;
    for from in (0..rows).step_by(SOME as usize) {
        let i = format!("generate_series({from}, {}, {by}) i", from + SOME - 1);
        // Of numbers that rise and are all below 2^31 those of a multiplier look like any.
        let x = "(i * 7919::bigint % 1000003)::int";
        run(
            c,
            &format!("insert into {t} select i, {x} % 1000, {x}, 'some text and ' || {x} from {i}"),
        );
        run(c, &format!("insert into {m} select i, {x} % 1000 from {i}"));
    }
}

fn kinds(c: &mut Client, with: &str) {
    run(
        c,
        &format!("create table kinds (a int primary key, name text){with}"),
    );
    run(
        c,
        "insert into kinds select i, 'kind ' || i % 20 from generate_series(0, 999) i",
    );
}

fn spread(at: &str, rows: u64) -> Client {
    let mut c = made(at, "spread = true anchor = 1");
    // The other groups may have no leader yet.
    for g in 1..=3 {
        soon(|| {
            match c.query(&format!(
                "create table g{g} (i int) with (pscale.group = {g})"
            )) {
                end if end[0].starts_with("error") => Err(end[0].clone()),
                _ => Ok(()),
            }
        });
    }
    for (t, columns) in ["t", "m"].into_iter().zip(COLUMNS) {
        run(
            &mut c,
            &format!("create table {t} {columns} partition by hash (id)"),
        );
        for g in 0..3 {
            run(
                &mut c,
                &format!(
                    "create table {t}{g} partition of {t} for values with (modulus 3, remainder {g}) \
                     with (pscale.group = {})",
                    g + 1
                ),
            );
        }
    }
    fill(&mut c, ("t", "m"), rows, 1);
    kinds(&mut c, " with (pscale.replicate = 'all_groups')");
    c
}

/// A session of each node over a third of the rows in plain tables.
fn thirds(c: &mut Client, at: &[String], rows: u64) -> Vec<Client> {
    let one = |(g, at): (usize, &String)| {
        let name = format!("third{g}");
        run(c, &format!("create database {name} with anchor = {g}"));
        let mut c = soon(|| Client::login(at, &[("database", &name)]));
        for (t, columns) in ["t", "m"].into_iter().zip(COLUMNS) {
            run(&mut c, &format!("create table {t} {columns}"));
        }
        fill(&mut c, ("t", "m"), rows, 3);
        kinds(&mut c, "");
        c
    };
    (1..).zip(at).map(one).collect()
}

fn whole(at: &str, rows: u64) -> Client {
    let mut c = login(at, "postgres");
    run(&mut c, "drop table if exists t, m, kinds");
    for (t, columns) in ["t", "m"].into_iter().zip(COLUMNS) {
        run(&mut c, &format!("create table {t} {columns}"));
    }
    fill(&mut c, ("t", "m"), rows, 1);
    kinds(&mut c, "");
    run(&mut c, "vacuum analyze");
    c
}

/// Milliseconds that each of `pids` takes for `sql` in every session of `all` at once, and those that pass.
fn measure(all: &mut [Client], pids: &[u32], sql: &str) -> Vec<f64> {
    for c in &mut *all {
        run(c, "deallocate all");
        parse(c, &[sql]);
    }
    let mut once = || {
        std::thread::scope(|s| {
            for c in &mut *all {
                s.spawn(|| assert!(execute(c, 0, &[]), "refused"));
            }
        });
    };
    let cpu = || -> Vec<u64> { pids.iter().map(|p| ticks(*p)).collect() };
    once();
    let (before, start) = (cpu(), Instant::now());
    let mut n = 0.0;
    let after = loop {
        once();
        n += 1.0;
        let now = cpu();
        if now.iter().zip(&before).any(|(a, b)| a - b >= ENOUGH) {
            break now;
        }
    };
    let passed = start.elapsed().as_secs_f64() * 1e3 / n;
    let each = after.iter().zip(before);
    let each = each.map(|(a, b)| (a - b) as f64 * 10.0 / n);
    each.chain([passed]).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().filter(|a| a != "--bench").collect();
    let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let mut out = std::io::stdout();
    let [rows, rounds, binary, dir, postgres, pid] = args[..] else {
        let _ = writeln!(out, "fragments: needs servers: scripts/fragments-vs-pg.sh");
        return;
    };
    let rows = rows.parse().expect("how many rows");
    let (nodes, at) = start(binary, dir, "each");
    let mut ours = [spread(&at[0], rows)];
    let mut thirds = thirds(&mut ours[0], &at, rows);
    let mut theirs = [whole(postgres, rows)];
    let pids: Vec<u32> = nodes.0.iter().map(Child::id).collect();
    let pid = [pid.parse().expect("a process")];
    for _ in 0..rounds.parse().expect("how many rounds") {
        for (name, sql) in QUERIES {
            let sql = sql.replace(" T", " t").replace(" M ", " m ");
            let all = [
                ("spread", measure(&mut ours, &pids, &sql)),
                ("third", measure(&mut thirds, &pids, &sql)),
                ("postgres", measure(&mut theirs, &pid, &sql)),
            ];
            for (what, ms) in all {
                let ms: Vec<String> = ms.iter().map(|x| format!("{x:.2}")).collect();
                let _ = writeln!(out, "{name} {what} {}", ms.join(" "));
            }
        }
    }
}
