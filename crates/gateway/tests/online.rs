//! `CREATE INDEX CONCURRENTLY` while others write the table.

#[path = "support/client.rs"]
mod client;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "support/server.rs"]
mod server;
#[path = "support/sessions.rs"]
#[allow(dead_code)]
mod sessions;

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::io::Write;
use std::ops::Bound;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pscale_gateway::{Gateway, Settings};
use pscale_sim::Entropy;
use pscale_store::{Chunk, Limits, Store};
use pscale_txn::{BeginOptions, Isolation};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};
use server::{cell, common};
use sessions::{Still, random};

/// More rows than two batches of the builder have.
const ROWS: u64 = 2_300;
/// Every so many of them is one that writers write.
const EVERY: u64 = 200;

struct Session(Connection<Gateway>);

impl Session {
    async fn login(g: &Gateway) -> Self {
        let startup = Startup {
            user: "ann".into(),
            database: "o".into(),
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
        Session(c)
    }

    /// The first column of what `sql` answers, or its SQLSTATE and message.
    async fn ask(&mut self, g: &Gateway, sql: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        self.0.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
        let mut random = CountingRandom(0);
        self.0.process(g, &mut random, &mut out).await.unwrap();
        let mut rows = Vec::new();
        for (tag, body) in messages(&out) {
            match tag {
                b'E' => {
                    let fields = String::from_utf8_lossy(body);
                    let of = |tag| fields.split('\0').find_map(|f: &str| f.strip_prefix(tag));
                    let (code, said) = (of('C').unwrap(), of('M').unwrap());
                    return Err(format!("{code} {said}"));
                }
                b'D' => rows.push(String::from_utf8_lossy(&body[6..]).into_owned()),
                _ => {}
            }
        }
        Ok(rows)
    }
}

/// One statement of a writer: on few rows, and values that others have.
fn statement(rng: &mut Entropy) -> String {
    let mut hot = || rng.below(ROWS / EVERY + 3) * EVERY;
    let (a, to, b) = (hot(), hot(), hot() * 10);
    match rng.below(7) {
        0 | 1 => format!("insert into t values ({a}, {b}, 0)"),
        2 | 3 => format!("update t set b = {b} where a = {a}"),
        4 => format!("update t set a = {to} where a = {a}"),
        5 => format!("update t set c = c + 1 where a = {a}"),
        _ => format!("delete from t where a = {a}"),
    }
}

/// A client that writes in a transaction, and may leave it or be gone.
async fn write(g: Rc<Gateway>, mut rng: Entropy) {
    let mut s = Session::login(&g).await;
    let level = ["read committed", "repeatable read"][usize::from(rng.below(4) == 0)];
    s.ask(&g, &format!("begin isolation level {level}"))
        .await
        .unwrap();
    for _ in 0..1 + rng.below(3) {
        if let Err(e) = s.ask(&g, &statement(&mut rng)).await {
            assert!(["23505", "40001", "40P01"].contains(&&e[..5]), "{e}");
            break;
        }
        for _ in 0..rng.below(6) {
            tokio::task::yield_now().await;
        }
    }
    let end = ["commit", "rollback"][usize::from(rng.below(4) == 0)];
    if let Err(e) = s.ask(&g, end).await {
        assert!(e.starts_with("40001"), "{e}");
    }
}

/// What puts an end to a build, or makes all entries anew.
const CHANGES: [&str; 5] = [
    "drop index if exists x",
    "truncate t",
    "alter table t alter b type bigint",
    // The rows are written anew, and the index's entries are not.
    "alter table t alter c type bigint",
    "alter table t alter c type real",
];

async fn change(g: Rc<Gateway>, sql: &'static str) {
    let mut s = Session::login(&g).await;
    if let Err(e) = s.ask(&g, sql).await {
        // Two rows may have one key as it is made anew.
        assert!(["23505", "40001", "40P01"].contains(&&e[..5]), "{e}");
    }
}

/// The entries of the index numbered `id`, without its number.
async fn entries(store: &Store, id: u32) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let opts = BeginOptions::new(Isolation::ReadCommitted);
    let txn = store.begin(opts, Limits::default()).unwrap();
    let mut chunk = Chunk::new();
    let mut all = BTreeMap::new();
    loop {
        let every = (Bound::Unbounded, Bound::Unbounded);
        { txn.scan_latest(every.0, every.1, &mut chunk) }
            .await
            .unwrap();
        for (k, v) in (0..chunk.len()).map(|i| chunk.row(i)) {
            if k.len() > 16 && k[12..16] == id.to_be_bytes() {
                all.insert([&k[..12], &k[16..]].concat(), v.to_vec());
            }
        }
        if !chunk.more() {
            return all;
        }
    }
}

/// What happened in a run, so that a test that tries nothing is seen.
#[derive(Debug, Default)]
struct Counts {
    built: usize,
    refused: usize,
    /// How many were made anew or dropped meanwhile.
    lost: usize,
    /// Writers that ended while an index was built.
    beside: usize,
}

async fn run(seed: u64, counts: &mut Counts) {
    let mut rng = Entropy::new(seed);
    let verifier = Verifier::from_password("p", b"0123456789abcdef", 16);
    let users = BTreeMap::from([("ann".to_string(), verifier)]);
    let store = common::open(&common::Disk::default());
    let settings = Settings::default();
    let g = Gateway::new(store.clone(), Still, users, [7; 32], random, settings);
    let g = Rc::new(g);
    g.databases().ensure_here("o").await.unwrap();
    let mut s = Session::login(&g).await;
    let unique = ["", "unique"][usize::from(rng.below(3) > 0)];
    let step = 1 + rng.below(2);
    for sql in [
        "create table t (a int primary key, b int, c int)",
        &format!("insert into t select g, g * 10, 0 from generate_series(0, {ROWS}, {step}) g"),
    ] {
        s.ask(&g, sql).await.unwrap();
    }
    let sql = format!("create {unique} index concurrently x on t (b)");
    let mut build = Box::pin(s.ask(&g, &sql));
    let mut writers: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
    let started = rng.below(30);
    // Writers do more while rows lack their entries.
    let slow = 1 + rng.below(30);
    let changed = (rng.below(3) == 0).then(|| started + rng.below(5 * slow));
    let mut built = None;
    for turn in 0.. {
        if built.is_none() && writers.len() < 4 && rng.below(3) == 0 {
            writers.push(Box::pin(write(Rc::clone(&g), rng.fork())));
        }
        if changed == Some(turn) {
            let sql = CHANGES[rng.below(5) as usize];
            writers.push(Box::pin(change(Rc::clone(&g), sql)));
        }
        let before = writers.len();
        poll_fn(|cx| {
            writers.retain_mut(|c| c.as_mut().poll(cx).is_pending());
            if turn >= started && built.is_none() && rng.below(slow) == 0 {
                match build.as_mut().poll(cx) {
                    std::task::Poll::Ready(r) => built = Some(r),
                    std::task::Poll::Pending => {}
                }
            }
            std::task::Poll::Ready(())
        })
        .await;
        if turn >= started {
            counts.beside += before - writers.len();
        }
        if writers.is_empty() && built.is_some() {
            break;
        }
        tokio::task::yield_now().await;
        if rng.below(20) == 0 {
            tokio::time::advance(Duration::from_millis(rng.below(300))).await;
        }
    }
    drop(build);
    match built.unwrap() {
        Ok(_) => {}
        Err(e) if e == "23505 could not create unique index \"x\"" => {
            counts.refused += 1;
        }
        Err(e) => {
            let lost = "55000 index was changed or dropped while it was built";
            assert!(changed.is_some() && e == lost, "{e}");
            counts.lost += 1;
        }
    }
    let valid = "select indisvalid from pg_index i join pg_class c on c.oid = indexrelid
                 where relname = 'x'";
    let valid = s.ask(&g, valid).await.unwrap();
    if valid != ["t"] {
        s.ask(&g, "drop index if exists x").await.unwrap();
        return;
    }
    counts.built += 1;
    // Refused if two rows have one key.
    let again = format!("create {unique} index y on t (b)");
    s.ask(&g, &again).await.unwrap();
    let mut both = Vec::new();
    for name in ["x", "y"] {
        let number = format!("select oid::int from pg_class where relname = '{name}'");
        let id = s.ask(&g, &number).await.unwrap();
        both.push(entries(&store, id[0].parse().unwrap()).await);
    }
    assert!(both[0] == both[1], "{sql}");
    assert!(both[1].len() > 1_000 || changed.is_some());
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

/// AC-660, AC-663, AC-665: from as many seeds as `PSCALE_FUZZ_SEEDS` says, after `PSCALE_FUZZ_FIRST`.
#[test]
fn an_index_has_every_row_however_others_write_meanwhile() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let first = number("PSCALE_FUZZ_FIRST").unwrap_or(0);
    let seeds = number("PSCALE_FUZZ_SEEDS").unwrap_or(60);
    let mut counts = Counts::default();
    for seed in first..first + seeds {
        let _said = Seed(seed);
        let mut rt = tokio::runtime::Builder::new_current_thread();
        let rt = rt.enable_all().start_paused(true).build().unwrap();
        rt.block_on(run(seed, &mut counts));
    }
    let (seeds, c) = (seeds as usize, &counts);
    let enough = c.built > seeds / 3 && c.refused > 0 && c.lost > 0 && c.beside > seeds;
    assert!(enough, "{counts:?}");
}

/// AC-660: over threads, where the commits of others are on their way as their rows are read.
#[test]
fn an_index_has_every_row_that_threads_write_meanwhile() {
    let disk = common::Disk::default();
    disk.0.lock().unwrap().sync_takes = Duration::from_millis(1);
    let store = common::open(&disk);
    let server = server::start_on(store.clone(), Settings::default());
    let login = || client::Client::login(&server.addr, &[("database", "o")]).unwrap();
    let mut c = login();
    c.query("create table t (a int primary key, b int, c int)");
    c.query("insert into t select g, g * 10, 0 from generate_series(0, 20000) g");
    for round in 0..8 {
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            for n in 0..6 {
                let (done, mut c) = (&done, login());
                s.spawn(move || {
                    let mut rng = Entropy::new(round * 10 + n);
                    while !done.load(Ordering::Relaxed) {
                        let a = rng.below(20_001);
                        let to = a + 7 * (rng.below(4) / 3);
                        let sql = match rng.below(2) {
                            // Its entry is the builder's to write.
                            0 => format!("update t set c = c + 1 where a = {a}"),
                            _ => format!("update t set b = b + 1, a = {to} where a = {a}"),
                        };
                        c.query(&sql);
                    }
                });
            }
            let made = c.query("create index concurrently x on t (b)");
            done.store(true, Ordering::Relaxed);
            assert_eq!(made[0], "done CREATE INDEX");
        });
        c.query("create index y on t (b)");
        let both = ["x", "y"].map(|name| {
            let number = c.query(&format!("select '{name}'::regclass::oid::int"));
            let id = number[1].strip_prefix("row ").unwrap().parse().unwrap();
            common::run(entries(&store, id))
        });
        assert!(both[0] == both[1] && both[0].len() > 10_000, "{round}");
        c.query("drop index x, y");
    }
}
