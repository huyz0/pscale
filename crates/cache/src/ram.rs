//! The RAM tier: S3-FIFO by bytes, for blocks and for the index and filter partitions that find them.
//!
//! S3-FIFO (Yang et al., SOSP 2023): a new block enters a small FIFO holding 10% of the bytes.
//! If it is read again before it leaves, it moves to the main FIFO; if not, it is dropped and
//! its hash goes to a ghost list, and a block whose hash is in the ghost list goes straight to
//! main when it returns. Main is a FIFO with reinsertion: a block read since it was last at the
//! head gets another lap. One-hit blocks never evict blocks that were read twice, so
//! partitions, which the reads of many blocks share, need no part of their own (decision OQ-111).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use bytes::Bytes;
use hashbrown::HashTable;
use pscale_blob::ObjectKey;

use crate::{BlockKey, CacheClass, PAGE};

/// Bytes charged per entry beyond its body: key, slot, table and queue overhead.
pub const ENTRY_OVERHEAD: usize = 128;
const MAX_FREQ: u8 = 3;
const NO_OWNER: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Queue {
    Small,
    Main,
}

struct Slot {
    key: BlockKey,
    hash: u64,
    bytes: Bytes,
    freq: u8,
    /// The database a decoded entry in managed pages belongs to.
    owner: Option<u64>,
    queue: Queue,
}

impl Slot {
    /// Bytes charged: a decoded entry by the whole pages it holds.
    fn charge(&self) -> usize {
        let body = match self.owner {
            Some(_) => self.bytes.len().div_ceil(PAGE) * PAGE,
            None => self.bytes.len(),
        };
        body + self.key.object.as_str().len() + ENTRY_OVERHEAD
    }
}

/// What a revocation took out of the RAM tier.
#[derive(Default)]
pub struct Unlinked {
    /// Entries removed.
    pub entries: u64,
    /// Their bytes.
    pub bytes: u64,
    /// Their bodies, to drop (and so zero, where nothing else holds them) outside the lock.
    pub bodies: Vec<Bytes>,
}

struct Shard {
    slots: Vec<Option<Slot>>,
    /// Each slot's owning database, or `NO_OWNER`: a dense copy so a revocation scans 8 bytes a
    /// slot, not the slots themselves.
    owners: Vec<u64>,
    free: Vec<u32>,
    table: HashTable<u32>,
    small: VecDeque<u32>,
    main: VecDeque<u32>,
    ghost: VecDeque<u64>,
    ghost_set: HashTable<u64>,
    small_bytes: usize,
    main_bytes: usize,
    cap: usize,
    /// Reads answered: counted here, under the lock they hold anyway.
    hits: u64,
}

impl Shard {
    fn new(cap: usize) -> Self {
        Self {
            slots: Vec::new(),
            owners: Vec::new(),
            free: Vec::new(),
            table: HashTable::new(),
            small: VecDeque::new(),
            main: VecDeque::new(),
            ghost: VecDeque::new(),
            ghost_set: HashTable::new(),
            small_bytes: 0,
            main_bytes: 0,
            cap,
            hits: 0,
        }
    }

    fn slot(&self, id: u32) -> &Slot {
        self.slots[id as usize]
            .as_ref()
            .expect("a queued id names a live slot")
    }

    fn slot_mut(&mut self, id: u32) -> &mut Slot {
        self.slots[id as usize]
            .as_mut()
            .expect("a queued id names a live slot")
    }

    fn find(&self, key: &BlockKey, hash: u64) -> Option<u32> {
        self.find_where(hash, |k| k == key)
    }

    #[inline]
    fn find_where(&self, hash: u64, is: impl Fn(&BlockKey) -> bool) -> Option<u32> {
        let slots = &self.slots;
        self.table
            .find(hash, |id| {
                slots[*id as usize].as_ref().is_some_and(|s| is(&s.key))
            })
            .copied()
    }

    fn hit(&mut self, id: u32) -> Option<Bytes> {
        self.hits += 1;
        let slot = self.slot_mut(id);
        slot.freq = (slot.freq + 1).min(MAX_FREQ);
        Some(slot.bytes.clone())
    }

    fn remove(&mut self, id: u32) -> Slot {
        let slot = self.slots[id as usize]
            .take()
            .expect("a queued id names a live slot");
        self.owners[id as usize] = NO_OWNER;
        if let Ok(entry) = self.table.find_entry(slot.hash, |x| *x == id) {
            entry.remove();
        }
        self.free.push(id);
        slot
    }

    fn insert(
        &mut self,
        key: BlockKey,
        hash: u64,
        bytes: Bytes,
        class: CacheClass,
        owner: Option<u64>,
    ) {
        if self.find(&key, hash).is_some() {
            return;
        }
        let queue = match class {
            CacheClass::Scan => return,
            CacheClass::Data if self.take_ghost(hash) => Queue::Main,
            CacheClass::Data => Queue::Small,
        };
        let slot = Slot {
            key,
            hash,
            bytes,
            freq: 0,
            owner,
            queue,
        };
        let charge = slot.charge();
        if charge > self.cap {
            return;
        }
        let id = match self.free.pop() {
            Some(id) => {
                self.owners[id as usize] = owner.unwrap_or(NO_OWNER);
                self.slots[id as usize] = Some(slot);
                id
            }
            None => {
                self.owners.push(owner.unwrap_or(NO_OWNER));
                self.slots.push(Some(slot));
                u32::try_from(self.slots.len() - 1).expect("fewer than 2^32 entries per shard")
            }
        };
        let slots = &self.slots;
        self.table.insert_unique(hash, id, |x| {
            slots[*x as usize].as_ref().map_or(0, |s| s.hash)
        });
        match queue {
            Queue::Main => {
                self.main.push_back(id);
                self.main_bytes += charge;
                self.evict();
            }
            Queue::Small => {
                self.small.push_back(id);
                self.small_bytes += charge;
                self.evict();
            }
        }
    }

    /// Remove every entry of `db` from the table and its queue, and free its id.
    fn unlink(&mut self, db: u64, out: &mut Unlinked) {
        debug_assert_ne!(db, NO_OWNER);
        let mut gone = vec![0u64; 0];
        for id in 0..self.owners.len() {
            if self.owners[id] != db {
                continue;
            }
            if gone.is_empty() {
                gone = vec![0u64; self.owners.len().div_ceil(64)];
            }
            gone[id / 64] |= 1 << (id % 64);
            self.owners[id] = NO_OWNER;
            let slot = self.slots[id].take().expect("an owned id is live");
            let id = u32::try_from(id).expect("fewer than 2^32 entries per shard");
            if let Ok(entry) = self.table.find_entry(slot.hash, |x| *x == id) {
                entry.remove();
            }
            let charge = slot.charge();
            match slot.queue {
                Queue::Small => self.small_bytes -= charge,
                Queue::Main => self.main_bytes -= charge,
            }
            out.entries += 1;
            out.bytes += slot.bytes.len() as u64;
            out.bodies.push(slot.bytes);
            self.free.push(id);
        }
        if !gone.is_empty() {
            let live = |id: &u32| gone[*id as usize / 64] & (1 << (*id % 64)) == 0;
            self.small.retain(live);
            self.main.retain(live);
        }
    }

    fn take_ghost(&mut self, hash: u64) -> bool {
        match self.ghost_set.find_entry(hash, |h| *h == hash) {
            Ok(entry) => {
                entry.remove();
                true
            }
            Err(_) => false,
        }
    }

    fn remember(&mut self, hash: u64) {
        if self.ghost_set.find(hash, |h| *h == hash).is_none() {
            self.ghost_set.insert_unique(hash, hash, |h| *h);
            self.ghost.push_back(hash);
        }
        let cap = (self.small.len() + self.main.len()).max(64);
        while self.ghost.len() > cap {
            if let Some(old) = self.ghost.pop_front()
                && let Ok(entry) = self.ghost_set.find_entry(old, |h| *h == old)
            {
                entry.remove();
            }
        }
    }

    fn evict(&mut self) {
        while self.small_bytes + self.main_bytes > self.cap {
            if self.small_bytes > self.cap / 10 || self.main.is_empty() {
                let Some(id) = self.small.pop_front() else {
                    break;
                };
                let (charge, freq) = (self.slot(id).charge(), self.slot(id).freq);
                self.small_bytes -= charge;
                if freq > 0 {
                    let slot = self.slot_mut(id);
                    slot.freq = 0;
                    slot.queue = Queue::Main;
                    self.main.push_back(id);
                    self.main_bytes += charge;
                } else {
                    let slot = self.remove(id);
                    self.remember(slot.hash);
                }
            } else {
                let Some(id) = self.main.pop_front() else {
                    break;
                };
                if self.slot(id).freq > 0 {
                    self.slot_mut(id).freq -= 1;
                    self.main.push_back(id);
                } else {
                    let slot = self.remove(id);
                    self.main_bytes -= slot.charge();
                }
            }
        }
    }

    fn bytes(&self) -> usize {
        self.small_bytes + self.main_bytes
    }
}

/// The RAM tier, sharded by hash so readers on different cores rarely meet on a lock.
pub struct Ram {
    shards: Box<[Mutex<Shard>]>,
}

impl Ram {
    /// `bytes`, split evenly over `shards`.
    pub fn new(bytes: usize, shards: usize) -> Self {
        let n = shards.max(1);
        let shards = (0..n).map(|_| Mutex::new(Shard::new(bytes / n))).collect();
        Self { shards }
    }

    fn shard(&self, hash: u64) -> MutexGuard<'_, Shard> {
        // Bits of the hash the shard's own table does not use: it indexes by the lowest and
        // tells entries apart by the seven highest.
        let bits = (hash >> 24) & u64::from(u32::MAX);
        let i = ((bits * self.shards.len() as u64) >> 32) as usize;
        self.shards[i]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The block, counted as a hit for eviction.
    pub fn get(&self, key: &BlockKey, hash: u64) -> Option<Bytes> {
        let mut shard = self.shard(hash);
        let id = shard.find(key, hash)?;
        shard.hit(id)
    }

    /// [`Ram::get`] of a decoded range, whose key the caller need not build.
    #[inline]
    pub fn get_decoded(
        &self,
        object: &ObjectKey,
        offset: u64,
        len: u32,
        hash: u64,
    ) -> Option<Bytes> {
        let mut shard = self.shard(hash);
        let id = shard.find_where(hash, |k| {
            k.offset == offset && k.len == len && k.decoded && k.object.is(object)
        })?;
        shard.hit(id)
    }

    /// Whether the block is here, without counting a hit.
    pub fn contains(&self, key: &BlockKey, hash: u64) -> bool {
        self.shard(hash).find(key, hash).is_some()
    }

    /// Admit the block; `Scan` blocks and blocks larger than a shard are not admitted.
    pub fn insert(&self, key: BlockKey, hash: u64, bytes: Bytes, class: CacheClass) {
        self.shard(hash).insert(key, hash, bytes, class, None);
    }

    /// Admit a decoded entry of database `db`, if `still_valid` says so when checked under the
    /// shard's lock, the lock [`Ram::unlink`] sweeps under. Returns `still_valid`'s answer.
    pub fn insert_owned(
        &self,
        key: BlockKey,
        hash: u64,
        bytes: Bytes,
        class: CacheClass,
        db: u64,
        still_valid: impl FnOnce() -> bool,
    ) -> bool {
        let mut shard = self.shard(hash);
        if !still_valid() {
            return false;
        }
        shard.insert(key, hash, bytes, class, Some(db));
        true
    }

    /// Remove every decoded entry of `db`, one shard at a time.
    pub fn unlink(&self, db: u64) -> Unlinked {
        let mut out = Unlinked::default();
        for s in &self.shards {
            let mut shard = s.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            shard.unlink(db, &mut out);
        }
        out
    }

    /// Reads answered so far.
    pub fn hits(&self) -> u64 {
        let hits = |s: &Mutex<Shard>| s.lock().unwrap_or_else(|p| p.into_inner()).hits;
        self.shards.iter().map(hits).sum()
    }

    /// Bytes it holds at most.
    pub fn capacity(&self) -> usize {
        self.shards
            .iter()
            .map(|s| {
                s.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .cap
            })
            .sum()
    }

    /// Bytes charged now.
    pub fn bytes(&self) -> usize {
        let bytes = |s: &Mutex<Shard>| s.lock().unwrap_or_else(|p| p.into_inner()).bytes();
        self.shards.iter().map(bytes).sum()
    }
}

#[cfg(test)]
mod tests;
