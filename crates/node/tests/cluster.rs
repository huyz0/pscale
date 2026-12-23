//! Three nodes that make one server: who leads serves clients, what it acknowledged outlives it,
//! and a node of another cluster stays out.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use cluster::Files;
use pscale_blob::{MemStore, TokioTimer};
use pscale_node::{Args, Close, Config, Error, Node, Objects, runtime};
use running::directory;
use tokio::runtime::Runtime;

/// Nodes in this process, each on a runtime of its own.
struct Nodes {
    files: Files,
    up: BTreeMap<u64, (Node, Runtime)>,
    objects: Option<Objects>,
}

impl Nodes {
    fn new(name: &str, n: u64) -> Nodes {
        Nodes {
            files: Files::new(directory(name), n),
            up: BTreeMap::new(),
            objects: None,
        }
    }

    fn config(&self, n: u64) -> Config {
        let data = format!("--data={}", self.files.data(n).display());
        let args = [data, "--listen=127.0.0.1:0".into(), "--buffered".into()];
        let args = args.into_iter().chain(self.files.options(n));
        let env = |_: &str| Some("secret".into());
        let read = |file: &str| fs::read_to_string(file);
        let Args::Run(mut c) = Args::parse(args, env, read).unwrap() else {
            panic!("help");
        };
        if let Some(o) = &self.objects {
            c.objects = Some(o.clone());
            c.data_memory = 1 << 20;
            c.cache = Close {
                memory: 8 << 20,
                disk: 0,
                unlocked: true,
            };
        }
        *c
    }

    fn try_start(&self, n: u64) -> Result<(Node, Runtime), Error> {
        let rt = runtime(Some(2)).unwrap();
        let node = rt.block_on(Node::start(self.config(n)))?;
        Ok((node, rt))
    }

    fn start(&mut self, n: u64) {
        let node = self.try_start(n).unwrap();
        self.up.insert(n, node);
    }

    fn stop(&mut self, n: u64) {
        let (node, rt) = self.up.remove(&n).unwrap();
        drop(node);
        rt.shutdown_timeout(Duration::from_secs(5));
    }

    /// A client of whoever leads, once somebody does, and who that is.
    fn login(&self) -> (u64, Client) {
        let start = Instant::now();
        let mut said = Vec::new();
        while start.elapsed() < Duration::from_secs(60) {
            for (n, (node, _)) in &self.up {
                match Client::login(&node.address().to_string(), &[("database", "postgres")]) {
                    Ok(c) => return (*n, c),
                    Err(e) => said.push(e),
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("nobody leads: {:?}", said.last());
    }
}

impl Drop for Nodes {
    fn drop(&mut self) {
        for n in self.up.keys().copied().collect::<Vec<_>>() {
            self.stop(n);
        }
        let _ = fs::remove_dir_all(&self.files.dir);
    }
}

fn numbers(c: &mut Client, sql: &str) -> Vec<i64> {
    let answer = c.query(sql);
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    let rows: Vec<i64> = rows.map(|r| r.parse().unwrap()).collect();
    assert_eq!(answer.last().map(|l| &**l), Some("ready I"), "{answer:?}");
    rows
}

#[test]
fn the_next_leader_serves_what_the_last_acknowledged() {
    let mut nodes = Nodes::new("three", 3);
    (1..=3).for_each(|n| nodes.start(n));
    let (first, mut c) = nodes.login();
    c.query("create table t (a int primary key)");
    c.query("create table no_key (a int)");
    assert_eq!(c.query("insert into t values (1)")[0], "done INSERT 0 1");
    c.query("insert into no_key values (1)");
    // The others say who serves.
    let other = nodes.up.keys().find(|n| **n != first).unwrap();
    let address = nodes.up[other].0.address().to_string();
    let hint = format!("Node {first} serves the databases.");
    let start = Instant::now();
    loop {
        let e = Client::login(&address, &[("database", "postgres")]);
        let e = e.err().expect("a node that does not lead");
        assert!(e.contains("57P03"), "{e}");
        if e.contains(&hint) {
            break;
        }
        // It has not heard of the leader yet.
        assert!(start.elapsed() < Duration::from_secs(30), "{e}");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(c);
    nodes.stop(first);

    let (second, mut c) = nodes.login();
    assert_ne!(first, second);
    assert_eq!(numbers(&mut c, "select a from t"), [1]);
    // It goes on counting where the first stopped.
    c.query("create table u (a int primary key)");
    c.query("insert into u values (5)");
    c.query("insert into no_key values (2)");
    assert_eq!(numbers(&mut c, "select a from t"), [1]);
    assert_eq!(numbers(&mut c, "select a from no_key order by a"), [1, 2]);
    // The first one learns what it missed, and can take over again.
    nodes.start(first);
    assert_eq!(c.query("insert into t values (2)")[0], "done INSERT 0 1");
    drop(c);
    nodes.stop(second);
    let (_, mut c) = nodes.login();
    assert_eq!(numbers(&mut c, "select a from t order by a"), [1, 2]);
    assert_eq!(numbers(&mut c, "select a from u"), [5]);
}

#[test]
fn the_next_leader_reads_the_files_too() {
    let mut nodes = Nodes::new("three-files", 3);
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    nodes.objects = Some(Objects {
        url: "s3://rows".into(),
        transport: Arc::new(store),
    });
    (1..=3).for_each(|n| nodes.start(n));
    let (first, mut c) = nodes.login();
    c.query("create table t (a int primary key, b text)");
    let wide = "x".repeat(1_000);
    for part in 0..30 {
        let rows: Vec<String> = (0..100)
            .map(|i| format!("({}, '{wide}')", part * 100 + i))
            .collect();
        let sql = format!("insert into t values {}", rows.join(","));
        // The memory is a third of that: it waits for files now and then.
        let start = Instant::now();
        while c.query(&sql)[0] != "done INSERT 0 100" {
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    drop(c);
    nodes.stop(first);
    let (_, mut c) = nodes.login();
    assert_eq!(numbers(&mut c, "select count(*) from t"), [3_000]);
    assert_eq!(numbers(&mut c, "select a from t where a = 17"), [17]);
}

#[test]
fn a_node_that_cannot_be_one_of_them_does_not_start() {
    let mut nodes = Nodes::new("not-one", 3);
    let refused = |nodes: &Nodes, n| nodes.try_start(n).err().unwrap().to_string();
    nodes.start(1);
    nodes.stop(1);
    let (data, other) = (nodes.files.data(1), nodes.files.data(2));
    // A node's vote is its own for good.
    fs::rename(&data, &other).unwrap();
    let e = refused(&nodes, 2);
    let made = |dir: &Path, line| {
        let dir = dir.display();
        format!("{dir} was made for \"{line}\", which cannot change")
    };
    assert_eq!(e, made(&other, "node 1"));
    fs::rename(&other, &data).unwrap();
    // Among other voters its log would be one of two.
    let text = nodes.files.text.clone();
    let cluster = nodes.files.path("cluster");
    let write = |text: &str| fs::write(&cluster, text).unwrap();
    write(&text.replace("group 1 1 2 3", "group 1 1 3"));
    assert_eq!(refused(&nodes, 1), made(&data, "group 1 1 2 3"));
    // Nor is it known what a log is that nothing is said about.
    write(&text);
    fs::rename(data.join("node"), data.join("lost")).unwrap();
    let e = refused(&nodes, 1);
    assert!(e.contains("/node: No such file"), "{e}");
    fs::rename(data.join("lost"), data.join("node")).unwrap();
    // A group more changes nothing for those it has.
    write(&format!("{text}\ngroup 2 1 2 3"));
    nodes.start(1);
    nodes.stop(1);
    // Nor does it go on alone.
    let mut alone = nodes.config(1);
    alone.cluster = None;
    let rt = runtime(Some(2)).unwrap();
    let e = rt.block_on(Node::start(alone)).err().unwrap().to_string();
    assert!(e.contains("master.key: No such file"), "{e}");
    // Nor a server of one node as one of three.
    let mut alone = nodes.config(3);
    alone.cluster = None;
    let node = rt.block_on(Node::start(alone)).unwrap();
    drop(node);
    rt.shutdown_timeout(Duration::from_secs(5));
    let e = refused(&nodes, 3);
    assert!(
        e.ends_with("master.key is there: the data is a server's of one node"),
        "{e}"
    );
    // One without the key writes nothing down that could not be changed after.
    let key = nodes.files.path("key");
    fs::rename(&key, nodes.files.path("elsewhere")).unwrap();
    let e = refused(&nodes, 2);
    assert!(e.contains("/key: No such file"), "{e}");
    assert!(!nodes.files.data(2).join("node").exists());

    write(&text.replace("group 1 1 2 3", "group 1 1 3"));
    assert_eq!(refused(&nodes, 2), "node 2 must be one of group 1's");
    write(&text.replace("node 2", "node 4").replace("1 2 3", "1 3 4"));
    assert_eq!(refused(&nodes, 2), "the cluster file has no node 2");
    write(&text);
    fs::copy(nodes.files.path("key2"), nodes.files.path("key3")).unwrap();
    let _ = fs::remove_dir_all(nodes.files.data(3));
    let e = refused(&nodes, 3);
    assert!(e.starts_with("the node's certificate and key"), "{e}");
}

/// Three of six are no quorum, but enough to know what any quorum acknowledged.
#[test]
fn what_is_left_of_a_lost_quorum_goes_on_with_an_object_store() {
    let mut nodes = Nodes::new("six", 6);
    nodes.objects = Some(Objects {
        url: "s3://rows".into(),
        transport: Arc::new(MemStore::new(Arc::new(TokioTimer::new()), 1)),
    });
    (1..=6).for_each(|n| nodes.start(n));
    let (first, mut c) = nodes.login();
    c.query("create table t (a int primary key)");
    assert_eq!(c.query("insert into t values (1)")[0], "done INSERT 0 1");
    drop(c);
    nodes.stop(first);
    let others: Vec<u64> = nodes.up.keys().copied().take(2).collect();
    others.into_iter().for_each(|n| nodes.stop(n));
    let (_, mut c) = nodes.login();
    assert_eq!(numbers(&mut c, "select a from t"), [1]);
    assert_eq!(c.query("insert into t values (2)")[0], "done INSERT 0 1");
}
