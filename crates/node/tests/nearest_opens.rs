//! Many search indexes that are asked for at once, whose files are slow to come.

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

use pscale_blob::{Faults, MemStore, TokioTimer};
use pscale_node::Node;
use running::directory;
use searching::{ask, config, done, login, start, stop, until};
use tokio::runtime::Builder;

const TABLES: usize = 12;

/// Who opens an index holds a thread while it waits: more indexes than the runtime may have threads are
/// opened a few at a time, and logins, timers and the reads themselves go on.
#[test]
fn others_go_on_while_many_indexes_wait_for_their_files() {
    let data = directory("nearest-opens-many");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    for t in 0..TABLES {
        done(
            &mut c,
            &format!(
                "create table t{t} (id int primary key, v vector(2)); insert into t{t} select i, ('[' || i || ',0]')::vector from generate_series(1, 999) i; create index i{t} on t{t} using hnsw (v vector_l2_ops)"
            ),
        );
    }
    for t in 0..TABLES {
        until(&mut c, &format!("i{t}"), "ready");
    }
    drop(c);
    stop(running);

    let rt = Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_stack_size(16 << 20)
        .enable_all()
        .build()
        .unwrap();
    let mut settings = config(&data, Some(&store));
    settings.sql.search_wait = Duration::ZERO;
    let running = (rt.block_on(Node::start(settings)).unwrap(), rt);
    let mut c = login(&running);
    // Rows far away divide by zero, if they are looked at.
    let near = |t: usize| {
        format!("select id from t{t} where 1 / (id - 999) <= 0 order by v <-> '[7,0]' limit 3")
    };
    store.set_faults(Faults {
        latency: Duration::from_millis(300),
        ..Faults::NONE
    });
    for t in 0..TABLES {
        assert!(ask(&mut c, &near(t)).unwrap_err().contains("22012"));
    }
    for _ in 0..10 {
        let begun = Instant::now();
        assert_eq!(ask(&mut login(&running), "select 1").unwrap(), ["1"]);
        assert!(begun.elapsed() < Duration::from_secs(5));
    }
    let begun = Instant::now();
    for t in 0..TABLES {
        while ask(&mut c, &near(t)).is_err() {
            assert!(begun.elapsed() < Duration::from_secs(60), "{t}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
