//! Databases in two groups of four nodes: node 4 has no voter of group 1, which keeps the directory,
//! and node 1 none of group 2.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use client::Client;
use nodes::Nodes;

const GROUPS: &str = "group 1 1 2 3\ngroup 2 2 3 4\n";

fn login(nodes: &Nodes, n: u64, database: &str) -> Result<Client, String> {
    Client::login(&nodes.address(n), &[("database", database)])
}

fn ok(c: &mut Client, sql: &str, tag: &str) {
    assert_eq!(c.query(sql), [&format!("done {tag}"), "ready I"], "{sql}");
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let answer = c.query(sql);
    assert_eq!(answer.last().map(|l| &**l), Some("ready I"), "{answer:?}");
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    rows.map(str::to_string).collect()
}

/// Whichever node a client is at, it makes, finds and uses databases of both groups.
#[test]
fn any_node_serves_databases_of_any_group() {
    let nodes = Nodes::in_groups("groups", 4, GROUPS);
    // By a node without the directory, and by one that has nothing of the second group.
    for (n, name, group) in [(4, "a", 1), (4, "b", 2), (1, "c", 1), (1, "d", 2)] {
        let mut c = nodes.client(n);
        let sql = format!("create database {name} with anchor = {group}");
        ok(&mut c, &sql, "CREATE DATABASE");
    }
    // A session in the second group makes one too.
    ok(
        &mut nodes.client_of(1, "d"),
        "create database e",
        "CREATE DATABASE",
    );
    for (i, name) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        let mut c = nodes.client_of(1 + i as u64 % 4, name);
        // Tables of the same name and id: only the databases' ids keep them apart.
        ok(
            &mut c,
            "create table t (a text primary key)",
            "CREATE TABLE",
        );
        ok(
            &mut c,
            &format!("insert into t values ('{name}')"),
            "INSERT 0 1",
        );
        for n in 1..=4 {
            let mut c = nodes.client_of(n, name);
            assert_eq!(rows(&mut c, "select a from t"), [name], "at node {n}");
        }
    }
    for n in 1..=4 {
        let e = login(&nodes, n, "none").err().unwrap();
        assert!(
            e.contains("3D000") && e.contains("\"none\" does not exist"),
            "{e}"
        );
        let mut c = nodes.client_of(n, "b");
        let e = &c.query("create database a")[0];
        assert!(
            e.contains("42P04") && e.contains("\"a\" already exists"),
            "{e}"
        );
        let e = &c.query("create database z with anchor = 3")[0];
        assert!(
            e.contains("22023") && e.contains("the server has no group 3"),
            "{e}"
        );
        // Nothing ended the session.
        assert_eq!(rows(&mut c, "select a from t"), ["b"]);
    }
}

/// A group that loses its leader goes on at another, for sessions of a node that has no data of it
/// too, and they still make databases.
#[test]
fn each_group_goes_on_when_its_leader_is_lost() {
    let groups = format!("{GROUPS}group 3 5\n");
    let mut nodes = Nodes::in_groups("groups-lose", 5, &groups);
    let mut c = nodes.client(5);
    ok(
        &mut c,
        "create database b with anchor = 2",
        "CREATE DATABASE",
    );
    ok(
        &mut c,
        "create database c with anchor = 3",
        "CREATE DATABASE",
    );
    let mut all = ["postgres", "b", "c"].map(|database| {
        let mut c = nodes.client_of(5, database);
        ok(&mut c, "set work_mem = '1MB'", "SET");
        ok(&mut c, "create table t (a int primary key)", "CREATE TABLE");
        c
    });
    drop(c);
    let mut made = 0;
    for group in [2, 1, 2, 1] {
        let leader = nodes.leader_of(group);
        nodes.stop(leader);
        for c in &mut all {
            // On its way before this node had heard of the loss: it may have run.
            let first = c.query("select 1");
            let unsure = first[0].contains("C 08007");
            assert!(unsure || first.contains(&"row 1".into()), "{first:?}");
            assert_eq!(rows(c, "show work_mem"), ["1MB"]);
            made += 1;
            let sql = format!("create database made{made}");
            ok(c, &sql, "CREATE DATABASE");
            ok(c, &format!("insert into t values ({made})"), "INSERT 0 1");
        }
        nodes.start(leader);
    }
    for c in &mut all {
        assert_eq!(rows(c, "select count(*) from t"), ["4"]);
    }
    // Had two of them one id, the second would have the table already.
    for i in 1..=made {
        let mut c = nodes.client_of(1 + i % 5, &format!("made{i}"));
        ok(&mut c, "create table one (a int)", "CREATE TABLE");
    }
}

/// Without the directory a database that is known goes on, and one that is to be made waits for a
/// while.
#[test]
fn no_database_is_made_while_nobody_has_the_directory() {
    let mut nodes = Nodes::in_groups("groups-none", 3, "group 1 1 2\ngroup 2 3\n");
    let mut c = nodes.client(3);
    ok(
        &mut c,
        "create database b with anchor = 2",
        "CREATE DATABASE",
    );
    ok(&mut c, "create database new", "CREATE DATABASE");
    let mut c = nodes.client_of(3, "b");
    nodes.stop(1);
    // The other voter, if it led, does so until its lease is over: what it was asked for in that time
    // would have an unknown outcome.
    while nodes.up[&2].0.serves().contains(&1) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // A client that asked before finds its way.
    assert_eq!(rows(&mut nodes.client_of(3, "b"), "select 1"), ["1"]);
    let create = |c: &mut Client| c.send(b'Q', b"create database x\0");
    create(&mut c);
    assert!(!c.answers(Duration::from_secs(5)));
    c.cancel();
    let e = c.until_ready();
    assert!(e[0].contains("57014") && e[1] == "ready I", "{e:?}");
    create(&mut c);
    let e = c.until_ready();
    assert!(e[0].contains("55000") && e[1] == "ready I", "{e:?}");
    // Nor is one found that nobody asked this node for: its client waits.
    let at = nodes.address(3);
    let new = std::thread::spawn(move || Client::login(&at, &[("database", "new")]));
    create(&mut c);
    std::thread::sleep(Duration::from_millis(200));
    nodes.start(1);
    assert_eq!(c.until_ready(), ["done CREATE DATABASE", "ready I"]);
    let new = new.join().unwrap();
    assert_eq!(rows(&mut new.unwrap(), "select 1"), ["1"]);
}

/// Made at the same time by sessions of other groups while the directory's leader is lost, databases
/// are apart, and none is said to be there already or not to be done when it may be.
#[test]
fn databases_made_at_once_are_apart() {
    let mut nodes = Nodes::in_groups("groups-once", 5, &format!("{GROUPS}group 3 5\n"));
    let mut c = nodes.client(5);
    ok(
        &mut c,
        "create database c with anchor = 3",
        "CREATE DATABASE",
    );
    let clients: Vec<_> = (0..4).map(|_| nodes.client_of(5, "c")).collect();
    let stop = AtomicBool::new(false);
    let work = |w: usize, mut c: Client| {
        let mut made = Vec::new();
        for i in 0.. {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let name = format!("d{w}x{i}");
            match &*c.query(&format!("create database {name}"))[0] {
                "done CREATE DATABASE" => made.push(name),
                // The lost one says so if it was certainly not done.
                e => assert!(e.contains("08007") || e.contains("40001"), "{e}"),
            }
        }
        made
    };
    let made: Vec<String> = std::thread::scope(|s| {
        let work = &work;
        let clients = clients.into_iter().enumerate();
        let workers: Vec<_> = clients.map(|(w, c)| s.spawn(move || work(w, c))).collect();
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(400));
            let leader = nodes.leader_of(1);
            nodes.stop(leader);
            nodes.leader_of(1);
            nodes.start(leader);
        }
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, Ordering::Relaxed);
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    assert!(made.len() > 40, "{}", made.len());
    for (i, name) in made.iter().enumerate() {
        let mut c = nodes.client_of(1 + i as u64 % 5, name);
        ok(&mut c, "create table one (a int)", "CREATE TABLE");
    }
}

/// A spread database takes writes where the clock's error is known, and is read everywhere.
#[test]
fn a_spread_database_is_written_only_where_clocks_are_known() {
    let mut nodes = Nodes::in_groups("groups-spread", 3, "group 1 1 2 3\ngroup 2 1 2 3\n");
    let mut c = nodes.client(2);
    ok(
        &mut c,
        "create database s with spread = true anchor = 2",
        "CREATE DATABASE",
    );
    ok(&mut c, "create database plain", "CREATE DATABASE");
    let mut s = nodes.client_of(1, "s");
    let e = &s.query("create table t (a int primary key)")[0];
    assert!(e.contains("58000") && e.contains("--clock-error"), "{e}");
    // The others need no such thing.
    let mut plain = nodes.client_of(1, "plain");
    ok(&mut plain, "create table t (a int)", "CREATE TABLE");
    let restart = |nodes: &mut Nodes, error: Option<Duration>| {
        nodes.clock_error = error;
        (1..=3).for_each(|n| nodes.stop(n));
        (1..=3).for_each(|n| nodes.start(n));
    };
    restart(&mut nodes, Some(Duration::from_millis(1)));
    let mut s = nodes.client_of(1, "s");
    ok(&mut s, "create table t (a int primary key)", "CREATE TABLE");
    for i in 0..20 {
        ok(&mut s, &format!("insert into t values ({i})"), "INSERT 0 1");
        // What was answered is seen from any node.
        let mut other = nodes.client_of(1 + i % 3, "s");
        let n = (i + 1).to_string();
        assert_eq!(rows(&mut other, "select count(*) from t"), [n]);
    }
    restart(&mut nodes, None);
    let mut s = nodes.client_of(3, "s");
    assert_eq!(rows(&mut s, "select count(*) from t"), ["20"]);
    let e = &s.query("delete from t")[0];
    assert!(e.contains("58000"), "{e}");
    let mut plain = nodes.client_of(3, "plain");
    ok(&mut plain, "insert into t values (1)", "INSERT 0 1");
}
