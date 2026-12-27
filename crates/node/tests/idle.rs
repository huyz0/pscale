//! A running node closes the databases that nobody uses.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use pscale_blob::{MemStore, Op, TokioTimer};
use pscale_node::Node;
use running::directory;
use searching::{ask, config, done, start_as, stop};

fn until(node: &Node, open: usize) {
    let begun = Instant::now();
    while node.open_databases() != open {
        assert!(begun.elapsed() < Duration::from_secs(30), "it stays open");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// AC-745: by itself, without a request, and the next session finds everything there.
#[test]
fn a_node_closes_a_database_that_nobody_uses() {
    let data = directory("idle");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let mut config = config(&data, Some(&store));
    config.sql.close_idle = Duration::from_millis(300);
    let running = start_as(config);
    let node = &running.0;
    let login = |d| Client::login(&node.address().to_string(), &[("database", d)]).unwrap();
    let mut c = login("postgres");
    done(&mut c, "create database other");
    done(&mut c, "create table t (a int primary key, b serial)");
    done(&mut c, "insert into t values (1), (2)");
    done(&mut login("other"), "create table u (a int)");
    // The first is in use.
    until(node, 1);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(node.open_databases(), 1);
    drop(c);
    until(node, 0);

    let served = || [Op::Get, Op::Put, Op::Delete, Op::List].map(|op| store.served(op));
    let before = served();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(served(), before);
    let mut c = login("postgres");
    done(&mut c, "insert into t values (3)");
    done(&mut c, "create table v (a int)");
    assert_eq!(
        ask(&mut c, "select a from t order by a").unwrap(),
        ["1", "2", "3"]
    );
    assert_eq!(ask(&mut c, "select count(*) from v").unwrap(), ["0"]);
    assert_eq!(
        ask(&mut login("other"), "select count(*) from u").unwrap(),
        ["0"]
    );
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-740: with 0 it never does.
#[test]
fn a_node_that_is_told_so_closes_none() {
    let data = directory("idle-never");
    let mut config = config(&data, None);
    config.sql.close_idle = Duration::ZERO;
    let running = start_as(config);
    drop(searching::login(&running));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(running.0.open_databases(), 1);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
