//! A node with files whose search indexes tests wait for.

use std::fs::File;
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
    start_as(Config {
        data_memory: memory,
        ..config(data, store)
    })
}

/// Its statements wait for indexes as long as it takes.
pub fn config(data: &Path, store: Option<&MemStore>) -> Config {
    let sql = pscale_gateway::Settings {
        search_wait: Duration::from_secs(60),
        ..pscale_gateway::Settings::default()
    };
    Config {
        sql,
        data: data.into(),
        listen: "127.0.0.1:0".into(),
        password: "secret".into(),
        direct: false,
        objects: store.map(|s| Objects {
            url: "s3://rows".into(),
            transport: Arc::new(s.clone()),
        }),
        cache: Close {
            memory: 64 << 20,
            disk: 0,
            unlocked: true,
        },
        ..Config::default()
    }
}

/// Waits until nobody has `dir`: a node that stopped may still end a merge. False if somebody has it after a
/// minute.
pub fn left(dir: &Path) -> bool {
    let begun = Instant::now();
    let held = || File::open(dir).is_ok_and(|d| d.try_lock().is_err());
    while held() && begun.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    !held()
}

pub fn start_as(config: Config) -> (Node, Runtime) {
    assert!(left(&config.data), "the node before is still there");
    let rt = runtime(Some(2)).unwrap();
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

/// Sessions that take what one database may have of the memory for all queries, but for less than 64 KB.
pub fn crowd(running: &(Node, Runtime)) -> Vec<Client> {
    let mut others = Vec::new();
    let mut rows = 4096;
    while rows >= 64 {
        let mut other = login(running);
        done(&mut other, "begin");
        let sorted = format!(
            "declare k cursor for select repeat('x', 1000) || i from generate_series(1, {rows}) i order by 1"
        );
        done(&mut other, &sorted);
        match ask(&mut other, "fetch 1 from k") {
            Ok(_) => others.push(other),
            Err(e) => {
                assert!(e.contains("53200"), "{e}");
                rows /= 2;
            }
        }
    }
    others
}
