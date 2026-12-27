//! Nodes that a load client starts for itself.

use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::client::Client;
use crate::cluster::Files;
use crate::support::{login, run};

/// Nodes that are killed at the end.
pub struct Nodes(pub Vec<Child>);

impl Drop for Nodes {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Starts the nodes; where each listens. `voters` is how many each of two groups has, `whole` for
/// one group with a voter on each of three, `each` for a node of its own for each of three groups, or `many` for twelve such groups.
pub fn start(binary: &str, dir: &str, voters: &str) -> (Nodes, Vec<String>) {
    let many: String = (1..=12).map(|g| format!("group {g} 1 2 3\n")).collect();
    let (n, groups) = match voters {
        "many" => (3, many.as_str()),
        "1" => (2, "group 1 1\ngroup 2 2\n"),
        "3" => (3, "group 1 1 2 3\ngroup 2 1 2 3\n"),
        "each" => (3, "group 1 1\ngroup 2 2\ngroup 3 3\n"),
        "whole" => (3, "group 1 1 2 3\n"),
        _ => panic!("1 or 3 voters, each, whole or many"),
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
        let said = std::fs::File::create(files.path(&format!("node{n}.log"))).expect("a file");
        Command::new(binary)
            .arg(format!("--data={}", files.data(n).display()))
            .arg(format!("--listen={address}"))
            .arg("--clock-error=100")
            // Without an object store all rows stay in memory.
            .arg("--data-memory=3072")
            .args(files.options(n))
            .env("PSCALE_PASSWORD", "secret")
            .stdout(Stdio::null())
            .stderr(said)
            .spawn()
            .expect("starts")
    });
    (Nodes(all.collect()), at)
}

/// What `f` comes to, tried again for 30 s.
pub fn soon<T>(mut f: impl FnMut() -> Result<T, String>) -> T {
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
pub fn made(address: &str, how: &str) -> Client {
    soon(|| TcpStream::connect(address).map_err(|e| e.to_string()));
    // The first leader makes the database `postgres`.
    let mut c = soon(|| Client::login(address, &[("database", "postgres")]));
    run(&mut c, &format!("create database bank with {how}"));
    login(address, "bank")
}
