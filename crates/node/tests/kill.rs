//! The binary, killed while clients write: after a restart every acknowledged transaction is
//! there whole, and no other in part.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
mod running;

use std::collections::BTreeSet;
use std::time::Duration;

use client::Client;
use running::{Running, directory};

fn login(server: &Running) -> Client {
    Client::login(&server.address, &[("database", "postgres")]).unwrap()
}

fn numbers(answer: &[String]) -> Vec<u32> {
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    rows.map(|r| r.parse().unwrap()).collect()
}

/// Writes transactions of three rows in two tables until the server is gone; returns those
/// acknowledged. Every third is one statement, the others are blocks.
fn write(mut c: Client, first: u32) -> BTreeSet<u32> {
    let mut acknowledged = BTreeSet::new();
    for i in (first..).step_by(10) {
        let sql = format!(
            "begin; insert into a values ({i}, 1), ({i}, 2); insert into b values ({i}); commit"
        );
        let one = format!("insert into a values ({i}, 1), ({i}, 2), ({i}, 3)");
        let whole = i / 10 % 3 == 0;
        let answer = c.query(if whole { &one } else { &sql });
        if answer.last().is_none_or(|l| l != "ready I") {
            return acknowledged;
        }
        let done = if whole {
            "done INSERT 0 3"
        } else {
            "done COMMIT"
        };
        assert!(answer.iter().any(|l| l == done), "{answer:?}");
        acknowledged.insert(i);
    }
    acknowledged
}

#[test]
fn what_was_acknowledged_outlives_a_kill() {
    let data = directory("kill");
    let mut acknowledged = BTreeSet::new();
    let mut server = Running::start(&data);
    let mut c = login(&server);
    c.query("create table a (i int, part int, primary key (i, part))");
    c.query("create table b (i int primary key)");
    c.query("create index a_part on a (part)");
    for round in 0..4u32 {
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let c = login(&server);
                std::thread::spawn(move || write(c, round * 1_000_000 + w))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(150 + 70 * u64::from(round)));
        drop(server);
        for w in writers {
            acknowledged.extend(w.join().unwrap());
        }
        server = Running::start(&data);
        let mut c = login(&server);
        let a = numbers(&c.query("select i from a"));
        let there: BTreeSet<u32> = a.iter().copied().collect();
        let lost: Vec<&u32> = acknowledged.difference(&there).collect();
        assert!(lost.is_empty(), "round {round}: lost {lost:?}");
        let b: BTreeSet<u32> = numbers(&c.query("select i from b")).into_iter().collect();
        for i in &there {
            let whole = i / 10 % 3 == 0;
            let parts = a.iter().filter(|x| *x == i).count();
            assert_eq!(
                (parts, b.contains(i)),
                (if whole { 3 } else { 2 }, !whole),
                "{i}"
            );
        }
        assert!(b.is_subset(&there));
        // What came back is indexed too.
        let by_index = numbers(&c.query("select i from a where part = 2"));
        assert_eq!(by_index.len(), there.len());
    }
    assert!(
        acknowledged.len() > 100,
        "only {} written",
        acknowledged.len()
    );
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A second server on the directory would write its log over the first one's.
#[test]
fn a_directory_has_one_server() {
    let data = directory("two");
    let first = Running::start(&data);
    let mut c = login(&first);
    c.query("create table t (a int primary key)");
    c.query("insert into t values (1)");
    let second = std::process::Command::new(env!("CARGO_BIN_EXE_pscale"))
        .args(["--listen=127.0.0.1:0", "--buffered", "--data"])
        .arg(&data)
        .env("PSCALE_PASSWORD", "secret")
        .output()
        .unwrap();
    assert!(!second.status.success());
    let said = String::from_utf8(second.stderr).unwrap();
    assert!(said.contains("is in use by another process"), "{said}");
    assert_eq!(c.query("insert into t values (2)")[0], "done INSERT 0 1");
    drop(first);
    let again = Running::start(&data);
    let rows = numbers(&login(&again).query("select a from t order by a"));
    assert_eq!(rows, [1, 2]);
    drop(again);
    std::fs::remove_dir_all(&data).unwrap();
}
