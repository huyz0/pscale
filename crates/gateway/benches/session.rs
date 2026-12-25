//! One client's statements through a connection, without sockets or a disk: a prepared key
//! lookup, an insert, an update of one row by key, and a sum over a table, message for message
//! what `pgbench -M prepared` sends; and `COPY` of [`COPIED`] rows in, and of a table out. Allocations per statement are asserted.
//! `PSCALE_SESSION_LOOP=<name>:<n>` runs one of them n times and exits, for an instruction count
//! under callgrind.

use std::alloc::System;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_crypto::Key;
use pscale_crypto::SecureRandom;
use pscale_crypto::module::ModuleAead;
use pscale_gateway::{Gateway, Settings};
use pscale_sim::{Clock, LogDisk, SimTime};
use pscale_store::{BoxedAead, Keys, Store};
use pscale_txlog::Ciphers;
use pscale_wire::Connection;
use pscale_wire::scram::Verifier;
use pscale_wire::testkit::{CountingRandom, logged_in, message, messages};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tokio::runtime::{Builder, Runtime};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const ROWS: u64 = 10_000;

/// Each statement's name, its text, and the allocations it may make.
const STATEMENTS: [(&str, &str, usize); 7] = [
    ("select_pk", "select v from t where id = $1", 34),
    ("insert", "insert into u values ($1, 1, 'some text')", 56),
    (
        "serial",
        "insert into n (v, s) values ($1, 'some text')",
        48,
    ),
    (
        "nextval",
        "select nextval('n_id_seq') where $1::int >= 0",
        40,
    ),
    ("update_pk", "update t set v = v + 1 where id = $1", 82),
    // Ten names of a user's table, and the look for each.
    (
        "names",
        "select 't'::regclass from d where $1::int >= 0",
        66,
    ),
    ("sum", "select sum(v), max($1::int) from t", 110),
];

/// The rows that a `COPY FROM` brings.
const COPIED: u64 = 100;

/// Simple queries, `$1` a number.
const QUERIES: [(&str, &str, usize); 5] = [
    ("copy_in", "copy c from stdin", 613),
    ("copy_out", "copy t to stdout", 175),
    ("execute", "execute select_pk ('$1')", 72),
    (
        "execute_now",
        "execute select_pk ($1 + length('a') - 1)",
        138,
    ),
    (
        "cursor",
        "begin; declare c cursor for select id, v from t; fetch 100 c; fetch 100 c; commit",
        342,
    ),
];

struct Prod;

impl Ciphers for Prod {
    type Aead = BoxedAead;
    fn dek(&self, db: u64) -> Option<Key> {
        Some(Key::from_bytes([db as u8; 32]))
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> BoxedAead {
        BoxedAead::new(ModuleAead::new(key))
    }
}

#[derive(Default)]
struct Steps(AtomicU64);

impl Clock for Steps {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(self.0.fetch_add(1_000, Ordering::Relaxed))
    }
}

/// Keeps nothing.
struct NullDisk;

impl LogDisk for NullDisk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        Ok(Vec::new())
    }
    fn create(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
    fn write_at(&mut self, _: u64, _: u64, data: &[u8]) -> io::Result<()> {
        black_box(data);
        Ok(())
    }
    fn sync(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
    fn read_all(&mut self, _: u64, _: &mut Vec<u8>) -> io::Result<()> {
        Ok(())
    }
    fn remove(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
}

struct Bench {
    rt: Runtime,
    gateway: Gateway,
    conn: Connection<Gateway>,
    random: CountingRandom,
    out: Vec<u8>,
    at: u64,
}

fn random() -> Box<dyn SecureRandom + Send> {
    Box::new(CountingRandom(0))
}

impl Bench {
    fn new() -> Self {
        let rt = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let keys = Keys::new(Prod);
        let store = Store::open(NullDisk, keys, Steps::default(), Default::default()).unwrap();
        let verifier = Verifier::from_password("secret", b"0123456789abcdef", 4096);
        let users = BTreeMap::from([("postgres".to_string(), verifier)]);
        let settings = Settings::default();
        let gateway = Gateway::new(store, Steps::default(), users, [7; 32], random, settings);
        rt.block_on(gateway.databases().ensure_here("postgres"))
            .unwrap();
        let mut random = CountingRandom(0);
        let conn = logged_in(&gateway, &mut random, "postgres", "secret");
        let mut b = Self {
            rt,
            gateway,
            conn,
            random,
            out: Vec::new(),
            at: 0,
        };
        for sql in [
            "create table t (id int primary key, v int, s text)",
            "create table u (id int primary key, v int, s text)",
            "create table n (id serial primary key, v int, s text)",
            "create table c (id int primary key, v int, s varchar(20))",
            "create table d (i int)",
            "insert into d values (0),(1),(2),(3),(4),(5),(6),(7),(8),(9)",
            "insert into t select a.i * 1000 + b.i * 100 + c.i * 10 + d.i, 0, 'some text'
             from d a, d b, d c, d",
        ] {
            b.send(&message(b'Q', format!("{sql}\0").as_bytes()));
            assert!(messages(&b.out).iter().any(|m| m.0 == b'C'), "{sql}");
        }
        for (name, sql, _) in STATEMENTS {
            let mut m = message(b'P', format!("{name}\0{sql}\0\0\0").as_bytes());
            m.extend(message(b'S', b""));
            b.send(&m);
            assert_eq!(messages(&b.out)[0].0, b'1', "{sql}");
        }
        b
    }

    fn send(&mut self, m: &[u8]) {
        self.out.clear();
        self.conn.feed(m);
        // Pinned here: the runtime would move its many kilobytes at every statement, which a
        // server that keeps one per connection does not do.
        let done = self
            .conn
            .process(&self.gateway, &mut self.random, &mut self.out);
        self.rt.block_on(pin!(done)).unwrap();
    }

    /// `Bind` with one text parameter of eight digits, `Describe`, `Execute` and `Sync`.
    fn run(&mut self, name: &str, m: &mut Vec<u8>) {
        self.at += 1;
        let id = match name {
            "insert" => self.at,
            _ => self.at * 7_919 % ROWS,
        };
        let n = name.len();
        let mut body = [0; 64];
        body[1..=n].copy_from_slice(name.as_bytes());
        body[n + 5] = 1;
        body[n + 9] = 8;
        for (i, b) in body[n + 10..n + 18].iter_mut().enumerate() {
            *b = b'0' + (id / 10u64.pow(7 - i as u32) % 10) as u8;
        }
        m.clear();
        let bind = &body[..n + 20];
        for (tag, body) in [(b'B', bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', b"")] {
            m.push(tag);
            m.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
            m.extend_from_slice(body);
        }
        self.send(m);
    }

    /// `sql`, and the rows it asks for, if any.
    fn query(&mut self, sql: &str, m: &mut Vec<u8>) {
        m.clear();
        m.extend(message(b'Q', format!("{sql}\0").as_bytes()));
        if sql.contains("from") {
            let ids = self.at + 1..=self.at + COPIED;
            self.at += COPIED;
            let rows: String = ids.map(|i| format!("{i}\t-1\tsome text\n")).collect();
            m.extend(message(b'd', rows.as_bytes()));
            m.extend(message(b'c', b""));
        }
        self.send(m);
    }

    fn any(&mut self, name: &str, m: &mut Vec<u8>) {
        match QUERIES.iter().find(|c| c.0 == name) {
            Some((_, sql, _)) if sql.contains("$1") => {
                self.at += 1;
                let id = self.at * 7_919 % ROWS;
                self.query(&sql.replace("$1", &id.to_string()), m);
            }
            Some((_, sql, _)) => self.query(sql, m),
            None => self.run(name, m),
        }
    }
}

fn bench(c: &mut Criterion) {
    let mut b = Bench::new();
    let mut m = Vec::new();
    if let Ok(spec) = std::env::var("PSCALE_SESSION_LOOP") {
        let (name, n) = spec.split_once(':').expect("<name>:<n>");
        for _ in 0..n.parse::<u64>().expect("a count") {
            b.any(name, &mut m);
        }
        std::process::exit(0);
    }
    let mut over = Vec::new();
    for (name, _, budget) in STATEMENTS.into_iter().chain(QUERIES) {
        for _ in 0..100 {
            b.any(name, &mut m);
        }
        let ran = messages(&b.out).iter().any(|m| m.0 == b'C');
        assert!(ran, "{name}: {}", String::from_utf8_lossy(&b.out));
        let region = Region::new(GLOBAL);
        for _ in 0..100 {
            b.any(name, &mut m);
        }
        let stats = region.change();
        let each = (stats.allocations + stats.reallocations).div_ceil(100);
        if each > budget {
            over.push(format!("{name}: {each} allocations, budget {budget}"));
        }
        c.bench_function(&format!("session/{name}"), |x| {
            x.iter(|| b.any(name, &mut m))
        });
    }
    assert!(over.is_empty(), "{over:#?}");
}

criterion_group!(benches, bench);
criterion_main!(benches);
