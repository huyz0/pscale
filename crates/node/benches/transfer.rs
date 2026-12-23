//! A transfer between two tables that different servers have, and the CPU time that all their
//! processes take for one: `scripts/transfer-vs-pg.sh` runs it (AC-56 of the spec for spread
//! databases).
//!
//!   transfer <transactions> <clients> pscale <binary> <directory> <voters>
//!   transfer <transactions> <clients> <two-phase | fdw> <address> <pid> <address> <pid>
//!   transfer hold <binary> <directory>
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

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "../tests/support/cluster.rs"]
mod cluster;
mod support;

use std::io::Write as _;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use client::Client;
use cluster::Files;
use support::{execute, login, parse, run, ticks};

const ROWS: u64 = 100_000;
const TABLE: &str = "(id int primary key, balance int, filler text)";
const TAKE: &str = "update accounts set balance = balance - $1 where id = $2";
const GIVE: &str = "update savings set balance = balance + $1 where id = $2";

/// Nodes that are killed at the end.
struct Nodes(Vec<Child>);

impl Drop for Nodes {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Starts the nodes; where each listens.
fn start(binary: &str, dir: &str, voters: &str) -> (Nodes, Vec<String>) {
    let (n, groups) = match voters {
        "1" => (2, "group 1 1\ngroup 2 2\n"),
        "3" => (3, "group 1 1 2 3\ngroup 2 1 2 3\n"),
        _ => panic!("1 or 3 voters"),
    };
    let files = Files::new(dir.into(), n);
    let (places, _) = files.text.split_once("group").expect("a group");
    std::fs::write(files.path("cluster"), format!("{places}{groups}")).expect("a cluster file");
    let ports: Vec<_> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a port"))
        .collect();
    let at: Vec<String> = ports
        .iter()
        .map(|l| l.local_addr().expect("bound").to_string())
        .collect();
    drop(ports);
    let all = (1..=n).zip(&at).map(|(n, address)| {
        Command::new(binary)
            .arg(format!("--data={}", files.data(n).display()))
            .arg(format!("--listen={address}"))
            .arg("--clock-error=100")
            .args(files.options(n))
            .env("PSCALE_PASSWORD", "secret")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starts")
    });
    (Nodes(all.collect()), at)
}

/// What `f` comes to, tried again for 30 s.
fn soon<T>(mut f: impl FnMut() -> Result<T, String>) -> T {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match f() {
            Ok(done) => return done,
            Err(e) => assert!(Instant::now() < until, "{e}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Makes the database `bank`, once the nodes have a leader, and answers with a session in it.
fn made(address: &str, how: &str) -> Client {
    soon(|| TcpStream::connect(address).map_err(|e| e.to_string()));
    // The first leader makes the database `postgres`.
    let mut c = soon(|| Client::login(address, &[("database", "postgres")]));
    run(&mut c, &format!("create database bank with {how}"));
    login(address, "bank")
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
/// accounts of its own: a row that two want is refused where it is read at one snapshot.
fn work(all: &mut [Client], count: u64, (who, n): (u64, u64)) {
    let mut x = who.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut account = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        ["7".to_string(), (x % (ROWS / n) * n + who).to_string()]
    };
    for k in 0..count {
        let (from, to) = (account(), account());
        match all {
            [c] => {
                execute(c, 0, &[]);
                execute(c, 1, &from);
                execute(c, 2, &to);
                execute(c, 3, &[]);
            }
            [a, b] => {
                execute(a, 0, &[]);
                execute(b, 0, &[]);
                execute(a, 1, &from);
                execute(b, 1, &to);
                for what in ["prepare transaction", "commit prepared"] {
                    run(a, &format!("{what} 't{who}_{k}'"));
                    run(b, &format!("{what} 't{who}_{k}'"));
                }
            }
            _ => unreachable!("one or two servers"),
        }
    }
}

/// Prints transfers per second and microseconds of CPU for each of `count` transfers by `n` clients.
fn measure(what: &str, (count, n): (u64, u64), pids: &[u32], open: impl Fn() -> Vec<Client>) {
    let mut all: Vec<Vec<Client>> = (0..n).map(|_| open()).collect();
    for (who, c) in (0..).zip(&mut all) {
        work(c, 200, (who, n));
    }
    std::thread::sleep(Duration::from_millis(1_100));
    let cpu = || pids.iter().map(|p| ticks(*p)).sum::<u64>();
    let (before, start) = (cpu(), Instant::now());
    std::thread::scope(|s| {
        for (who, c) in (0..).zip(&mut all) {
            s.spawn(move || work(c, count / n, (who, n)));
        }
    });
    let (wall, cpu) = (start.elapsed(), cpu() - before);
    let done = (count / n * n) as f64;
    let _ = writeln!(
        std::io::stdout(),
        "{what} {n} {:.0} {:.1}",
        done / wall.as_secs_f64(),
        cpu as f64 * 10_000.0 / done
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
            parse(&mut one, &["begin", TAKE, GIVE, "commit"]);
            return vec![one];
        }
        let mut two = login(b, "postgres");
        parse(&mut one, &["begin", TAKE]);
        parse(&mut two, &["begin", GIVE]);
        vec![one, two]
    });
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
                parse(&mut c, &["begin", TAKE, GIVE, "commit"]);
                vec![c]
            });
        }
        ["hold", binary, dir] => {
            let (nodes, at) = start(binary, dir, "1");
            made(&at[0], "anchor = 1");
            let mut out = std::io::stdout();
            for (node, at) in nodes.0.iter().zip(&at) {
                let _ = writeln!(out, "{at} {}", node.id());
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
