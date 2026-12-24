//! A node with files whose search indexes tests wait for.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pscale_blob::MemStore;
use pscale_node::{Close, Config, Node, Objects, runtime};
use tokio::runtime::Runtime;

use crate::client::Client;

pub fn start(data: &Path, store: Option<&MemStore>) -> (Node, Runtime) {
    start_with(data, store, 16 << 20)
}

/// With so much memory for rows: a quarter of it is written to files at a time.
pub fn start_with(data: &Path, store: Option<&MemStore>, memory: usize) -> (Node, Runtime) {
    start_cached(data, store, memory, 64 << 20)
}

/// With so much for blocks of files, half as much for search indexes.
pub fn start_cached(
    data: &Path,
    store: Option<&MemStore>,
    memory: usize,
    cache: usize,
) -> (Node, Runtime) {
    let rt = runtime(Some(2)).unwrap();
    let config = Config {
        data: data.into(),
        listen: "127.0.0.1:0".into(),
        password: "secret".into(),
        direct: false,
        data_memory: memory,
        objects: store.map(|s| Objects {
            url: "s3://rows".into(),
            transport: Arc::new(s.clone()),
        }),
        cache: Close {
            memory: cache,
            disk: 0,
            unlocked: true,
        },
        ..Config::default()
    };
    let node = rt.block_on(Node::start(config)).unwrap();
    (node, rt)
}

pub fn stop((node, rt): (Node, Runtime)) {
    drop(node);
    rt.shutdown_timeout(Duration::from_secs(5));
}

pub fn login(of: &(Node, Runtime)) -> Client {
    Client::login(&of.0.address().to_string(), &[("database", "postgres")]).unwrap()
}

pub fn status(c: &mut Client, index: &str) -> String {
    let sql = format!("select pscale_index_status('{index}')");
    let answer = c.query(&sql);
    let of = answer.iter().find(|l| !l.starts_with("columns"));
    of.unwrap().trim_start_matches("row ").to_string()
}

/// Waits until `index` is `wanted`.
pub fn until(c: &mut Client, index: &str, wanted: &str) {
    let begun = Instant::now();
    loop {
        let now = status(c, index);
        if now == wanted {
            return;
        }
        assert!(now == "building" || now == "behind", "{index}: {now}");
        assert!(begun.elapsed() < Duration::from_secs(60), "{index}: {now}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn done(c: &mut Client, sql: &str) {
    let answer = c.query(sql);
    assert!(
        answer
            .iter()
            .all(|l| l.starts_with("done") || l.starts_with("ready")),
        "{sql}: {answer:?}"
    );
}

/// The rows of `sql`, or its error.
pub fn ask(c: &mut Client, sql: &str) -> Result<Vec<String>, String> {
    let answer = c.query(sql);
    if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
        return Err(e.clone());
    }
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    Ok(rows.map(str::to_string).collect())
}
