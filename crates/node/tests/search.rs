//! Vector indexes on a running node: built after the commit that defines them, there in the next
//! process too, dropped with their tables, and free while nobody uses their database.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use pscale_blob::{MemStore, Op, TokioTimer};
use pscale_node::{Close, Config, Node, Objects, runtime};
use running::directory;
use tokio::runtime::Runtime;

fn start(data: &Path, store: Option<&MemStore>) -> (Node, Runtime) {
    let rt = runtime(Some(2)).unwrap();
    let config = Config {
        data: data.into(),
        listen: "127.0.0.1:0".into(),
        password: "secret".into(),
        direct: false,
        data_memory: 16 << 20,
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
    };
    let node = rt.block_on(Node::start(config)).unwrap();
    (node, rt)
}

fn stop((node, rt): (Node, Runtime)) {
    drop(node);
    rt.shutdown_timeout(Duration::from_secs(5));
}

fn login(of: &(Node, Runtime)) -> Client {
    Client::login(&of.0.address().to_string(), &[("database", "postgres")]).unwrap()
}

fn status(c: &mut Client, index: &str) -> String {
    let sql = format!("select pscale_index_status('{index}')");
    let answer = c.query(&sql);
    let of = answer.iter().find(|l| !l.starts_with("columns"));
    of.unwrap().trim_start_matches("row ").to_string()
}

/// Waits until `index` is `wanted`.
fn until(c: &mut Client, index: &str, wanted: &str) {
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

fn done(c: &mut Client, sql: &str) {
    let answer = c.query(sql);
    assert!(
        answer
            .iter()
            .all(|l| l.starts_with("done") || l.starts_with("ready")),
        "{sql}: {answer:?}"
    );
}

#[test]
fn indexes_are_built_after_the_commit_and_go_with_their_tables() {
    let data = directory("search");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, word text, v vector(3), n int unique)",
    );
    let rows: Vec<_> = (0..500)
        .map(|i| format!("({i}, 'w{i}', '[{i}, 1, 0]', {i})"))
        .collect();
    done(&mut c, &format!("insert into t values {}", rows.join(", ")));
    done(
        &mut c,
        "insert into t values (900, null, null, null), (901, null, '[0,0,0]', null)",
    );
    for (name, class) in [
        ("l2", "vector_l2_ops"),
        ("ip", "vector_ip_ops"),
        ("cos", "vector_cosine_ops"),
    ] {
        done(
            &mut c,
            &format!("create index {name} on t using hnsw (v {class})"),
        );
        until(&mut c, name, "ready");
    }
    // Several in one transaction, and one that is undone.
    done(
        &mut c,
        "begin; create table u (v vector(2)); create index a on u using ivfflat (v vector_l2_ops); drop index l2; commit",
    );
    until(&mut c, "a", "ready");
    done(
        &mut c,
        "begin; create index b on u using ivfflat (v vector_l2_ops); drop index a; rollback",
    );
    assert_eq!(status(&mut c, "a"), "ready");
    for gone in ["b", "l2", "none.a"] {
        assert!(
            status(&mut c, gone).contains("42P01"),
            "{}",
            status(&mut c, gone)
        );
    }
    assert_eq!(status(&mut c, "public.a"), "ready");
    assert_eq!(status(&mut c, "t_pkey"), "ready");
    assert_eq!(status(&mut c, "t_n_key"), "ready");
    assert!(status(&mut c, "t").contains("42809"));
    done(&mut c, "drop table u");
    assert!(status(&mut c, "a").contains("42P01"));
    drop(c);
    stop(running);

    let running = start(&data, Some(&store));
    let mut c = login(&running);
    until(&mut c, "ip", "ready");
    until(&mut c, "cos", "ready");
    assert!(status(&mut c, "l2").contains("42P01"));
    // Nobody asks for anything: the store hears of nothing.
    let served = || [Op::Get, Op::Put, Op::Delete, Op::List].map(|op| store.served(op));
    let begun = Instant::now();
    let mut last = (served(), Instant::now());
    while last.1.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(50));
        if served() != last.0 {
            last = (served(), Instant::now());
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "{:?}", last.0);
    }
    drop(c);
    stop(running);
    assert_eq!(store.served(Op::List), 0);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Without an object store there is nowhere to keep one: it is defined, and says so.
#[test]
fn a_node_without_files_has_no_search_indexes() {
    let data = directory("search-memory");
    let running = start(&data, None);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (v vector(2)); create index i on t using ivfflat (v)",
    );
    assert_eq!(status(&mut c, "i"), "unavailable");
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
