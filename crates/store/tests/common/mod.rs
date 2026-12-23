//! A store on a simulated disk that a test can slow, break and crash.

#![allow(dead_code)]

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use pscale_crypto::{Key, SeededAead, SeededRandom};
use pscale_sim::{Clock, Entropy, LogDisk, SimDisk, SimTime};
use pscale_store::{BoxedAead, Chunk, Ended, Keys, Limits, Settings, Store, StoreError, Txn};
use pscale_txlog::Ciphers;
use pscale_txn::{BeginOptions, Isolation};

/// The database every test key belongs to.
pub const DB: u64 = 7;

pub fn key(k: &str) -> Vec<u8> {
    [&DB.to_be_bytes(), k.as_bytes()].concat()
}

/// Every database's key is derived from its id; nonces come from a seed.
pub struct Seeded(pub Entropy);

impl Ciphers for Seeded {
    type Aead = BoxedAead;
    fn dek(&self, db: u64) -> Option<Key> {
        Some(Key::from_bytes([db as u8; 32]))
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> BoxedAead {
        BoxedAead::new(SeededAead::new(key, SeededRandom::new(self.0.fork())))
    }
}

/// A clock that moves one microsecond per reading.
#[derive(Clone, Default)]
pub struct Steps(Arc<Mutex<u64>>);

impl Steps {
    /// Moves on by `by`.
    pub fn jump(&self, by: Duration) {
        *self.0.lock().unwrap() += by.as_nanos() as u64;
    }
}

impl Clock for Steps {
    fn now(&self) -> SimTime {
        let mut t = self.0.lock().unwrap();
        *t += 1_000;
        SimTime::from_nanos(*t)
    }
}

/// A simulated disk shared with the test.
#[derive(Clone, Default)]
pub struct Disk(pub Arc<Mutex<Inner>>);

#[derive(Default)]
pub struct Inner {
    pub sim: SimDisk,
    /// Fails every write and sync once this many have been done.
    pub dies_after: Option<u64>,
    pub ops: u64,
    /// How long a sync takes.
    pub sync_takes: Duration,
    /// Fails every file created from now on.
    pub full: bool,
    /// Runs before each sync, as other sessions do while one flushes: no lock of the disk's is
    /// held but the store's own.
    pub during_sync: Option<Box<dyn FnMut() + Send>>,
}

impl Disk {
    pub fn dying(after: u64) -> Self {
        let d = Self::default();
        d.0.lock().unwrap().dies_after = Some(after);
        d
    }

    /// Loses power: what was not synced may be lost or torn. The disk works again.
    pub fn crash(&self, rng: &mut Entropy) {
        let mut d = self.0.lock().unwrap();
        d.sim.crash(rng);
        d.dies_after = None;
    }

    /// What a backup of its files holds.
    pub fn copied(&self) -> Self {
        let (mut from, mut to) = (self.clone(), Self::default());
        for file in from.list().unwrap() {
            let mut bytes = Vec::new();
            from.read_all(file, &mut bytes).unwrap();
            to.create(file).unwrap();
            to.write_at(file, 0, &bytes).unwrap();
            to.sync(file).unwrap();
        }
        to
    }

    pub fn syncs(&self) -> u64 {
        self.0.lock().unwrap().sim.stats().syncs
    }
}

impl Inner {
    fn op(&mut self) -> io::Result<()> {
        self.ops += 1;
        if self.dies_after.is_some_and(|n| self.ops > n) {
            return Err(io::Error::other("the disk died"));
        }
        Ok(())
    }
}

impl LogDisk for Disk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        self.0.lock().unwrap().sim.list()
    }
    fn create(&mut self, file: u64) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        if d.full {
            return Err(io::Error::other("no space left"));
        }
        d.sim.create(file)
    }
    fn write_at(&mut self, file: u64, offset: u64, data: &[u8]) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        d.op()?;
        d.sim.write_at(file, offset, data)
    }
    fn sync(&mut self, file: u64) -> io::Result<()> {
        let hook = self.0.lock().unwrap().during_sync.take();
        if let Some(mut hook) = hook {
            hook();
            self.0.lock().unwrap().during_sync = Some(hook);
        }
        let mut d = self.0.lock().unwrap();
        d.op()?;
        std::thread::sleep(d.sync_takes);
        d.sim.sync(file)
    }
    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()> {
        self.0.lock().unwrap().sim.read_all(file, out)
    }
    fn remove(&mut self, file: u64) -> io::Result<()> {
        self.0.lock().unwrap().sim.remove(file)
    }
}

pub fn open_with(disk: &Disk, settings: Settings) -> Store {
    open_at(disk, settings, Steps::default())
}

pub fn open_at(disk: &Disk, settings: Settings, clock: Steps) -> Store {
    let keys = Keys::new(Seeded(Entropy::new(3)));
    Store::open(disk.clone(), keys, clock, settings).unwrap()
}

pub fn open(disk: &Disk) -> Store {
    open_with(disk, Settings::default())
}

pub fn begin(s: &Store, iso: Isolation) -> Txn {
    begin_with(s, iso, Limits::default()).unwrap()
}

pub fn begin_with(s: &Store, iso: Isolation, limits: Limits) -> Result<Txn, StoreError> {
    s.begin(BeginOptions::new(iso), limits)
}

/// What another session does, polled by hand.
pub type Pinned<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// A commit another session makes.
pub type Commit = Pinned<Result<Ended, StoreError>>;

/// Polls `f` once.
pub fn poll<T>(f: &mut Pinned<T>) -> Option<T> {
    poll_pinned(f.as_mut())
}

/// The same for one of any kind.
pub fn poll_pinned<F: Future + ?Sized>(f: Pin<&mut F>) -> Option<F::Output> {
    match f.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(t) => Some(t),
        Poll::Pending => None,
    }
}

/// Runs `f` on a single-threaded runtime: deterministic. One that waits for ever fails.
pub fn run<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(Duration::from_secs(60), f).await })
        .expect("the test hangs")
}

/// Every row of the database, as text.
pub async fn dump(s: &Store) -> Vec<(String, String)> {
    let t = begin(s, Isolation::ReadCommitted);
    let view = t.view().unwrap();
    let mut c = Chunk::new();
    let mut rows = Vec::new();
    loop {
        let (from, to) = (key(""), (DB + 1).to_be_bytes());
        t.scan(
            view,
            std::ops::Bound::Included(&from),
            std::ops::Bound::Excluded(&to),
            &mut c,
        )
        .await
        .unwrap();
        for i in 0..c.len() {
            let (k, v) = c.row(i);
            let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
            rows.push((text(&k[8..]), text(v)));
        }
        if !c.more() {
            return rows;
        }
    }
}
