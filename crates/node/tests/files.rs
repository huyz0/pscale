//! A node whose rows are in an object store: what is no longer in memory is read from there, by
//! the next process too, and a node that cannot reach it says so rather than answer without.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::env::var;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use pscale_blob::{Faults, MemStore, Op, TokioTimer};
use pscale_node::{Close, Config, Error, Node, Objects, runtime};
use running::{Running, directory};
use tokio::runtime::Runtime;

const ROWS: usize = 3_000;

fn objects(url: &str) -> (MemStore, Objects) {
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let transport = Arc::new(store.clone());
    let url = url.into();
    (store, Objects { url, transport })
}

/// A node with a megabyte of memory for rows.
fn start(data: &Path, objects: Option<Objects>) -> Result<(Node, Runtime), Error> {
    let rt = runtime(Some(2)).unwrap();
    let config = Config {
        data: data.into(),
        listen: "127.0.0.1:0".into(),
        password: "secret".into(),
        direct: false,
        data_memory: 1 << 20,
        objects,
        cache: Close {
            memory: 8 << 20,
            disk: 256 << 20,
            unlocked: true,
        },
        ..Config::default()
    };
    let node = rt.block_on(Node::start(config))?;
    Ok((node, rt))
}

fn stop((node, rt): (Node, Runtime)) {
    drop(node);
    rt.shutdown_timeout(Duration::from_secs(5));
}

fn login(address: &str) -> Client {
    Client::login(address, &[("database", "postgres")]).unwrap()
}

/// Inserts `ROWS` rows of a kilobyte, going on when memory is full until files take them.
fn fill(c: &mut Client) {
    let done = c.query("create table t (id int primary key, n int, pad text)");
    assert_eq!(done.last().unwrap(), "ready I", "{done:?}");
    c.query("create unique index t_n on t (n)");
    let pad = "x".repeat(1_000);
    let deadline = Instant::now() + Duration::from_secs(60);
    for first in (0..ROWS).step_by(100) {
        let rows = (first..first + 100).map(|i| format!("({i}, {}, '{pad}')", i * 2));
        let sql = format!(
            "insert into t values {}",
            rows.collect::<Vec<_>>().join(", ")
        );
        loop {
            let answer = c.query(&sql);
            if answer[0] == "done INSERT 0 100" {
                break;
            }
            assert!(answer[0].contains("53200"), "{answer:?}");
            assert!(Instant::now() < deadline, "no file took the rows");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let done =
        c.query("update t set pad = 'new' where id % 100 = 7; delete from t where id >= 2900");
    assert_eq!(done, ["done UPDATE 30", "done DELETE 100", "ready I"]);
}

fn check(c: &mut Client) {
    let rows = |c: &mut Client, sql: &str| c.query(sql)[..].to_vec();
    let all = rows(c, "select count(*), sum(n), sum(length(pad)) from t");
    let n = ROWS - 100;
    let row = format!("row {n} | {} | {}", n * (n - 1), 1_000 * (n - 29) + 3 * 29);
    assert!(all.contains(&row), "{all:?} not {row}");
    let one = rows(c, "select id, pad from t where n = 214");
    assert!(one.contains(&"row 107 | new".into()), "{one:?}");
    let gone = rows(c, "select id from t where id = 2950");
    assert!(!gone.iter().any(|l| l.starts_with("row")), "{gone:?}");
    let taken = rows(c, "insert into t values (107, -1, '')");
    assert!(taken[0].contains("23505"), "{taken:?}");
}

#[test]
fn rows_past_memory_live_in_the_object_store() {
    let data = directory("files");
    let (store, at) = objects("s3://rows");
    let running = start(&data, Some(at.clone())).unwrap();
    let mut c = login(&running.0.address().to_string());
    fill(&mut c);
    check(&mut c);
    drop(c);
    stop(running);
    assert!(store.served(Op::Put) > 2, "{}", store.served(Op::Put));

    let running = start(&data, Some(at)).unwrap();
    let mut c = login(&running.0.address().to_string());
    check(&mut c);
    drop(c);
    stop(running);
    assert_eq!(store.served(Op::List), 0);

    // Its rows are in that store, and in no other.
    for wrong in [None, Some(objects("s3://other").1)] {
        let e = start(&data, wrong).err().unwrap().to_string();
        assert!(
            e.ends_with("has rows in s3://rows: it needs --store s3://rows"),
            "{e}"
        );
    }
    // One of that name without them is an error, not an empty table.
    let empty = objects("s3://rows").1;
    let e = start(&data, Some(empty)).err().unwrap().to_string();
    assert!(e.contains("an object they name is gone"), "{e}");
    // Nor does the log open if the directory forgot that there is a store.
    std::fs::remove_file(data.join("store")).unwrap();
    let e = start(&data, None).err().unwrap().to_string();
    assert!(
        e.contains("the log goes with files that were not given"),
        "{e}"
    );
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn a_store_that_cannot_be_written_is_not_settled_on() {
    let data = directory("typo");
    let (store, at) = objects("s3://typo");
    store.set_faults(Faults {
        server_error: 1.0,
        ..Faults::NONE
    });
    let e = start(&data, Some(at)).err().unwrap().to_string();
    assert!(e.starts_with("--store s3://typo: "), "{e}");
    let running = start(&data, Some(objects("s3://right").1)).unwrap();
    assert!(data.join("store").exists());
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn a_node_stops_though_the_object_store_hangs() {
    let data = directory("hangs");
    let (store, at) = objects("s3://rows");
    let (node, rt) = start(&data, Some(at)).unwrap();
    let mut c = login(&node.address().to_string());
    c.query("create table t (id int primary key, pad text)");
    let puts = store.served(Op::Put);
    store.set_faults(Faults {
        latency: Duration::from_secs(3600),
        ..Faults::NONE
    });
    let rows = (0..300).map(|i| format!("({i}, '{}')", "x".repeat(1_000)));
    let sql = format!(
        "insert into t values {}",
        rows.collect::<Vec<_>>().join(", ")
    );
    assert_eq!(c.query(&sql)[0], "done INSERT 0 300");
    let begun = Instant::now();
    while store.served(Op::Put) + store.served(Op::Get) == puts {
        assert!(begun.elapsed() < Duration::from_secs(30), "no fold begins");
        std::thread::sleep(Duration::from_millis(10));
    }
    let begun = Instant::now();
    drop(node);
    assert!(
        begun.elapsed() < Duration::from_secs(1),
        "{:?}",
        begun.elapsed()
    );
    rt.shutdown_background();
    std::fs::remove_dir_all(&data).unwrap();
}

/// What the binary says on standard error, as it ends without serving.
fn refused(data: &Path, options: &[&str]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pscale"))
        .args(options)
        .args(["--listen=127.0.0.1:0", "--buffered", "--data"])
        .arg(data)
        .env("PSCALE_PASSWORD", "secret")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut said).unwrap();
    // It serves, or its output ended with it.
    child.kill().unwrap();
    assert_eq!(said, "");
    let mut err = child.stderr.take().unwrap();
    err.read_to_string(&mut said).unwrap();
    assert!(!child.wait().unwrap().success());
    said
}

/// The binary over a real endpoint, killed: `PSCALE_NODE_STORE` names it, set by
/// `scripts/rustfs.sh` and `scripts/gcs.sh` with the variables that `--store` reads.
#[test]
fn the_binary_over_an_endpoint_survives_a_kill() {
    let Ok(url) = var("PSCALE_NODE_STORE") else {
        return;
    };
    // A bucket that is not there is refused, and forgotten.
    let data = directory("endpoint");
    let said = refused(&data, &["--store", &format!("{url}-typo")]);
    assert!(said.contains("-typo: "), "{said}");
    assert!(!data.join("store").exists());
    let store = format!("--store={url}");
    let options = [
        "--data-memory=1",
        "--cache-memory=16",
        "--unlocked-cache",
        &store,
    ];
    let server = Running::with(&data, &options);
    fill(&mut login(&server.address));
    drop(server);
    let server = Running::with(&data, &options);
    check(&mut login(&server.address));
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}
