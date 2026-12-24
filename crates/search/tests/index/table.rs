//! A bucket with one index that several instances have open, for tests that run them side by side.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};
use std::thread;

use pscale_blob::block_on;
use pscale_cache::Cache;
use pscale_pager::Usage;
use pscale_search::open::keep;
use pscale_search::{
    Definition, Files, IndexError, IndexSet, Memory, PackRef, PackWriter, Pages, Room, SearchIndex,
    State,
};

use crate::node::cache;
use crate::rows::{Rng, Row, Rows, change, compare, define};
use crate::world::{Changes, INDEXES, KEYS, Versions, World};

pub const KEY: (u64, u64) = INDEXES[0];

enum Entry {
    Commit(u64, Changes),
    Freeze,
}

pub struct Shared {
    pub set: IndexSet,
    log: Vec<Entry>,
    pub rows: Versions,
    pub ts: u64,
    packs: u32,
    /// The set after each edit.
    pub sets: Vec<IndexSet>,
}

/// A bucket with one index, that several instances have open.
pub struct Table {
    pub world: World,
    pub definition: Definition,
    shared: Mutex<Shared>,
}

/// An instance's, and the memory it has.
pub struct Mine {
    pub index: SearchIndex,
    pub memory: Memory,
    /// Of a wide table's.
    pub pages: Option<Pages>,
}

impl Mine {
    /// What was read by page, once no fetch is under way.
    pub fn usage(&self) -> Usage {
        let pages = self.pages.as_ref().unwrap();
        while pages.usage().fetching > 0 {
            thread::yield_now();
        }
        pages.usage()
    }
}

impl Table {
    pub fn new(definition: Definition) -> Self {
        Self::of(World::new(11), definition)
    }

    /// One whose rows are wide: its instances read segments by page.
    pub fn wide() -> Self {
        Self::wide_with(define(true))
    }

    pub fn wide_with(definition: Definition) -> Self {
        let mut world = World::of(11, true);
        for (n, i) in (0..).zip(&mut world.instances) {
            // One that has room for all of it.
            i.cache = cache(&world.time, &world.store, n, 64 << 20);
        }
        Self::of(world, definition)
    }

    fn of(world: World, definition: Definition) -> Self {
        let mut set = IndexSet::new(7, 0);
        let build = set.create(KEY, b"1", 0, 0).unwrap();
        set.complete(KEY, build, vec![]).unwrap();
        let shared = Shared {
            set,
            log: Vec::new(),
            rows: BTreeMap::new(),
            ts: 0,
            packs: 0,
            sets: Vec::new(),
        };
        Table {
            world,
            definition,
            shared: Mutex::new(shared),
        }
    }

    pub fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    pub fn set(&self) -> IndexSet {
        self.shared().set.clone()
    }

    pub fn room(&self, i: usize, memory: &Memory) -> Room {
        Room::new(&self.world.instances[i].cache, KEY.0, memory)
    }

    /// Opens the index of `set` on instance `i`, and gives it the log.
    pub fn open(&self, i: usize, set: &IndexSet) -> Mine {
        self.open_in(&self.world.instances[i].cache, set)
    }

    /// The same with another cache.
    pub fn open_in(&self, cache: &Cache, set: &IndexSet) -> Mine {
        let memory = Memory::new(64 << 20);
        let (w, room) = (&self.world, Room::new(cache, KEY.0, &memory));
        let pages = w.wide.then(|| w.some_pages(cache, &room).unwrap());
        let pages = pages.flatten();
        let files = pages.as_ref().map_or(Files::from(&room), Files::from);
        let of = &self.definition;
        let index = SearchIndex::open(cache, &*w.keys, &files, of, set, KEY);
        let index = block_on(&w.time, index).unwrap();
        let reached = set.get(KEY).unwrap().reached;
        for (at, entry) in (1..).zip(&self.shared().log).skip(reached as usize) {
            match entry {
                Entry::Commit(ts, rows) => index.apply(*ts, rows.iter().map(change).collect()),
                Entry::Freeze => index.freeze(at),
            }
            .unwrap();
        }
        index.caught_up();
        Mine {
            index,
            memory,
            pages,
        }
    }

    /// One commit, which each of `on` gets.
    pub fn commit(&self, on: &[&Mine], rng: &mut Rng) -> u64 {
        let mut shared = self.shared();
        shared.ts += 1;
        let ts = shared.ts;
        let keys: BTreeSet<u64> = (0..=rng.next(5)).map(|_| rng.next(KEYS)).collect();
        let wide = self.world.wide;
        let random = |rng: &mut Rng| Row {
            wide,
            ..Row::random(rng)
        };
        let row = |k| (k, (!rng.one_in(3)).then(|| random(rng)));
        let rows: Vec<_> = keys.into_iter().map(row).collect();
        for (key, row) in &rows {
            let versions = shared.rows.entry(*key).or_default();
            versions.push((ts, row.clone()));
        }
        let changes = || rows.iter().map(change).collect();
        let changes: Vec<_> = on.iter().map(|_| changes()).collect();
        shared.log.push(Entry::Commit(ts, rows));
        drop(shared);
        for (on, changes) in on.iter().zip(changes) {
            on.index.apply(ts, changes).unwrap();
        }
        ts
    }

    /// Ends a window. Where.
    pub fn freeze(&self, on: &[&Mine]) -> u64 {
        let mut shared = self.shared();
        shared.log.push(Entry::Freeze);
        let position = shared.log.len() as u64;
        drop(shared);
        for on in on {
            on.index.freeze(position).unwrap();
        }
        position
    }

    /// Has `write` fill a pack, puts it and edits the set. Whether the set took it.
    pub fn edit<T>(
        &self,
        i: usize,
        write: impl FnOnce(&mut PackWriter<'_>) -> Result<T, IndexError>,
        edit: impl FnOnce(&mut IndexSet, T) -> bool,
    ) -> Result<bool, IndexError> {
        let name = {
            let mut shared = self.shared();
            shared.packs += 1;
            PackRef::new(7, 1, 1, shared.packs)
        };
        let w = &self.world;
        let mut pack = PackWriter::new(name, &*w.keys, vec![]).with_whole_max(w.whole_max());
        let written = write(&mut pack)?;
        let pack = pack.finish();
        if let Some(pack) = &pack {
            block_on(&w.time, pack.put(w.instances[i].cache.blob())).unwrap();
        }
        let mut shared = self.shared();
        let took = edit(&mut shared.set, written);
        if took {
            let set = shared.set.clone();
            if let Some(pack) = &pack {
                let placed = set.get(KEY).unwrap().segments.iter().map(|s| s.at);
                let placed: Vec<_> = placed.filter(|at| at.pack == name).collect();
                keep(&w.instances[i].cache, pack, &placed);
            }
            shared.sets.push(set);
        }
        Ok(took)
    }

    /// What `mine` seals up to `position` goes in the set, or into it as an index that is behind.
    pub fn fold(
        &self,
        i: usize,
        mine: &Mine,
        position: u64,
        horizon: u64,
    ) -> Result<bool, IndexError> {
        let write = |pack: &mut PackWriter<'_>| {
            mine.index.seal(position, horizon)?;
            mine.index.add_to(pack, position)
        };
        self.edit(i, write, |set, seal| match set.get(KEY).unwrap().behind {
            true => set.catch_up(KEY, seal).is_ok(),
            false => set.fold(position, [(KEY, seal)].into()).is_ok(),
        })
    }

    /// Merges the segments `of` those that `mine` has.
    pub fn merge(
        &self,
        i: usize,
        mine: &Mine,
        of: std::ops::Range<usize>,
        horizon: u64,
    ) -> Result<(), IndexError> {
        let w = &self.world;
        let sources = mine.index.sources(&w.instances[i].cache, &*w.keys, of);
        mine.index.merge(block_on(&w.time, sources)?, horizon)
    }

    /// The last merge of `mine` goes in the set, unless that went on.
    pub fn add_merged(&self, i: usize, mine: &Mine) -> Result<bool, IndexError> {
        let write = |pack: &mut PackWriter<'_>| mine.index.add_merged(pack);
        self.edit(i, write, |set, merge| {
            merge.is_some_and(|merge| set.merge(KEY, &merge).is_ok())
        })
    }

    pub fn follow(&self, i: usize, mine: &Mine) -> Result<(), IndexError> {
        let (w, set) = (&self.world, self.set());
        let followed = mine.index.follow(&w.instances[i].cache, &*w.keys, &set);
        block_on(&w.time, followed)
    }

    /// Whether `mine` finds what a reader at `ts` sees, or why it is refused.
    pub fn check(&self, mine: &Mine, ts: u64, rng: &mut Rng) -> Result<(), IndexError> {
        let rows: Rows = {
            let shared = self.shared();
            let at = |(k, versions): (&u64, &Changes)| {
                let (_, row) = versions.iter().rev().find(|(t, _)| *t <= ts)?;
                Some((*k, row.clone()?))
            };
            shared.rows.iter().filter_map(at).collect()
        };
        let found = mine
            .index
            .search(ts, |s| Ok(compare(s, &rows, self.world.wide, rng)))?;
        found.unwrap_or_else(|e| panic!("wrong answer at {ts}: {e}"));
        Ok(())
    }

    /// Every set there was gives an index that is right, now and at the oldest snapshot it serves.
    pub fn check_sets(&self, rng: &mut Rng) {
        let (sets, ts) = {
            let shared = self.shared();
            (shared.sets.clone(), shared.ts)
        };
        for set in sets {
            let index = set.get(KEY).unwrap();
            if index.state == State::Ready {
                let mine = self.open(2, &set);
                self.check(&mine, ts, rng).unwrap();
                self.check(&mine, index.horizon, rng).unwrap();
            }
        }
    }
}
