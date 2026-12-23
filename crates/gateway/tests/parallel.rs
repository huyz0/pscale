//! Queries that other threads help with answer as those that run alone: over rows in memory and
//! in files, in transactions, by portals read in pieces, cancelled and failing.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::thread;
use std::time::Duration;

use client::Client;
use pscale_exec::ops::{Crew, Help, Helpers, Pool};
use pscale_gateway::Settings;
use server::Running;

/// Counts the jobs that come to an end, and keeps the most helpers that one asked for.
struct Counted(Arc<Pool>, AtomicUsize, AtomicUsize);

impl Crew for Counted {
    fn idle(&self) -> usize {
        self.0.idle()
    }

    fn call(&self, work: &Arc<dyn Help>, most: usize) {
        self.2.fetch_max(most, SeqCst);
        self.0.call(work, most);
    }

    fn dismiss(&self, work: &Arc<dyn Help>) {
        self.1.fetch_add(1, SeqCst);
        self.0.dismiss(work);
    }

    fn sleep(&self, wait: &mut dyn FnMut()) {
        self.0.sleep(wait);
    }
}

/// Helpers for one server.
struct Crewed {
    crew: Arc<Counted>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Crewed {
    fn new() -> Crewed {
        let pool = Arc::new(Pool::new(4, |wait| pscale_store::blocking(wait)));
        let threads = (0..3).map(|_| {
            let pool = Arc::clone(&pool);
            let rt = tokio::runtime::Handle::try_current().ok();
            assert!(rt.is_none(), "a thread of its own");
            let run = move || {
                let rt = tokio::runtime::Builder::new_multi_thread();
                let rt = { rt }.worker_threads(1).enable_all().build().unwrap();
                let _in = rt.enter();
                pool.run();
            };
            let b = thread::Builder::new().stack_size(64 << 20);
            b.spawn(run).unwrap()
        });
        let threads = threads.collect();
        let crew = Arc::new(Counted(pool, AtomicUsize::new(0), AtomicUsize::new(0)));
        Crewed { crew, threads }
    }

    fn settings(&self) -> Settings {
        Settings {
            helpers: Some(Helpers::new(Arc::clone(&self.crew) as _, 3)),
            ..Settings::default()
        }
    }

    /// Jobs since the last look.
    fn jobs(&self) -> usize {
        self.crew.1.swap(0, SeqCst)
    }
}

impl Drop for Crewed {
    fn drop(&mut self) {
        self.crew.0.close();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

const ROWS: usize = 120_000;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn fill(c: &mut Client) {
    c.query("create table t (a int primary key, b int, c text, d numeric)");
    c.query("create index t_b on t (b)");
    for from in (0..ROWS).step_by(10_000) {
        let rows = (from..from + 10_000).map(|i| {
            let at = i * 7_919 % ROWS;
            format!(
                "({at}, {}, 'c{}', {}.{})",
                at % 1_000,
                at % 7,
                at % 97,
                at % 10
            )
        });
        let rows: Vec<String> = rows.collect();
        let done = c.query(&format!("insert into t values {}", rows.join(",")));
        assert!(done[0].starts_with("done INSERT"), "{done:?}");
    }
    c.query("create table s (k int primary key, v text)");
    c.query("insert into s values (1, 'one'), (2, 'two'), (500, 'more')");
}

const QUERIES: &[&str] = &[
    "select count(*), sum(b), min(a), max(c), avg(d) from t",
    "select b, count(*), sum(d) from t where c <> 'c3' group by b",
    "select a, b, c from t where b = 77",
    "select a from t where a > 5000 and b < 3",
    "select s.v, count(*) from t join s on t.b = s.k group by s.v",
    "select s.v, count(*) from t join s on t.b + 0 = s.k group by s.v",
    "select t.a, s.v from t left join s on t.b = s.k where t.b < 4",
    "select count(*) from t where b between 10 and 900",
    "select a, d from t order by d desc, a limit 20",
    "select sum(1.5::float8 * b) from t",
    "select count(*) from t where a % 11 = (select min(k) from s)",
];

/// Each query by a session with helpers and by one without; at least `most` are helped with.
fn compare(s: &Running, crewed: &Crewed, most: usize) {
    let (mut with, mut without) = (login(s), login(s));
    without.query("set max_parallel_workers_per_gather = 0");
    crewed.jobs();
    let mut helped = 0;
    for sql in QUERIES {
        let alone = without.query(sql);
        assert_eq!(crewed.jobs(), 0, "{sql}");
        assert!(
            alone.last().unwrap() == "ready I" && alone.len() > 2,
            "{alone:?}"
        );
        assert!(with.query(sql) == alone, "{sql}");
        helped += usize::from(crewed.jobs() > 0);
    }
    assert!(helped >= most, "{helped} queries of {}", QUERIES.len());
}

#[test]
fn helpers_change_no_answer() {
    let crewed = Crewed::new();
    let server = server::start(crewed.settings());
    let mut c = login(&server);
    fill(&mut c);
    // All but the three that read few rows.
    compare(&server, &crewed, 8);

    // A transaction sees its own rows, and only those of before beside them.
    c.query("begin isolation level repeatable read");
    c.query("update t set b = 5000 where a < 100");
    let mut other = login(&server);
    other.query("delete from t where a = 50000");
    crewed.jobs();
    let got = c.query("select count(*), sum(case when b = 5000 then 1 else 0 end) from t");
    assert_eq!(got[1], format!("row {ROWS} | 100"));
    assert!(crewed.jobs() > 0);
    c.query("rollback");
    // What a serializable one reads is recorded, by itself.
    c.query("begin isolation level serializable");
    let got = c.query("select count(*) from t");
    assert_eq!((&got[1], crewed.jobs()), (&format!("row {}", ROWS - 1), 0));
    c.query("commit");
}

#[test]
fn helpers_read_files_as_one_thread_does() {
    let crewed = Crewed::new();
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 1 << 20;
    let server = server::start_on(server::over_files(store), crewed.settings());
    fill(&mut login(&server));
    // One that starts while files are written out or merged may find too little to share: under
    // newer files a scan is cut into fewer parts, or none.
    compare(&server, &crewed, 5);
}

#[test]
fn a_query_with_helpers_ends_when_it_is_told() {
    let crewed = Crewed::new();
    let server = server::start(crewed.settings());
    let mut c = login(&server);
    fill(&mut c);
    crewed.jobs();
    // An error far into the table, after the rows before it.
    let e = c.query("select 1 / (a - 100000) from t");
    let rows = e.iter().filter(|l| l.starts_with("row")).count();
    assert!(rows <= 100_000 && e[rows + 1].contains("C 22012"), "{rows}");
    assert_eq!(e.last().unwrap(), "ready I");
    assert!(crewed.jobs() > 0);
    // A cancel while all are at it.
    let slow = "select count(*) from t x, t y where x.a + y.a < 0";
    c.send(b'Q', format!("{slow}\0").as_bytes());
    thread::sleep(Duration::from_millis(300));
    c.cancel();
    let e = c.until_ready();
    assert!(e[1].contains("C 57014"), "{e:?}");
    // A portal that is read in part, left alone, and closed.
    c.query("begin");
    c.query("declare p cursor for select a from t");
    c.query("rollback");
    c.query("begin");
    c.query("select a from t limit 60000");
    assert_eq!(c.query("commit"), ["done COMMIT", "ready I"]);
    // One that leaves in the middle of its answer.
    c.send(b'Q', b"select x.c from t x, s y\0");
    c.message();
    drop(c);
    let mut c = login(&server);
    let got = c.query("select count(*) from t");
    assert_eq!(got[1], format!("row {ROWS}"));
}

#[test]
fn the_setting_bounds_the_helpers() {
    let crewed = Crewed::new();
    let server = server::start(crewed.settings());
    let mut c = login(&server);
    fill(&mut c);
    let show = "show max_parallel_workers_per_gather";
    assert_eq!(c.query(show)[1], "row 1024");
    // The server has three; a session may allow fewer, and none.
    for (most, asked) in [(1024, 3), (2, 2), (1, 1), (0, 0)] {
        c.query(&format!("set max_parallel_workers_per_gather = {most}"));
        assert_eq!(c.query(show)[1], format!("row {most}"));
        crewed.crew.2.store(0, SeqCst);
        c.query("select count(*), sum(b) from t");
        assert_eq!(crewed.crew.2.load(SeqCst), asked, "{most}");
    }
}
