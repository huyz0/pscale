//! Databases that nobody uses are closed, at any moment and whatever is still on its way.

#[path = "support/client.rs"]
mod client;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "support/server.rs"]
mod server;
#[path = "support/sessions.rs"]
#[allow(dead_code)]
mod sessions;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;
use std::io::Write;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cluster::World;
use pscale_gateway::{Gateway, Settings};
use pscale_sim::Entropy;
use pscale_store::Store;
use pscale_txn::Isolation;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};
use server::{cell, common};
use sessions::{Still, give, random};

const DATABASES: [&str; 2] = ["a", "b"];
const CLIENTS: usize = 4;

/// What clients were told of one database.
#[derive(Default)]
struct Told {
    /// Numbers of tables and rows whose commit was acknowledged, and all that were tried.
    tables: BTreeSet<u64>,
    rows: BTreeSet<u64>,
    tried: BTreeSet<u64>,
}

type Log = Rc<RefCell<BTreeMap<&'static str, Told>>>;

async fn login(g: &Gateway, database: &str) -> Connection<Gateway> {
    let startup = Startup {
        user: "ann".into(),
        database: database.into(),
        ..Startup::default()
    };
    let config = Config {
        max_message_bytes: 1 << 20,
        pid: 1,
        key: 1,
    };
    let c = Connection::<Gateway>::new(config, CancelFlag::new());
    let mut c = c.movable().authenticated(startup);
    c.begin(g, None).await.unwrap();
    c.greet(&mut Vec::new()).await.unwrap();
    c
}

/// The first column of what `sql` answers.
async fn ask(g: &Gateway, c: &mut Connection<Gateway>, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    c.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
    c.process(g, &mut CountingRandom(0), &mut out)
        .await
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace('\0', " ");
    let mut rows = Vec::new();
    for (tag, body) in messages(&out) {
        match tag {
            b'E' => panic!("{sql}: {}", text(body)),
            b'D' => rows.push(text(&body[6..])),
            _ => {}
        }
    }
    rows
}

/// A client that logs in, does a few things and leaves; it may be gone before.
async fn visit(g: Rc<Gateway>, log: Log, mut rng: Entropy, first: u64) {
    let database = DATABASES[rng.below(2) as usize];
    let mut c = login(&g, database).await;
    for n in first..first + 1 + rng.below(3) {
        let told = |f: &dyn Fn(&mut Told)| f(log.borrow_mut().entry(database).or_default());
        told(&|t| t.tried.extend([n]));
        match rng.below(3) {
            0 => {
                // Its ids are others' afterwards.
                let sql = format!(
                    "begin; create table t{n} (a int primary key, b serial, c int unique);
                     insert into t{n} (a, c) values (0, {n}), (-1, -1)"
                );
                ask(&g, &mut c, &sql).await;
                ask(&g, &mut c, "rollback").await;
                ROLLED_BACK.fetch_add(1, Ordering::Relaxed);
            }
            1 => {
                let sql = format!(
                    "create table t{n} (a int primary key, b serial, c int unique);
                     insert into t{n} (a, c) values ({n}, {n})"
                );
                ask(&g, &mut c, &sql).await;
                told(&|t| t.tables.extend([n]));
            }
            _ => {
                let sql = format!("insert into kept values ({n}), ({n})");
                ask(&g, &mut c, &sql).await;
                told(&|t| t.rows.extend([n]));
            }
        }
    }
}

static ROLLED_BACK: AtomicUsize = AtomicUsize::new(0);

/// What happened in a run, so that a test that tries nothing is seen.
#[derive(Debug, Default)]
struct Counts {
    closed: usize,
    gone: usize,
    told: usize,
}

async fn run(seed: u64, counts: &mut Counts) {
    let mut rng = Entropy::new(seed);
    let mut w = World::new(seed, 3, 1);
    w.start_all();
    give(&mut w, 1);
    let verifier = Verifier::from_password("p", b"0123456789abcdef", 16);
    let users = BTreeMap::from([("ann".to_string(), verifier)]);
    let settings = Settings {
        close_idle: Duration::from_nanos(1),
        ..Settings::default()
    };
    let g = Gateway::new(w.store(1, 1), Still, users, [7; 32], random, settings);
    let g = Rc::new(g);
    for database in DATABASES {
        w.until(g.databases().ensure_here(database)).await.unwrap();
        let mut c = w.until(login(&g, database)).await;
        let sql = "create table kept (a int)";
        w.until(ask(&g, &mut c, sql)).await;
    }
    let log = Log::default();
    let mut now = Duration::ZERO;
    // The first look finds it unused, the second closes it.
    let mut sweep = async || {
        now += Duration::from_nanos(2);
        g.close_idle(now).await + g.close_idle(now + Duration::from_nanos(1)).await
    };
    assert_eq!((sweep().await, g.open_databases()), (2, 0));

    let mut clients: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
    let mut next = 1;
    for _ in 0..300 {
        if clients.len() < CLIENTS && rng.below(4) == 0 {
            let one = visit(Rc::clone(&g), Rc::clone(&log), rng.fork(), next);
            clients.push(Box::pin(one));
            next += 3;
        }
        poll_fn(|cx| {
            clients.retain_mut(|c| c.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        if !clients.is_empty() && rng.below(12) == 0 {
            drop(clients.swap_remove(rng.below(clients.len() as u64) as usize));
            counts.gone += 1;
        }
        if rng.below(2) == 0 {
            counts.closed += sweep().await;
        }
        tokio::task::yield_now().await;
        if rng.below(3) > 0 {
            w.step();
        }
    }
    drop(clients);
    // What they left on its way ends: a query would hold the only thread while it waits for that.
    w.run(Duration::from_millis(200));

    let told = log.take();
    for (database, t) in &told {
        counts.told += t.tables.len() + t.rows.len();
        let mut c = w.until(login(&g, database)).await;
        let sql = "select tablename from pg_tables where schemaname = 'public'";
        let there = w.until(ask(&g, &mut c, sql)).await;
        let there: BTreeSet<u64> = there.iter().filter_map(|n| n[1..].parse().ok()).collect();
        assert!(
            t.tables.is_subset(&there) && there.is_subset(&t.tried),
            "{there:?}"
        );
        for n in there {
            // Tables of one id would show each other's rows.
            for sql in [
                format!("select a from t{n}"),
                format!("select a from t{n} where c = {n}"),
            ] {
                let rows = w.until(ask(&g, &mut c, &sql)).await;
                assert_eq!(rows, [n.to_string()], "{sql} in {database}");
            }
            let b = w
                .until(ask(&g, &mut c, &format!("select b from t{n}")))
                .await;
            assert_eq!(b, ["1"]);
        }
        let kept = w.until(ask(&g, &mut c, "select a from kept")).await;
        let mut times = BTreeMap::<u64, usize>::new();
        for n in &kept {
            *times.entry(n.parse().unwrap()).or_default() += 1;
        }
        assert!(
            times.values().all(|n| *n == 2),
            "a row id was given twice: {times:?}"
        );
        let rows: BTreeSet<u64> = times.into_keys().collect();
        assert!(
            t.rows.is_subset(&rows) && rows.is_subset(&t.tried),
            "{rows:?}"
        );
    }
}

/// Says the seed of a run that fails.
struct Seed(u64);

impl Drop for Seed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = writeln!(std::io::stderr(), "PSCALE_FUZZ_FIRST={}", self.0);
        }
    }
}

/// AC-742, AC-803: from as many seeds as `PSCALE_FUZZ_SEEDS` says, after `PSCALE_FUZZ_FIRST`.
#[test]
fn nothing_is_given_twice_or_lost_however_databases_are_closed() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let first = number("PSCALE_FUZZ_FIRST").unwrap_or(0);
    let seeds = number("PSCALE_FUZZ_SEEDS").unwrap_or(30);
    let mut counts = Counts::default();
    for seed in first..first + seeds {
        let _said = Seed(seed);
        common::run(run(seed, &mut counts));
    }
    let Counts { closed, gone, told } = counts;
    let least = seeds as usize * 5;
    assert!(closed > least && gone > least && told > least, "{counts:?}");
    assert!(ROLLED_BACK.load(Ordering::Relaxed) > least);
}

/// AC-749: over threads, clients take numbers from a sequence while its database is opened and closed: all that it has, in turn.
#[test]
fn a_sequence_loses_no_number_when_its_database_is_closed() {
    let settings = Settings {
        close_idle: Duration::from_nanos(1),
        ..Settings::default()
    };
    let running = server::start(settings);
    let login = || client::Client::login(&running.addr, &[("database", "o")]).unwrap();
    login().query("create sequence s maxvalue 80");
    let take = || {
        let mut all = Vec::<i64>::new();
        for _ in 0..40 {
            let got = login().query("select nextval('s')");
            all.push(got[1].strip_prefix("row ").expect(&got[1]).parse().unwrap());
            // Some of the time nobody is there.
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(all.is_sorted_by(|a, b| a < b), "{all:?}");
        all
    };
    let mut all: Vec<i64> = std::thread::scope(|s| {
        let clients = [s.spawn(take), s.spawn(take)];
        clients
            .into_iter()
            .flat_map(|c| c.join().unwrap())
            .collect()
    });
    all.sort_unstable();
    assert_eq!(all, (1..=80).collect::<Vec<_>>());
    let closed = running.closed.load(std::sync::atomic::Ordering::Relaxed);
    assert!(closed > 10, "it was hardly ever closed: {closed}");
    let last = login().query("select last_value, is_called from s");
    assert_eq!(last[1], "row 80 | t");
}

/// Runs `f` where a session may wait for the disk.
fn over_threads(f: impl Future<Output = ()>) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(f);
}

fn gateway(disk: &common::Disk, settings: Settings) -> (Store, Gateway) {
    let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
    let users = BTreeMap::from([("ann".to_string(), verifier)]);
    let store = common::open(disk);
    let g = Gateway::new(store.clone(), Still, users, [7; 32], random, settings);
    (store, g)
}

/// Databases that each have a number of a sequence in memory which nobody was given.
async fn with_numbers(g: &Gateway, databases: usize) {
    for d in 0..databases {
        let name = format!("d{d}");
        g.databases().ensure_here(&name).await.unwrap();
        let mut c = login(g, &name).await;
        ask(g, &mut c, "create sequence s").await;
        assert_eq!(ask(g, &mut c, "select nextval('s')").await, ["1"]);
    }
}

const AFTER: Duration = Duration::from_secs(60);

/// AC-740 and AC-749: the numbers of however many go back in the sweep that closes them.
#[test]
fn one_sweep_gives_back_all_numbers_and_closes() {
    over_threads(async {
        let (_store, g) = gateway(&common::Disk::default(), Settings::default());
        with_numbers(&g, 70).await;
        assert_eq!(g.close_idle(Duration::ZERO).await, 0);
        assert_eq!((g.close_idle(AFTER).await, g.open_databases()), (70, 0));
        let mut c = login(&g, "d69").await;
        assert_eq!(ask(&g, &mut c, "select nextval('s')").await, ["2"]);
    });
}

/// AC-749: a node that can write no more keeps no database for its numbers.
#[test]
fn a_database_is_closed_where_nothing_can_be_written() {
    over_threads(async {
        let disk = common::Disk::default();
        let (store, g) = gateway(&disk, Settings::default());
        with_numbers(&g, 1).await;
        disk.0.lock().unwrap().dies_after = Some(0);
        let txn = common::begin(&store, Isolation::ReadCommitted);
        txn.write(&common::key("a"), Some(b"1")).unwrap();
        assert!(txn.commit().await.is_err());
        assert_eq!(g.close_idle(Duration::ZERO).await, 0);
        assert_eq!((g.close_idle(AFTER).await, g.open_databases()), (1, 0));
    });
}

/// AC-740.
#[test]
fn with_no_time_told_no_database_is_closed() {
    over_threads(async {
        let settings = Settings {
            close_idle: Duration::ZERO,
            ..Settings::default()
        };
        let (_store, g) = gateway(&common::Disk::default(), settings);
        with_numbers(&g, 1).await;
        assert_eq!(g.close_idle(AFTER).await, 0);
        assert_eq!((g.close_idle(AFTER * 9).await, g.open_databases()), (0, 1));
    });
}

/// AC-800 and AC-802, of a node: its databases have one copy of what is equal, which goes with the last of them.
#[test]
fn databases_have_one_copy_of_a_schema_until_they_are_closed() {
    over_threads(async {
        let (_store, g) = gateway(&common::Disk::default(), Settings::default());
        for d in ["a", "b", "c"] {
            g.databases().ensure_here(d).await.unwrap();
            let mut c = login(&g, d).await;
            let sql = "create table t (a int primary key); create table u (a int)";
            ask(&g, &mut c, sql).await;
            assert_eq!(ask(&g, &mut c, "select count(*) from t, u").await, ["0"]);
        }
        g.definitions().sweep();
        assert_eq!(g.definitions().len(), (2, 1));
        g.close_idle(Duration::ZERO).await;
        assert_eq!(g.close_idle(AFTER).await, 3);
        assert!(g.definitions().is_empty());
    });
}

/// AC-803: a table made after a migration that failed has the ids that the failed one had, and nothing else of it.
#[test]
fn ids_come_back_with_nothing_of_what_had_them() {
    over_threads(async {
        let (_store, g) = gateway(&common::Disk::default(), Settings::default());
        g.databases().ensure_here("a").await.unwrap();
        let mut c = login(&g, "a").await;
        let ids = "select 't'::regclass::oid, 't_b_seq'::regclass::oid, 't_pkey'::regclass::oid";
        let make = "create table t (a int primary key, b serial)";
        let sql = format!("begin; {make}; insert into t values (1), (2)");
        ask(&g, &mut c, &sql).await;
        let first = ask(&g, &mut c, ids).await;
        let taken = ask(&g, &mut c, "select currval('t_b_seq'), lastval()").await;
        assert_eq!(taken.len(), 1);
        ask(&g, &mut c, "rollback").await;
        ask(&g, &mut c, make).await;
        assert_eq!(ask(&g, &mut c, ids).await, first);
        assert!(ask(&g, &mut c, "select * from t").await.is_empty());
        // As Postgres does: this session took no number of the new one.
        for sql in ["select currval('t_b_seq')", "select lastval()"] {
            let mut out = Vec::new();
            c.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
            let done = c.process(&g, &mut CountingRandom(0), &mut out).await;
            done.unwrap();
            let refused = messages(&out).into_iter().any(|(tag, _)| tag == b'E');
            assert!(refused, "{sql}");
        }
        ask(&g, &mut c, "insert into t values (1)").await;
        assert_eq!(ask(&g, &mut c, "select b from t").await, ["1"]);
        // As soon as the last transaction that made something is over, though its session still reads what it left.
        let mut other = login(&g, "a").await;
        ask(
            &g,
            &mut other,
            "begin; create table made (x int); select * from made; commit",
        )
        .await;
        let next = "select 'n'::regclass::oid";
        let mut had = Vec::new();
        for end in ["rollback", "commit"] {
            ask(&g, &mut c, "begin; create table n (a int)").await;
            had.push(ask(&g, &mut c, next).await);
            ask(&g, &mut c, end).await;
        }
        assert_eq!(had[0], had[1]);
        // A sequence that was there keeps its last number.
        ask(&g, &mut c, "begin; alter sequence t_b_seq restart 9").await;
        assert_eq!(ask(&g, &mut c, "select nextval('t_b_seq')").await, ["9"]);
        ask(&g, &mut c, "rollback").await;
        assert_eq!(ask(&g, &mut c, "select currval('t_b_seq')").await, ["9"]);
    });
}
