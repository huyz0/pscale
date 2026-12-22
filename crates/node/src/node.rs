//! Starting a node and running it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::{fmt, fs, io, thread};

use pscale_gateway::{Deadlines, Gateway};
use pscale_logstore::DirDisk;
use pscale_store::{Keys, Store, StoreError};
use pscale_wire::Server;
use pscale_wire::scram::Verifier;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;

use crate::clock::SystemClock;
use crate::keys::{MasterKey, sync, sync_above};

/// A log tick, which is also how exact a `statement_timeout` is.
const TICK: Duration = Duration::from_millis(10);
/// Postgres's `scram_iterations`.
const ITERATIONS: u32 = 4096;

/// How a node runs.
#[derive(Clone)]
pub struct Config {
    /// Where it keeps its files.
    pub data: PathBuf,
    /// The address and port it listens on; port 0 takes a free one.
    pub listen: String,
    /// The role clients log in as.
    pub user: String,
    /// Its password.
    pub password: String,
    /// A database made if missing.
    pub database: String,
    /// Threads that run statements; one per core if not given.
    pub threads: Option<usize>,
    /// What all rows in memory may take, in bytes.
    pub data_memory: usize,
    /// Whether the log bypasses the page cache.
    pub direct: bool,
    /// The sessions' settings.
    pub sql: pscale_gateway::Settings,
}

impl fmt::Debug for Config {
    /// All but the password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("data", &self.data)
            .field("listen", &self.listen)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            data: PathBuf::new(),
            listen: "127.0.0.1:5432".into(),
            user: "postgres".into(),
            password: String::new(),
            database: "postgres".into(),
            threads: None,
            data_memory: 1 << 30,
            direct: true,
            sql: pscale_gateway::Settings::default(),
        }
    }
}

/// Why a node did not start, or stopped.
#[derive(Debug)]
pub enum Error {
    /// A file or the socket.
    Io(io::Error),
    /// The log did not open or replay.
    Log(pscale_logstore::OpenError),
    /// The catalog did not load.
    Catalog(pscale_catalog::Error),
    /// The store stopped while it ran: a restart replays the log.
    Stopped(StoreError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Log(e) => write!(f, "the log did not open: {e:?}"),
            Error::Catalog(e) => write!(f, "the catalog did not load: {e}"),
            Error::Stopped(e) => write!(f, "the store stopped: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// The runtime a node's sessions run on: parsing and planning recurse, so its threads have the
/// stack that takes.
pub fn runtime(threads: Option<usize>) -> io::Result<Runtime> {
    let mut b = Builder::new_multi_thread();
    if let Some(n) = threads {
        b.worker_threads(n);
    }
    b.thread_stack_size(pscale_sql::STACK_BYTES)
        .thread_name("pscale")
        .enable_all()
        .build()
}

/// A node that serves. Dropping it stops its clock, not its sessions: those end with the
/// runtime.
pub struct Node {
    address: SocketAddr,
    ticker: Option<JoinHandle<()>>,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    stop: AtomicBool,
    failed: Mutex<Option<StoreError>>,
    wake: Notify,
}

impl Node {
    /// Opens the data, listens and serves, on the runtime this is called on.
    pub async fn start(config: Config) -> Result<Node, Error> {
        let log = config.data.join("log");
        // Refused before anything is written.
        let listener = TcpListener::bind(&config.listen).await?;
        fs::create_dir_all(&config.data)?;
        let key = MasterKey::load(&config.data, &log)?;
        let disk = if config.direct {
            DirDisk::open_direct(&log)?
        } else {
            DirDisk::open_buffered(&log)?
        };
        sync(Some(&config.data))?;
        sync_above(&config.data)?;
        let secret = key.secret(b"scram", b"mock");
        let salt = key.secret(b"scram salt", config.user.as_bytes());
        let verifier = Verifier::from_password(&config.password, &salt[..16], ITERATIONS);
        let mut settings = pscale_store::Settings::default();
        settings.txn.max_memory_bytes = config.data_memory;
        let store = Store::open(disk, Keys::new(key), SystemClock, settings).map_err(Error::Log)?;
        let gateway = Gateway::open(
            store.clone(),
            SystemClock,
            BTreeMap::from([(config.user, verifier)]),
            secret,
            config.sql,
        );
        let gateway = gateway.await.map_err(Error::Catalog)?;
        let state = Arc::<State>::default();
        // Before the first commit: the log's clock moves only with the ticks.
        let ticker = tick(store, gateway.deadlines(), Arc::clone(&state))?;
        let node = Node {
            address: listener.local_addr()?,
            ticker: Some(ticker),
            state,
        };
        let made = gateway.ensure_database(&config.database).await;
        made.map_err(Error::Catalog)?;
        tokio::spawn(Server::new(gateway).run(listener));
        Ok(node)
    }

    /// Where it listens.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Waits for the store to stop, and says why. The process must end then: what was not
    /// written is unknown until a restart reads the log.
    pub async fn stopped(&self) -> Error {
        loop {
            let failed = *lock(&self.state.failed);
            if let Some(e) = failed {
                return Error::Stopped(e);
            }
            self.state.wake.notified().await;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Node {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.ticker.take() {
            let _ = t.join();
        }
    }
}

/// A thread of its own ticks: a runtime busy with long queries must not stop the clock that ends
/// them.
fn tick(store: Store, deadlines: Arc<Deadlines>, state: Arc<State>) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let start = Instant::now();
        while !state.stop.load(Ordering::Relaxed) {
            thread::sleep(TICK);
            deadlines.tick(start.elapsed());
            if let Err(e) = store.tick()
                && e == StoreError::Stopped
            {
                *lock(&state.failed) = Some(e);
                state.wake.notify_one();
                return;
            }
        }
    };
    thread::Builder::new()
        .name("pscale-tick".into())
        .spawn(body)
}
