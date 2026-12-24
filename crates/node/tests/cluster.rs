//! Three nodes that make one server: who leads serves clients, what it acknowledged outlives it,
//! and a node of another cluster stays out.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use nodes::Nodes;
use pscale_blob::{MemStore, TokioTimer};
use pscale_node::{Node, Objects, runtime};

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
    // Any other passes on what is said to it.
    for n in nodes.up.keys() {
        assert_eq!(numbers(&mut nodes.client(*n), "select a from t"), [1]);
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

/// The numbers a leader had in memory are lost with it, and nobody gets one twice: also when the first
/// leads again, and after a change that the second made.
#[test]
fn no_leader_gives_a_number_again() {
    let mut nodes = Nodes::new("numbers", 3);
    (1..=3).for_each(|n| nodes.start(n));
    let (first, mut c) = nodes.login();
    c.query("create sequence s");
    c.query("create table t (a serial primary key, b int)");
    let ten = "select nextval('s') from generate_series(1, 10)";
    let mut all = numbers(&mut c, ten);
    c.query("insert into t (b) values (1), (2), (3)");
    // One that is rolled back takes them all the same.
    c.query("begin");
    let answer = c.query("select nextval('s')");
    assert_eq!(answer[1..3], ["row 11", "done SELECT 1"]);
    all.push(11);
    drop(c);
    nodes.stop(first);

    let (second, mut c) = nodes.login();
    assert_ne!(first, second);
    all.extend(numbers(&mut c, ten));
    assert_eq!(
        numbers(&mut c, "insert into t (b) values (4) returning b"),
        [4]
    );
    assert_eq!(numbers(&mut c, "select count(distinct a) from t"), [4]);
    // The stretch that the log had: no more than 32 are left out.
    assert!(all.is_sorted_by(|a, b| a < b) && all.len() == 21, "{all:?}");
    assert!(all[20] <= 11 + 32 + 10, "{all:?}");
    assert_eq!(numbers(&mut c, "select setval('s', 1000)"), [1000]);
    c.query("alter sequence t_a_seq restart with 500");
    nodes.start(first);
    drop(c);
    nodes.stop(second);

    let (_, mut c) = nodes.login();
    assert_eq!(numbers(&mut c, "select nextval('s')"), [1001]);
    assert_eq!(
        numbers(&mut c, "insert into t (b) values (5) returning a"),
        [500]
    );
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
    assert_eq!(refused(&nodes, 2), "node 2 is in no group");
    // Process ids have room for the numbers of so many nodes.
    let many = "a cluster has at most 1024 nodes";
    for (n, says) in [(1_024, "node 2 is in no group"), (1_025, many)] {
        let more: String = (4..=n).map(|i| format!("\nnode {i} h{i}:1 a")).collect();
        write(&(text.replace("group 1 1 2 3", "group 1 1 3") + &more));
        assert_eq!(refused(&nodes, 2), says);
    }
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
