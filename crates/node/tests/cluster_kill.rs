//! Three processes that make one server, killed while clients write: whoever leads next has every
//! acknowledged transaction, whole.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::Client;
use cluster::Files;
use running::{Running, directory};

/// The addresses of the processes that run.
type Addresses = Arc<Mutex<BTreeMap<u64, String>>>;

struct Nodes {
    files: Files,
    up: BTreeMap<u64, Running>,
    addresses: Addresses,
}

impl Nodes {
    fn new(name: &str) -> Nodes {
        Nodes {
            files: Files::new(directory(name), 3),
            up: BTreeMap::new(),
            addresses: Addresses::default(),
        }
    }

    fn start(&mut self, n: u64) {
        let options = self.files.options(n);
        let options: Vec<&str> = options.iter().map(|o| &**o).collect();
        let said = File::create(self.said(n)).unwrap();
        let node = Running::saying(&self.files.data(n), &options, said);
        let mut all = self.addresses.lock().unwrap();
        all.insert(n, node.address.clone());
        self.up.insert(n, node);
    }

    fn kill(&mut self, n: u64) {
        self.addresses.lock().unwrap().remove(&n);
        self.up.remove(&n);
    }

    /// Who says that it serves the databases: each who did so before was killed since.
    fn leader(&self) -> u64 {
        let begun = Instant::now();
        loop {
            // Each start begins a new file.
            let serves = |n: &u64| {
                let said = fs::read_to_string(self.said(*n)).unwrap();
                said.contains("serves the databases of group 1 now")
            };
            if let Some(n) = self.up.keys().copied().find(serves) {
                return n;
            }
            assert!(begun.elapsed() < Duration::from_secs(60), "nobody leads");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Where node `n` says what it has to say.
    fn said(&self, n: u64) -> std::path::PathBuf {
        self.files.path(&format!("said{n}"))
    }
}

impl Drop for Nodes {
    fn drop(&mut self) {
        self.up.clear();
        let _ = fs::remove_dir_all(&self.files.dir);
    }
}

/// A client of any node, once there is a leader.
fn login(all: &Addresses) -> Client {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        let now = all.lock().unwrap().clone();
        for address in now.values() {
            // It may be killed at any time.
            if TcpStream::connect(address).is_ok()
                && let Ok(Ok(c)) =
                    std::panic::catch_unwind(|| Client::login(address, &[("database", "postgres")]))
            {
                return c;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("nobody leads");
}

/// Writes transactions of two rows, through any node, until told to stop; returns those
/// acknowledged and the longest time without one.
fn write(all: &Addresses, w: u32, stop: &AtomicBool) -> (BTreeSet<u32>, Duration) {
    let (mut done, mut longest) = (BTreeSet::new(), Duration::ZERO);
    let mut c = login(all);
    let mut last = Instant::now();
    for i in (w..).step_by(10) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let answer = c.query(&format!("insert into t values ({i}, 1), ({i}, 2)"));
        if answer.first().is_some_and(|l| l == "done INSERT 0 2") {
            longest = longest.max(last.elapsed());
            last = Instant::now();
            done.insert(i);
        } else {
            c = login(all);
        }
    }
    (done, longest)
}

#[test]
fn what_was_acknowledged_outlives_the_leader_s_process() {
    let mut nodes = Nodes::new("cluster-kill");
    (1..=3).for_each(|n| nodes.start(n));
    let mut c = login(&nodes.addresses);
    let made = c.query("create table t (i int, part int, primary key (i, part))");
    assert_eq!(made[0], "done CREATE TABLE");
    let stop = Arc::<AtomicBool>::default();
    let writers: Vec<_> = (0..4)
        .map(|w| {
            let (all, stop) = (Arc::clone(&nodes.addresses), Arc::clone(&stop));
            std::thread::spawn(move || write(&all, w, &stop))
        })
        .collect();
    // The leader each time.
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(700));
        let n = nodes.leader();
        nodes.kill(n);
        drop(login(&nodes.addresses));
        nodes.start(n);
    }
    std::thread::sleep(Duration::from_millis(700));
    stop.store(true, Ordering::Relaxed);
    let (mut acknowledged, mut longest) = (BTreeSet::new(), Duration::ZERO);
    for w in writers {
        let (done, gap) = w.join().unwrap();
        acknowledged.extend(done);
        longest = longest.max(gap);
    }
    // Everybody goes, and comes back.
    (1..=3).for_each(|n| nodes.kill(n));
    (1..=3).for_each(|n| nodes.start(n));
    let mut c = login(&nodes.addresses);
    let rows = c.query("select i from t");
    let rows = rows.iter().filter_map(|l| l.strip_prefix("row "));
    let mut there = BTreeMap::<u32, u32>::new();
    rows.for_each(|r| *there.entry(r.parse().unwrap()).or_default() += 1);
    let torn: Vec<_> = there.iter().filter(|(_, n)| **n != 2).collect();
    assert!(torn.is_empty(), "in part: {torn:?}");
    let lost: Vec<_> = acknowledged
        .iter()
        .filter(|i| !there.contains_key(i))
        .collect();
    assert!(lost.is_empty(), "lost {lost:?}");
    assert!(acknowledged.len() > 100, "only {}", acknowledged.len());
    assert!(longest < Duration::from_secs(20), "{longest:?}");
}

/// Waits until the file has `what` in it.
fn hears(path: &Path, what: &str) {
    let start = Instant::now();
    loop {
        let said = fs::read_to_string(path).unwrap();
        if said.contains(what) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "{said}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_node_with_another_key_or_file_is_refused_and_both_say_why() {
    let mut nodes = Nodes::new("cluster-key");
    nodes.start(1);
    nodes.start(2);
    let mut c = login(&nodes.addresses);
    c.query("create table t (a int primary key)");
    let (key, file) = (nodes.files.path("key"), nodes.files.path("cluster"));
    let text = fs::read_to_string(&file).unwrap();
    let why = "its cluster key, cluster file or object store is another one";
    for (path, was, other) in [
        (&key, vec![7; 32], vec![8; 32]),
        (
            &file,
            text.clone().into_bytes(),
            text.replace("zone-3", "zone-4").into_bytes(),
        ),
    ] {
        // Each time anew: they say one thing once.
        nodes.kill(2);
        nodes.start(2);
        fs::write(path, other).unwrap();
        nodes.start(3);
        hears(&nodes.said(3), &format!("refused by it: {why}"));
        hears(&nodes.said(2), &format!("a peer was refused: {why}"));
        // The two go on without it.
        let mut c = login(&nodes.addresses);
        assert_eq!(c.query("select a from t").last().unwrap(), "ready I");
        nodes.kill(3);
        fs::write(path, was).unwrap();
        fs::remove_dir_all(nodes.files.data(3)).unwrap();
    }
    // One whose certificate is another's.
    nodes.files.certify(3, 2);
    nodes.kill(2);
    nodes.start(2);
    nodes.start(3);
    let why = "its certificate is not that of the node it says it is";
    hears(&nodes.said(2), &format!("a peer was refused: {why}"));
}
