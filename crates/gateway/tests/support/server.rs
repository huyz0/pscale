//! A gateway over a store in memory, behind the wire's listener. No test uses all of it.
#![allow(dead_code)]

#[path = "../../../store/tests/common/files.rs"]
pub mod cell;
#[path = "../../../store/tests/common/mod.rs"]
pub mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pscale_crypto::{SecureRandom, SeededRandom};
use pscale_gateway::{Gateway, Settings};
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_store::Store;
use pscale_wire::Server;
use pscale_wire::scram::Verifier;

/// 2024-02-01 12:00:00 and the time since the start.
struct Since(Instant);

impl Clock for Since {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(1_706_788_800_000_000_000) + self.0.elapsed()
    }
}

/// Another stream for each session.
pub fn random() -> Box<dyn SecureRandom + Send> {
    static SEED: AtomicU64 = AtomicU64::new(0);
    let seed = SEED.fetch_add(1, Ordering::Relaxed);
    Box::new(SeededRandom::new(Entropy::new(seed)))
}

/// A server that runs until dropped, with an empty database `o`.
pub struct Running {
    pub addr: String,
    stop: Arc<AtomicBool>,
    /// How many times a database was closed.
    pub closed: Arc<AtomicUsize>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Over a store in memory or, with `PSCALE_GATEWAY_FILES=BYTES` set, over one that writes its rows
/// to files at every so many bytes and merges those all the time, which no client may notice. Up
/// to a few kilobytes the files are tiny too.
pub fn start(settings: Settings) -> Running {
    let Ok(bytes) = std::env::var("PSCALE_GATEWAY_FILES") else {
        return start_on(common::open(&common::Disk::default()), settings);
    };
    let mut store = cell::small();
    store.txn.fold_bytes = bytes.parse().expect("a number of bytes");
    start_on(over_files(store), settings)
}

/// A store that writes its rows to files.
pub fn over_files(store: pscale_store::Settings) -> Store {
    over_cell(store).0
}

/// The same, with the process's cell.
pub fn over_cell(store: pscale_store::Settings) -> (Store, cell::Cell) {
    let mut cell = cell::Cell::default();
    // Tiny files are replaced by the thousand while the store's clock hardly moves, and with too many left to
    // delete no merge begins.
    cell.fold.retire_after = Duration::ZERO;
    if store.txn.fold_bytes > 4 << 10 {
        let policy = cell.fold.policy;
        cell.fold = pscale_fold::Settings::default();
        cell.fold.policy = policy;
        cell.cache_bytes = 64 << 20;
    }
    (cell.open(store), cell)
}

pub fn start_on(store: Store, settings: Settings) -> Running {
    start_with(store, settings, 4)
}

/// With `workers` runtime threads.
pub fn start_with(store: Store, settings: Settings, workers: usize) -> Running {
    start_at(store, settings, workers, Since(Instant::now()))
}

/// With the time that `clock` tells.
pub fn start_at(
    store: Store,
    settings: Settings,
    workers: usize,
    clock: impl Clock + Send + Sync + 'static,
) -> Running {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::<AtomicBool>::default();
    let stopped = Arc::clone(&stop);
    let closed = Arc::<AtomicUsize>::default();
    let closes = Arc::clone(&closed);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .thread_stack_size(64 << 20)
            .enable_all()
            .build()
            .unwrap();
        let start = Instant::now();
        rt.block_on(async {
            let verifier = Verifier::from_password("secret", b"0123456789abcdef", 4096);
            let users = BTreeMap::from([("postgres".to_string(), verifier)]);
            let g = Gateway::new(store.clone(), clock, users, [7; 32], random, settings);
            g.databases().ensure_here("o").await.unwrap();
            let (deadlines, g) = (g.deadlines(), Arc::new(g));
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            tokio::spawn(Server::shared(Arc::clone(&g)).run(listener));
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    closes.fetch_add(g.close_idle(start.elapsed()).await, Ordering::Relaxed);
                }
            });
            let files = store.clone();
            tokio::spawn(async move {
                loop {
                    files.maintain().await.unwrap();
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            });
            while !stopped.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(5)).await;
                deadlines.tick(start.elapsed());
                store.tick().unwrap();
            }
        });
        // Waits for the runtime's threads: glibc may crash where one is
        // detached just as it ends (its bug 19951).
        rt.shutdown_timeout(Duration::from_secs(10));
    });
    Running { addr, stop, closed }
}
