//! Buckets that several instances serve: logs, rows, sets and the store. Nothing here is concurrent.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use pscale_blob::{Faults, MemStore, VirtualTime, block_on};
use pscale_cache::Cache;
use pscale_search::set::IndexKey;
use pscale_search::{
    Files, IndexError, IndexSet, Limits, Memory, Pages, Refused, Room, SearchIndex, State,
};

use crate::common::TestKeys;
use crate::node::{Fetcher, cache};
use crate::rows::{Rng, Row, Rows, change, compare, define};
use crate::steps::{Fault, Work};

/// Two databases, so that one can be revoked.
pub const INDEXES: [IndexKey; 2] = [(1, 10), (2, 20)];
pub const KEYS: u64 = 40;
const MEMORY: usize = 64 << 20;

/// Rows by key: written, or deleted.
pub type Changes = Vec<(u64, Option<Row>)>;
/// Every version of every row, by key, and when it was written.
pub type Versions = BTreeMap<u64, Changes>;

#[derive(Clone)]
pub enum Entry {
    Commit { ts: u64, of: [Changes; 2] },
    Freeze,
}

/// An index open on an instance.
pub struct Slot {
    pub index: SearchIndex,
    /// The log entries it has.
    pub applied: u64,
    /// The last commit it has.
    pub ts: u64,
    /// Planted: up to here it gets the commits without their changes.
    forgets: u64,
    /// The highest that it wrote anything under.
    pub horizon: u64,
}

pub struct Instance {
    pub cache: Cache,
    /// By bucket and index.
    pub slots: BTreeMap<(u64, usize), Slot>,
    pub memory: [Memory; 2],
    /// What its searches have by page, if the world is a wide one.
    pub pages: [Option<Pages>; 2],
    /// Takes most of the memory while it is there.
    pub squeeze: Vec<pscale_search::memory::Held>,
}

pub struct Bucket {
    pub log: Vec<Entry>,
    pub set: IndexSet,
    /// Goes up with each edit: an edit made of an older one is refused.
    pub version: u64,
    /// The keys it is for.
    pub keys: std::ops::Range<u64>,
    /// The last commit before its log.
    pub before: u64,
}

pub struct World {
    pub rng: Rng,
    /// Whether rows are so large that every other instance reads their segments by page.
    pub wide: bool,
    pub time: VirtualTime,
    pub store: MemStore,
    pub keys: Arc<TestKeys>,
    /// Every version of every row, by index and key.
    pub rows: [Versions; 2],
    pub ts: u64,
    pub buckets: BTreeMap<u64, Bucket>,
    pub instances: Vec<Instance>,
    pub revoked: [bool; 2],
    pub ever_revoked: bool,
    pub faulty: bool,
    pub work: Vec<Work>,
    pub packs: u32,
    /// What each pack's writer wrote.
    pub written: BTreeMap<pscale_search::PackRef, bytes::Bytes>,
    pub planted: Option<Fault>,
    pub searches: u64,
    /// The most pages that had to go for others in one database of one instance.
    pub evicted: u64,
    /// Searches that were refused, by reason.
    pub refused: BTreeMap<String, u64>,
}

/// Whether a run tells what it does.
fn tracing() -> bool {
    std::env::var_os("PSCALE_SEARCH_TRACE").is_some()
}

impl World {
    pub fn new(seed: u64) -> Self {
        Self::of(seed, false)
    }

    pub fn of(seed: u64, wide: bool) -> Self {
        let time = VirtualTime::new();
        let store = MemStore::new(Arc::new(time.clone()), seed);
        let mut set = IndexSet::new(7, 0);
        for key in INDEXES {
            let build = set.create(key, b"1", 0, 0).unwrap();
            set.complete(key, build, vec![]).unwrap();
        }
        let bucket = Bucket {
            log: Vec::new(),
            set,
            version: 0,
            keys: 0..KEYS,
            before: 0,
        };
        let mut world = World {
            rng: Rng(seed * 0x9E37_79B9 + 1),
            instances: Vec::new(),
            wide,
            time,
            store,
            keys: Arc::new(TestKeys::with_seed(seed)),
            rows: Default::default(),
            ts: 0,
            buckets: BTreeMap::from([(7, bucket)]),
            revoked: [false; 2],
            ever_revoked: false,
            faulty: false,
            work: Vec::new(),
            packs: 0,
            written: BTreeMap::new(),
            planted: None,
            searches: 0,
            evicted: 0,
            refused: BTreeMap::new(),
        };
        for _ in 0..3 {
            let instance = world.instance();
            world.instances.push(instance);
        }
        world
    }

    fn instance(&mut self) -> Instance {
        Instance {
            cache: cache(&self.time, &self.store, self.rng.next(1 << 40), 2 << 20),
            slots: BTreeMap::new(),
            memory: std::array::from_fn(|_| Memory::new(MEMORY)),
            pages: [None, None],
            squeeze: Vec::new(),
        }
    }

    pub fn trace(&self, what: impl FnOnce() -> String) {
        if tracing() {
            crate::say(&what());
        }
    }

    /// While tracing, looks at everything after each step.
    pub fn audit(&mut self) -> Result<(), String> {
        if !tracing() {
            return Ok(());
        }
        let slots = self.instances.iter().enumerate();
        let slots = slots.flat_map(|(i, x)| x.slots.keys().map(move |(b, n)| (*b, i, *n)));
        let rng = self.rng.0;
        for (b, i, n) in slots.collect::<Vec<_>>() {
            for back in 0..4 {
                self.search_at(b, i, n, back)?;
            }
        }
        self.rng.0 = rng;
        Ok(())
    }

    pub fn commit(&mut self) {
        self.ts += 1;
        let ts = self.ts;
        let mut of: [Changes; 2] = Default::default();
        for (changes, rows) in of.iter_mut().zip(&mut self.rows) {
            for _ in 0..self.rng.next(5) {
                let key = self.rng.next(KEYS);
                if changes.iter().all(|(k, _)| *k != key) {
                    let row = (!self.rng.one_in(4)).then(|| Row::random(&mut self.rng));
                    let wide = self.wide;
                    let row = row.map(|row| Row { wide, ..row });
                    rows.entry(key).or_default().push((ts, row.clone()));
                    changes.push((key, row));
                }
            }
        }
        for bucket in self.buckets.values_mut() {
            bucket.log.push(Entry::Commit { ts, of: of.clone() });
        }
    }

    /// What a reader at `ts` sees of the keys in `keys`, and when each was written.
    pub fn rows_at(
        &self,
        n: usize,
        ts: u64,
        keys: &std::ops::Range<u64>,
    ) -> BTreeMap<u64, (u64, Row)> {
        let at = |(k, versions): (&u64, &Vec<(u64, Option<Row>)>)| {
            let (began, row) = versions.iter().rev().find(|(t, _)| *t <= ts)?;
            Some((*k, (*began, row.clone()?)))
        };
        self.rows[n].range(keys.clone()).filter_map(at).collect()
    }

    /// Whether an operation of instance `i` on index `n` may fail.
    pub fn excused(&self, i: usize, n: usize) -> bool {
        self.faulty || self.revoked[n] || !self.instances[i].squeeze.is_empty()
    }

    pub fn room(&self, i: usize, n: usize) -> Room {
        let instance = &self.instances[i];
        Room::new(&instance.cache, INDEXES[n].0, &instance.memory[n])
    }

    /// Pages for `room`, of an instance: fewer than a segment has.
    pub fn some_pages(&self, cache: &Cache, room: &Room) -> Result<Option<Pages>, IndexError> {
        let limits = Limits {
            bytes: 4 * pscale_pager::PAGE,
            wait: Duration::from_secs(60),
            retry: Duration::ZERO,
        };
        let tasks = Arc::new(Fetcher::new(&self.time));
        Ok(Pages::new(cache, room, tasks, limits)?)
    }

    /// Where instance `i` has index `n`.
    pub fn files(&mut self, i: usize, n: usize) -> Result<Files, IndexError> {
        let room = self.room(i, n);
        if !self.wide || i % 2 == 1 {
            return Ok(Files::from(&room));
        }
        // Those from before a revoke stay closed.
        let old = self.instances[i].pages[n].take();
        let pages = match old.filter(|p| p.check().is_ok()) {
            Some(pages) => Some(pages),
            None => self.some_pages(&self.instances[i].cache, &room)?,
        };
        let files = pages.as_ref().map_or(Files::from(&room), Files::from);
        self.instances[i].pages[n] = pages;
        Ok(files)
    }

    fn open(&mut self, b: u64, i: usize, n: usize) -> bool {
        let files = match self.files(i, n) {
            Ok(files) => files,
            Err(e) => {
                assert!(self.excused(i, n), "instance {i} has no pages: {e:?}");
                return false;
            }
        };
        let bucket = &self.buckets[&b];
        let Some(index) = bucket
            .set
            .get(INDEXES[n])
            .filter(|x| x.state != State::Invalid)
        else {
            return false;
        };
        let def = define(self.wide);
        let cache = &self.instances[i].cache;
        let opened = SearchIndex::open(cache, &*self.keys, &files, &def, &bucket.set, INDEXES[n]);
        match block_on(&self.time, opened) {
            Ok(opened) => {
                let applied = index.reached;
                let had = bucket.log[..applied as usize].iter().rev();
                let ts = had.filter_map(|e| match e {
                    Entry::Commit { ts, .. } => Some(*ts),
                    Entry::Freeze => None,
                });
                let slot = Slot {
                    index: opened,
                    applied,
                    ts: ts.max().unwrap_or(bucket.before),
                    forgets: match index.state {
                        State::Building if self.planted == Some(Fault::BuildForgetsChanges) => {
                            bucket.log.len() as u64
                        }
                        _ => 0,
                    },
                    horizon: 0,
                };
                self.instances[i].slots.insert((b, n), slot);
                true
            }
            Err(e) => {
                assert!(self.excused(i, n), "instance {i} opens index {n}: {e:?}");
                false
            }
        }
    }

    /// Drops an index that is lost. `e` must have an excuse, unless the set went on.
    fn lost(&mut self, b: u64, i: usize, n: usize, e: &IndexError) {
        let stale = matches!(e, IndexError::Stale(_));
        // One that was closed by a revoke stays so after the grant.
        let closed = matches!(e, IndexError::Refused(Refused::Revoked)) && self.ever_revoked;
        assert!(
            stale || closed || self.excused(i, n),
            "instance {i}, index {n}: {e:?}"
        );
        self.instances[i].slots.remove(&(b, n));
    }

    /// Gives `most` entries of the log at most to one index of an instance, opened if need be.
    /// Whether it has all of them now.
    pub fn pump(&mut self, b: u64, i: usize, n: usize, most: usize) -> bool {
        let at = (b, n);
        if !self.instances[i].slots.contains_key(&at) && !self.open(b, i, n) {
            return false;
        }
        for _ in 0..most {
            let slot = self.instances[i].slots.get_mut(&at).unwrap();
            let Some(entry) = self.buckets[&b].log.get(slot.applied as usize) else {
                break;
            };
            slot.applied += 1;
            let done = match entry {
                Entry::Commit { ts, of } => {
                    if tracing() {
                        let keys: Vec<_> = of[n].iter().map(|(k, r)| (k, r.is_some())).collect();
                        crate::say(&format!("  i{i} n{n} applies {ts} {keys:?}"));
                    }
                    slot.ts = *ts;
                    let of = match slot.applied <= slot.forgets {
                        true => &[][..],
                        false => &of[n],
                    };
                    slot.index.apply(*ts, of.iter().map(change).collect())
                }
                Entry::Freeze => slot.index.freeze(slot.applied),
            };
            if let Err(e) = done {
                if self.planted == Some(Fault::AppliesWhileBehind) {
                    // Opened again, it goes on with the next commit.
                    let (next, ts) = (slot.applied, slot.ts);
                    self.instances[i].slots.remove(&at);
                    if self.open(b, i, n) {
                        let slot = self.instances[i].slots.get_mut(&at).unwrap();
                        (slot.applied, slot.ts) = (next, ts);
                        slot.index.caught_up();
                    }
                    return false;
                }
                self.lost(b, i, n, &e);
                return false;
            }
        }
        let slot = &self.instances[i].slots[&at];
        let all = slot.applied as usize == self.buckets[&b].log.len();
        if all {
            slot.index.caught_up();
        }
        all
    }

    /// Has one index of an instance take over the set as it is.
    pub fn follow(&mut self, b: u64, i: usize, n: usize) {
        let bucket = &self.buckets[&b];
        let Some(slot) = self.instances[i].slots.get(&(b, n)) else {
            return;
        };
        if slot.applied < bucket.set.position() && !self.pump(b, i, n, usize::MAX) {
            return;
        }
        let (bucket, instance) = (&self.buckets[&b], &mut self.instances[i]);
        let slot = &instance.slots[&(b, n)];
        let followed = slot.index.follow(&instance.cache, &*self.keys, &bucket.set);
        match block_on(&self.time, followed) {
            Ok(()) => {}
            Err(IndexError::Refused(Refused::Invalid)) => {
                instance.slots.remove(&(b, n));
            }
            Err(e) => self.lost(b, i, n, &e),
        }
    }

    /// One search of an instance: right, or refused for a reason.
    pub fn search(&mut self, b: u64, i: usize, n: usize) -> Result<(), String> {
        // An instance opens again soon what it lost.
        if !self.serves(b, i, n) && !self.rng.one_in(4) {
            self.pump(b, i, n, usize::MAX);
        }
        let back = self.rng.next(4);
        self.search_at(b, i, n, back)
    }

    /// A search of the state `back` commits ago.
    pub fn search_at(&mut self, b: u64, i: usize, n: usize, back: u64) -> Result<(), String> {
        self.searches += 1;
        let Some(slot) = self.instances[i].slots.get(&(b, n)) else {
            *self.refused.entry("not open".into()).or_default() += 1;
            return Ok(());
        };
        let ts = slot.ts - back.min(slot.ts);
        let rows = self.rows_at(n, ts, &self.buckets[&b].keys);
        let rows: Rows = rows.into_iter().map(|(k, (_, row))| (k, row)).collect();
        let (rng, wide) = (&mut self.rng, self.wide);
        let found = slot.index.search(ts, |s| Ok(compare(s, &rows, wide, rng)));
        // Time is for one thread to drive: what was announced and not read comes before all else.
        if let Some(pages) = &self.instances[i].pages[n] {
            while pages.usage().fetching > 0 {
                thread::yield_now();
            }
            self.evicted = self.evicted.max(pages.usage().evicted);
        }
        let why = match found {
            Ok(right) => {
                return right
                    .map_err(|e| format!("wrong answer: instance {i}, index {n} at {ts}: {e}"));
            }
            Err(IndexError::Refused(why)) => why,
            Err(IndexError::Storage(_)) if self.wide && self.excused(i, n) => {
                *self.refused.entry("not read".into()).or_default() += 1;
                return Ok(());
            }
            Err(e) => panic!("instance {i}, index {n} at {ts}: {e:?}"),
        };
        *self.refused.entry(format!("{why:?}")).or_default() += 1;
        let bucket = &self.buckets[&b];
        let log = bucket.log.len() as u64;
        let horizon = bucket.set.get(INDEXES[n]).map_or(u64::MAX, |x| x.horizon);
        assert!(
            match why {
                Refused::TooOld => ts < horizon.max(slot.horizon),
                Refused::CatchingUp => slot.applied < log,
                // One that was closed stays so after the grant.
                Refused::Revoked => self.ever_revoked,
                Refused::Building => slot.index.state() == Err(Refused::Building),
                Refused::Behind | Refused::Invalid => false,
            },
            "instance {i}, index {n} at {ts}: {why:?}, the set's horizon is {horizon}"
        );
        Ok(())
    }

    pub fn serves(&self, b: u64, i: usize, n: usize) -> bool {
        let slot = self.instances[i].slots.get(&(b, n));
        slot.is_some_and(|s| s.index.state().is_ok())
    }

    pub fn restart(&mut self, i: usize) {
        self.work.retain(|w| w.by != i);
        self.instances[i] = self.instance();
    }

    /// Takes one database's key away from every instance, or gives it back.
    pub fn revoke(&mut self, n: usize, revoked: bool) {
        self.revoked[n] = revoked;
        self.ever_revoked |= revoked;
        let db = INDEXES[n].0;
        if !revoked {
            self.keys.grant(db);
            return;
        }
        self.keys.revoke(db);
        for instance in &mut self.instances {
            let _ = instance.cache.revoke(db);
            for ((_, m), slot) in &instance.slots {
                if *m == n {
                    slot.index.revoke();
                }
            }
        }
    }

    pub fn store_faults(&mut self, faults: Faults) {
        self.faulty = faults.server_error > 0.0;
        self.store.set_faults(faults);
    }

    /// Leaves little of an instance's memory, or gives it back.
    pub fn squeeze(&mut self, i: usize) {
        let instance = &mut self.instances[i];
        if !instance.squeeze.is_empty() {
            instance.squeeze.clear();
            return;
        }
        for memory in &instance.memory {
            let left = (self.rng.next(3 << 20)) as usize;
            let most = MEMORY - memory.used();
            instance
                .squeeze
                .push(memory.hold(most.saturating_sub(left)).unwrap());
        }
    }
}
