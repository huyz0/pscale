//! Databases that nobody uses are closed, at any moment and whatever is still on its way.

#[path = "../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "support/client.rs"]
#[allow(dead_code)]
mod client;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "../../store/tests/common/mod.rs"]
mod common;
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
use std::time::Duration;

use cluster::World;
use pscale_gateway::{Gateway, Settings};
use pscale_sim::Entropy;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};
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
        match rng.below(2) {
            0 => {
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
    let mut sweep = || {
        now += Duration::from_nanos(2);
        g.close_idle(now) + g.close_idle(now + Duration::from_nanos(1))
    };
    assert_eq!((sweep(), g.open_databases()), (2, 0));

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
            counts.closed += sweep();
        }
        tokio::task::yield_now().await;
        if rng.below(3) > 0 {
            w.step();
        }
    }
    drop(clients);
    // What they left on its way ends: a query would hold the only thread while it waits for that.
    w.run(Duration::from_millis(200));

    for (database, t) in &*log.borrow() {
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

/// AC-742: from as many seeds as `PSCALE_FUZZ_SEEDS` says, after `PSCALE_FUZZ_FIRST`.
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
}

/// AC-742: over threads, a sequence that clients take numbers from while its database is opened and closed.
#[test]
fn a_sequence_only_goes_up_however_often_its_database_is_closed() {
    let settings = Settings {
        close_idle: Duration::from_nanos(1),
        ..Settings::default()
    };
    let running = server::start(settings);
    let login = || client::Client::login(&running.addr, &[("database", "o")]).unwrap();
    let mut c = login();
    c.query("create sequence s; create table t (a int primary key, b serial)");
    drop(c);
    let take = |_| {
        let (mut last, mut all) = (0, Vec::new());
        for _ in 0..40 {
            let got = login().query("select nextval('s')");
            let n: i64 = got[1].strip_prefix("row ").unwrap().parse().unwrap();
            assert!(n > last, "{n} after {last}");
            (last, _) = (n, all.push(n));
            // Some of the time nobody is there.
            std::thread::sleep(Duration::from_millis(7));
        }
        all
    };
    let mut all: Vec<i64> = std::thread::scope(|s| {
        let clients: Vec<_> = (0..2).map(|i| s.spawn(move || take(i))).collect();
        clients
            .into_iter()
            .flat_map(|c| c.join().unwrap())
            .collect()
    });
    all.sort_unstable();
    assert!(all.is_sorted_by(|a, b| a < b), "given twice: {all:?}");
    // What was logged ahead is lost each time.
    assert!(all[79] > 200, "it was hardly ever closed: {}", all[79]);
}
