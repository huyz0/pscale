//! Three nodes with indexes over the rows of a database that is spread over two groups.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Included};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use pscale_blob::{
    Attempt, BlobError, ByteRange, Got, Head, ListPage, MemStore, ObjectKey, PutCondition,
    Transport, Version,
};
use pscale_raft::NodeId;
use pscale_search::service::{Handover, Meaning, Meanings, Service, Settings};
use pscale_search::{IndexError, Tasks};
use pscale_sst::KeyRange;
use pscale_store::{Chunk, StoreError, Txn};
use pscale_txn::View;

use crate::cell::Cell;
use crate::cluster;
use crate::rows::{Rng, Row, Rows, change, compare, definition};
use crate::spanning::{self, DB};

/// The group that has the indexed table, and leads the transactions.
pub const HOME: u64 = 1;
/// Its bucket.
const BUCKET: u64 = 71;

pub const fn index(id: u64) -> (u64, u64) {
    (DB, id)
}

pub fn range() -> KeyRange {
    KeyRange {
        start: spanning::key(HOME, ""),
        end: Some(spanning::key(HOME + 1, "")),
    }
}

/// Row `n` of the table that `group` has.
pub fn row_key(group: u64, n: u64) -> Vec<u8> {
    spanning::key(group, n.to_be_bytes())
}

fn row(value: &[u8]) -> Row {
    Row::random(&mut Rng(u64::from_be_bytes(value.try_into().unwrap()) | 1))
}

fn number(key: &[u8]) -> u64 {
    u64::from_be_bytes(key[9..].try_into().unwrap())
}

/// Every definition reads the table the same way.
struct Same;

impl Meanings for Same {
    fn of(&self, _: (u64, u64), _: &[u8]) -> Option<Meaning> {
        Some(Meaning {
            definition: definition(),
            range: range(),
            read: Arc::new(|key, value| Ok(change(&(number(key), value.map(row))))),
        })
    }
}

struct NoTasks;

impl Tasks for NoTasks {
    fn run(&self, _: BoxFuture<'static, ()>) {
        unreachable!("every segment is read whole")
    }
}

/// The object store, which can fail.
struct Gate(MemStore, Arc<AtomicBool>, Mutex<Rng>);

impl Gate {
    /// Fails one in three while it is to.
    fn fails(&self) -> bool {
        self.1.load(Ordering::Relaxed) && self.2.lock().unwrap().one_in(3)
    }
}

fn failed<T: Send + 'static>() -> Attempt<T> {
    Box::pin(async { Err(BlobError::Refused("planned".into())) })
}

impl Transport for Gate {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        if self.fails() {
            return failed();
        }
        self.0.get(key, range)
    }
    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        self.0.head(key)
    }
    fn put(&self, key: &ObjectKey, body: Bytes, c: PutCondition) -> Attempt<Version> {
        if self.fails() {
            return failed();
        }
        self.0.put(key, body, c)
    }
    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        if self.fails() {
            return failed();
        }
        self.0.delete(key)
    }
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        self.0.list(prefix, after)
    }
}

/// A millisecond on the runtime's clock too, by which a failed request is tried again: a history
/// is then the same however fast the machine.
async fn tick() {
    tokio::time::advance(Duration::from_millis(1)).await;
}

/// How long a folder waits after the first failure of work on indexes, in milliseconds.
const RETRY: u64 = 10_000;

type Work = Pin<Box<dyn Future<Output = ()>>>;

/// What a node does beside its log: the work on files, again and again.
struct Upkeep {
    work: Option<Work>,
    /// When it begins next, in milliseconds.
    at: u64,
}

pub struct World {
    pub w: cluster::World,
    services: Arc<Mutex<BTreeMap<NodeId, Service>>>,
    /// The version of each index there is to be, and how often that changed.
    wanted: BTreeMap<u64, u32>,
    changes: u64,
    /// The last leader and term that heard of it.
    told: Option<(NodeId, u64, u64)>,
    upkeep: BTreeMap<(NodeId, u64), Upkeep>,
    /// Commits on their way.
    pub flying: Vec<(NodeId, Work)>,
    /// Crashed nodes, or ones cut off, and when they are back.
    pub away: BTreeMap<NodeId, u64>,
    failing: Arc<AtomicBool>,
    /// When the object store is well again, and when the database's key is back.
    well: u64,
    granted: Option<u64>,
    /// Until when work on indexes that failed may wait to be tried again.
    waits: u64,
    pub rng: Rng,
}

/// How a search went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// What a scan finds.
    Right,
    /// The index does not serve now.
    Refused,
    /// So too, while what failed for want of the object store or the key waits to be tried again.
    Waits,
    /// The transaction, its leader or its rows are of no use any more.
    Over,
}

fn settings() -> Settings {
    Settings {
        memory: 256 << 20,
        pages: None,
        idle: Duration::from_secs(3),
        build: 4 << 10,
        fanout: 3,
        piece: 100,
        ..Settings::default()
    }
}

impl World {
    pub fn new(seed: u64) -> Self {
        let mut w = cluster::World::new(seed, 3, 2);
        let mut cell = Cell::default();
        cell.span_bytes = 256 << 20;
        let failing = Arc::new(AtomicBool::new(false));
        let gate = Gate(
            cell.objects.clone(),
            failing.clone(),
            Mutex::new(Rng(seed | 1)),
        );
        cell.endpoint = Some(Arc::new(gate));
        let services = Arc::new(Mutex::new(BTreeMap::new()));
        let all = Arc::clone(&services);
        cell.equip = Some(Arc::new(move |shared| {
            let s = Service::new(
                shared.storage.cache.clone(),
                shared.storage.keys.clone(),
                shared.mac.clone(),
                Arc::new(NoTasks),
                Arc::new(Same),
                settings(),
            );
            let mut all = all.lock().unwrap();
            // Its groups are one process: the service of the first is not used.
            all.insert(shared.node, s.clone());
            shared.indexes = Some(Arc::new(move |bucket| s.indexes(bucket)));
        }));
        w.cell = Some(cell);
        w.settings.txn.fold_bytes = 1 << 10;
        // Only the home group has indexed rows; started first, its service is replaced: see `equip`.
        w.groups.reverse();
        let (w, _) = spanning::begun(w);
        World {
            w,
            services,
            wanted: BTreeMap::new(),
            changes: 0,
            told: None,
            upkeep: BTreeMap::new(),
            flying: Vec::new(),
            away: BTreeMap::new(),
            failing,
            well: 0,
            granted: None,
            waits: 0,
            rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        }
    }

    /// There are to be these indexes: whoever leads hears of it with the next statement.
    pub fn wants(&mut self, of: &BTreeMap<u64, u32>) {
        self.wanted = of.clone();
        self.changes += 1;
    }

    /// What a statement on `node` does first.
    pub fn tell(&mut self, node: NodeId) {
        let store = self.w.store(node, HOME);
        let Some((term, _)) = store.in_this_term() else {
            return;
        };
        let now = Some((node, term, self.changes));
        if self.told != now {
            self.told = now;
            let about = |(id, v): (&u64, &u32)| (*id, v.to_be_bytes().into());
            let handover = Handover {
                term,
                version: self.changes,
                indexes: self.wanted.iter().map(about).collect(),
            };
            let service = self.services.lock().unwrap()[&node].clone();
            service.hand_over(BUCKET, DB, handover);
        }
    }

    /// One millisecond on every node.
    pub fn step(&mut self) {
        self.w.step();
        let now = self.w.time.ms();
        self.failing.store(now < self.well, Ordering::Relaxed);
        if self.granted.is_some_and(|at| at <= now) {
            self.granted = None;
            self.w.cell.as_ref().unwrap().keys.grant(DB);
        }
        let back: Vec<_> = self.away.extract_if(.., |_, at| *at <= now).collect();
        for (id, _) in back {
            self.w.net.lock().unwrap().alone.remove(&id);
            if self.w.nodes[&id].store.is_none() {
                self.w.start(id);
            }
        }
        let mut cx = Context::from_waker(Waker::noop());
        for id in 1..=3 {
            if !self.w.is_up(id) {
                continue;
            }
            for group in 1..=2 {
                let u = self
                    .upkeep
                    .entry((id, group))
                    .or_insert(Upkeep { work: None, at: 0 });
                if u.work.is_none() && u.at <= now {
                    let store = self.w.store(id, group);
                    u.work = Some(Box::pin(async move {
                        // What fails is tried again.
                        let _ = store.maintain().await;
                    }));
                }
                if let Some(work) = &mut u.work
                    && work.as_mut().poll(&mut cx).is_ready()
                {
                    *u = Upkeep {
                        work: None,
                        at: now + 5 + self.rng.next(60),
                    };
                }
            }
        }
        self.flying
            .retain_mut(|(_, f)| f.as_mut().poll(&mut cx).is_pending());
    }

    pub async fn run(&mut self, ms: u64) {
        for _ in 0..ms {
            self.step();
            tick().await;
        }
    }

    /// What `f` gives, if it does before long.
    pub async fn until<T>(&mut self, f: impl Future<Output = T>) -> Option<T> {
        let mut f = std::pin::pin!(f);
        for _ in 0..3_000 {
            tokio::select! {
                biased;
                r = &mut f => return Some(r),
                () = tick() => self.step(),
            }
        }
        None
    }

    /// Who serves the home group.
    pub fn leader(&self) -> Option<NodeId> {
        let cut: BTreeSet<_> = self.away.keys().collect();
        self.w
            .serving(HOME)
            .into_iter()
            .find(|id| !cut.contains(id))
    }

    /// The node loses power, or everyone it knew, for `ms`.
    pub fn lose(&mut self, id: NodeId, crash: bool, ms: u64) {
        if crash {
            self.upkeep.retain(|(node, _), _| *node != id);
            self.flying.retain(|(node, _)| *node != id);
            self.services.lock().unwrap().remove(&id);
            self.w.crash(id);
        } else {
            self.w.net.lock().unwrap().alone.insert(id);
        }
        self.away.insert(id, self.w.time.ms() + ms);
    }

    /// The object store fails one request in three for `ms`.
    pub fn fail(&mut self, ms: u64) {
        self.well = self.w.time.ms() + ms;
        self.waits = self.waits.max(self.well + RETRY);
    }

    /// The database's key is revoked for `ms`.
    pub fn revoke(&mut self, ms: u64) {
        let granted = self.w.time.ms() + ms;
        self.granted = Some(granted);
        self.waits = self.waits.max(granted + RETRY);
        let cell = self.w.cell.as_ref().unwrap();
        cell.keys.revoke(DB);
        for cache in &cell.caches {
            cache.revoke(DB);
        }
    }

    /// Searches the index `id` as `txn` sees the table, and scans that.
    pub async fn search(&mut self, node: NodeId, txn: &Txn, view: View, id: u64) -> Found {
        let store = self.w.store(node, HOME);
        let service = self.services.lock().unwrap()[&node].clone();
        let refused = match self.w.time.ms() < self.waits {
            true => Found::Waits,
            false => Found::Refused,
        };
        let at = range().start;
        // It stops now and then, wherever it is, and is asked again.
        let stops = Mutex::new(Rng(self.rng.next(u64::MAX) | 1));
        let stop = || stops.lock().unwrap().one_in(4);
        let asked = async {
            txn.read_index(view, &range(), None)
                .await
                .map_err(|_| Found::Over)?;
            loop {
                let asked = service.reader(&store, (BUCKET, &at), index(id), &stop);
                match asked.await {
                    Ok(index) => return Ok(index),
                    Err(IndexError::Stopped) => {}
                    Err(IndexError::Refused(_)) => return Err(refused),
                    Err(_) => return Err(Found::Over),
                }
            }
        };
        let index = match self.until(asked).await {
            Some(Ok(index)) => index,
            Some(Err(found)) => return found,
            None => return Found::Over,
        };
        // Whatever is committed from here on neither may see.
        let ms = self.rng.next(20);
        self.run(ms).await;
        let Some(Ok(rows)) = self.until(scan(txn, view)).await else {
            return Found::Over;
        };
        let rng = &mut self.rng;
        match index.search(view.ts().as_u64(), |s| Ok(compare(s, &rows, false, rng))) {
            Ok(Ok(())) => Found::Right,
            Ok(Err(e)) => panic!("index {id} at {:?}: {e}", view.ts()),
            Err(IndexError::Refused(_)) => refused,
            Err(_) => Found::Over,
        }
    }
}

/// The table as `view` sees it.
async fn scan(txn: &Txn, view: View) -> Result<Rows, StoreError> {
    let (mut rows, mut chunk) = (Rows::new(), Chunk::new());
    let KeyRange { start, end } = range();
    let end = end.unwrap();
    loop {
        let bounds = (Included(&start[..]), Excluded(&end[..]));
        txn.scan(view, bounds.0, bounds.1, &mut chunk).await?;
        for i in 0..chunk.len() {
            let (key, value) = chunk.row(i);
            rows.insert(number(key), row(value));
        }
        if !chunk.more() {
            return Ok(rows);
        }
    }
}
