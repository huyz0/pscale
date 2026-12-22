//! Starting a node and running it.

use std::collections::BTreeMap;
use std::io::Write;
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
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::Notify;

use crate::clock::SystemClock;
use crate::files::{self, Close, Objects};
use crate::keys::{MasterKey, sync, sync_above};

/// A log tick, which is also how exact a `statement_timeout` is.
const TICK: Duration = Duration::from_millis(10);
/// Between two rounds of work on the files.
const MAINTAIN: Duration = Duration::from_secs(1);
/// Before the same failure of that work is reported again.
const SAY_AGAIN: Duration = Duration::from_secs(600);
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
    /// Where rows go that are no longer in memory; without one all of them stay there.
    pub objects: Option<Objects>,
    /// What is kept of them on the node.
    pub cache: Close,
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
            .field("objects", &self.objects)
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
            objects: None,
            cache: Close::default(),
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
    threads: Vec<JoinHandle<()>>,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    stop: AtomicBool,
    failed: Mutex<Option<StoreError>>,
    wake: Notify,
    /// Ends the round of work on files that runs.
    halt: Notify,
}

impl State {
    fn fail(&self, e: StoreError) {
        lock(&self.failed).get_or_insert(e);
        self.wake.notify_one();
    }
}

/// A thread that panics leaves work undone for ever: the node has stopped then.
struct Watched(Arc<State>);

impl Drop for Watched {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.fail(StoreError::Stopped);
        }
    }
}

impl Node {
    /// Opens the data, listens and serves, on the runtime this is called on.
    pub async fn start(config: Config) -> Result<Node, Error> {
        let log = config.data.join("log");
        // Refused before anything is written.
        let listener = TcpListener::bind(&config.listen).await?;
        fs::create_dir_all(&config.data)?;
        let key = MasterKey::load(&config.data, &log)?;
        let pinned = files::is_pinned(&config.data, config.objects.as_ref())?;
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
        settings.txn.key_seed = crate::keys::random() as u64;
        let mut files = None;
        if let Some(o) = &config.objects {
            let_go_in_parts(&mut settings, config.data_memory);
            let f = files::settings(&config.data, &key, o, &config.cache, config.direct)?;
            if !pinned {
                files::pin(&config.data, o, &f).await?;
            }
            files = Some(f);
        }
        let (keys, with_files) = (Keys::new(key), files.is_some());
        let store = match files {
            Some(files) => Store::open_with_files(disk, keys, SystemClock, settings, files),
            None => Store::open(disk, keys, SystemClock, settings),
        };
        let store = store.map_err(Error::Log)?;
        let gateway = Gateway::open(
            store.clone(),
            SystemClock,
            BTreeMap::from([(config.user, verifier)]),
            secret,
            crate::keys::secure_random,
            config.sql,
        );
        let gateway = gateway.await.map_err(Error::Catalog)?;
        let state = Arc::<State>::default();
        // Before the first commit: the log's clock moves only with the ticks.
        let mut node = Node {
            address: listener.local_addr()?,
            threads: Vec::new(),
            state,
        };
        let state = || Arc::clone(&node.state);
        let ticker = tick(store.clone(), gateway.deadlines(), state())?;
        let keeper = with_files.then(|| maintain(store, Handle::current(), state()));
        node.threads = [Some(ticker), keeper.transpose()?]
            .into_iter()
            .flatten()
            .collect();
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
        self.state.halt.notify_one();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// A thread of its own ticks: a runtime busy with long queries must not stop the clock that ends
/// them.
fn tick(store: Store, deadlines: Arc<Deadlines>, state: Arc<State>) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let _watched = Watched(Arc::clone(&state));
        let start = Instant::now();
        while !state.stop.load(Ordering::Relaxed) {
            thread::sleep(TICK);
            deadlines.tick(start.elapsed());
            if let Err(e) = store.tick()
                && e == StoreError::Stopped
            {
                state.fail(e);
                return;
            }
        }
    };
    thread::Builder::new()
        .name("pscale-tick".into())
        .spawn(body)
}

/// Memory of `held` bytes is let go in parts: what waits to be written is a part of what may be
/// held.
fn let_go_in_parts(settings: &mut pscale_store::Settings, held: usize) {
    let memory = &mut settings.txn;
    memory.memtable_max_bytes = held;
    memory.fold_bytes = memory.fold_bytes.min(held / 4);
}

/// The reason said last, and when: one reason is not said over and over.
#[derive(Default)]
struct Said(Option<(String, Instant)>);

impl Said {
    /// Whether `e` is to be said at `now`; then it counts as said.
    fn is_news(&mut self, e: &str, now: Instant) -> bool {
        let last = self.0.as_ref();
        let news = last.is_none_or(|(last, at)| last != e || now - *at >= SAY_AGAIN);
        if news {
            self.0 = Some((e.into(), now));
        }
        news
    }
}

/// A thread of its own writes files out and merges them: that takes a core for seconds, which no
/// session is to wait for.
fn maintain(store: Store, rt: Handle, state: Arc<State>) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let _watched = Watched(Arc::clone(&state));
        let mut said = Said::default();
        let mut next = Instant::now();
        while !state.stop.load(Ordering::Relaxed) {
            thread::sleep(TICK);
            if Instant::now() < next {
                continue;
            }
            // Given up when the node stops: a merge may take minutes, and the next process does
            // it again.
            let round = rt.block_on(async {
                tokio::select! {
                    r = store.maintain() => r,
                    () = state.halt.notified() => Ok(()),
                }
            });
            // A round that fails is tried again.
            if let Err(e) = round {
                let e = e.to_string();
                if said.is_news(&e, Instant::now()) {
                    let _ = writeln!(io::stderr(), "pscale: the object store: {e}");
                }
            }
            next = Instant::now() + MAINTAIN;
        }
    };
    thread::Builder::new()
        .name("pscale-files".into())
        .spawn(body)
}

#[cfg(test)]
#[path = "../../store/tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;

    /// The clock's thread is the one that sees a store stop while no session commits.
    #[test]
    fn a_node_whose_store_stops_has_stopped() {
        common::run(async {
            let disk = common::Disk::default();
            let mut settings = pscale_store::Settings::default();
            settings.log.store.file_bytes = 64 << 10;
            let store = common::open_with(&disk, settings);
            let state = Arc::new(State::default());
            let ticks = tick(store.clone(), Arc::default(), Arc::clone(&state)).unwrap();
            disk.0.lock().unwrap().full = true;
            let t = common::begin(&store, pscale_txn::Isolation::ReadCommitted);
            t.write(&common::key("a"), Some(&[0; 100_000])).unwrap();
            t.commit().await.unwrap_err();
            ticks.join().unwrap();
            let failed = lock(&state.failed).as_ref().map(ToString::to_string);
            assert_eq!(failed, Some(StoreError::Stopped.to_string()));
        });
    }

    #[test]
    fn a_configuration_is_shown_without_its_password() {
        let c = Config {
            user: "ann".into(),
            password: "hunter2".into(),
            ..Config::default()
        };
        let shown = format!("{c:?}");
        assert!(
            shown.contains("ann") && !shown.contains("hunter2"),
            "{shown}"
        );
    }

    #[test]
    fn a_node_whose_thread_panics_has_stopped() {
        let state = Arc::new(State::default());
        for panics in [false, true] {
            let watched = Watched(Arc::clone(&state));
            let body = move || {
                let _watched = watched;
                assert!(!panics, "as planned");
            };
            let ended = thread::Builder::new().spawn(body).unwrap().join();
            assert_eq!(ended.is_err(), panics);
            let failed = lock(&state.failed).as_ref().map(ToString::to_string);
            assert_eq!(failed, panics.then(|| StoreError::Stopped.to_string()));
        }
    }

    #[test]
    fn one_reason_is_said_every_ten_minutes_and_another_at_once() {
        let mut said = Said::default();
        let start = Instant::now();
        let mut says = |e, secs| said.is_news(e, start + Duration::from_secs(secs));
        assert!(says("a", 0) && !says("a", 1) && !says("a", 599) && says("a", 600));
        assert!(!says("a", 1_199) && says("b", 1_199) && says("a", 1_199));
    }

    #[test]
    fn a_fold_takes_a_quarter_of_the_memory_at_most() {
        let most = pscale_store::Settings::default().txn.fold_bytes;
        for (held, fold) in [(400, 100), (4 * most, most), (8 * most, most)] {
            let mut settings = pscale_store::Settings::default();
            let_go_in_parts(&mut settings, held);
            let memory = settings.txn;
            assert_eq!((memory.memtable_max_bytes, memory.fold_bytes), (held, fold));
        }
    }
}
