//! The listener with real clients and many connections. The psql, pgbench and
//! 1,000-connection tests are run by `scripts/wire-oracle.sh` (ignored by
//! default: they need psql and pgbench on PATH, or take seconds).
//! AC-15: psql and pgbench connect to the listener with SCRAM, run simple and
//! extended statements and disconnect. AC-17: 1,000 idle connections hold at
//! most 32 KB of heap each, the listener's tasks included.

use std::alloc::System;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

use pscale_wire::Server;
use pscale_wire::testkit::ScriptService;
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};
use support::login;

mod support;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Starts the listener on a free port in its own runtime thread.
fn start() -> (SocketAddr, Server<ScriptService>) {
    let server = Server::new(ScriptService::new(&[("postgres", "secret")]));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let run = server.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            run.run(listener).await
        })
    });
    (addr, server)
}

fn client(program: &str, addr: SocketAddr, args: &[&str], stdin: &str) -> String {
    let mut child = Command::new(program)
        .args([
            "-h",
            &addr.ip().to_string(),
            "-p",
            &addr.port().to_string(),
            "-U",
            "postgres",
        ])
        .args(args)
        .env("PGPASSWORD", "secret")
        .env("PGSSLMODE", "disable")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{program} on PATH: {e}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{program} {args:?} failed:\n{text}");
    text
}

#[test]
#[ignore = "needs psql and pgbench on PATH; run by scripts/wire-oracle.sh"]
fn psql_and_pgbench_connect_with_scram() {
    let (addr, server) = start();
    let simple = client(
        "psql",
        addr,
        &["-d", "postgres", "-At", "-c", "SELECT 1"],
        "",
    );
    assert_eq!(simple.trim(), "1");
    let extended = client(
        "psql",
        addr,
        &["-d", "postgres", "-At", "-f", "-"],
        "SELECT $1::int4 AS v \\bind 7 \\g\n",
    );
    assert_eq!(extended.trim(), "7");
    let script =
        std::env::temp_dir().join(format!("pscale-wire-pgbench-{}.sql", std::process::id()));
    std::fs::write(&script, "SELECT 1;\n").unwrap();
    for mode in ["simple", "extended", "prepared"] {
        let out = client(
            "pgbench",
            addr,
            &[
                "-n",
                "-M",
                mode,
                "-c",
                "4",
                "-t",
                "500",
                "-f",
                script.to_str().unwrap(),
                "postgres",
            ],
            "",
        );
        assert!(
            out.contains("number of transactions actually processed: 2000/2000"),
            "{mode}:\n{out}"
        );
        assert!(
            out.contains("number of failed transactions: 0 "),
            "{mode}:\n{out}"
        );
    }
    std::fs::remove_file(script).unwrap();
    wait_for(|| server.sessions() == 0);
}

fn wait_for(done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

fn held() -> isize {
    let s = GLOBAL.stats();
    s.bytes_allocated as isize - s.bytes_deallocated as isize + s.bytes_reallocated
}

#[test]
fn the_listener_counts_open_sessions() {
    let (addr, server) = start();
    assert_eq!(server.sessions(), 0);
    let a = login(addr);
    let b = login(addr);
    wait_for(|| server.sessions() == 2);
    drop(a);
    wait_for(|| server.sessions() == 1);
    drop(b);
    wait_for(|| server.sessions() == 0);
}

#[test]
#[ignore = "opens 1,000 sockets for seconds; run by scripts/wire-oracle.sh"]
fn idle_connections_hold_at_most_32_kb_each() {
    const N: usize = 1000;
    let (addr, server) = start();
    // Warm the runtime, the test engine's statics and the listener's table.
    drop(login(addr));
    wait_for(|| server.sessions() == 0);
    let before = held();
    let conns: Vec<TcpStream> = (0..N).map(|_| login(addr)).collect();
    wait_for(|| server.sessions() == N);
    std::thread::sleep(Duration::from_millis(100));
    let per = (held() - before) / N as isize;
    // The number for VERIFIED.md, shown with --nocapture.
    writeln!(std::io::stdout(), "heap held per idle connection: {per} B").unwrap();
    assert!(per <= 32 * 1024, "{per} B per idle connection");
    drop(conns);
    wait_for(|| server.sessions() == 0);
}
