//! The RAM tier: S3-FIFO by bytes for data blocks, a separate CLOCK pool for metadata.
//!
//! S3-FIFO (Yang et al., SOSP 2023): a new block enters a small FIFO holding 10% of the bytes.
//! If it is read again before it leaves, it moves to the main FIFO; if not, it is dropped and
//! its hash goes to a ghost list, and a block whose hash is in the ghost list goes straight to
//! main when it returns. Main is a FIFO with reinsertion: a block read since it was last at the
//! head gets another lap. One-hit blocks never evict blocks that were read twice.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use bytes::Bytes;
use hashbrown::HashTable;

use crate::{BlockKey, CacheClass};

/// Bytes charged per entry beyond its body: key, slot, table and queue overhead.
pub const ENTRY_OVERHEAD: usize = 128;
const MAX_FREQ: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Queue {
    Small,
    Main,
    Meta,
}

struct Slot {
    key: BlockKey,
    hash: u64,
    bytes: Bytes,
    freq: u8,
}

impl Slot {
    fn charge(&self) -> usize {
        self.bytes.len() + self.key.object.as_str().len() + ENTRY_OVERHEAD
    }
}

struct Shard {
    slots: Vec<Option<Slot>>,
    free: Vec<u32>,
    table: HashTable<u32>,
    small: VecDeque<u32>,
    main: VecDeque<u32>,
    meta: VecDeque<u32>,
    ghost: VecDeque<u64>,
    ghost_set: HashTable<u64>,
    small_bytes: usize,
    main_bytes: usize,
    meta_bytes: usize,
    data_cap: usize,
    meta_cap: usize,
}

impl Shard {
    fn new(data_cap: usize, meta_cap: usize) -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            table: HashTable::new(),
            small: VecDeque::new(),
            main: VecDeque::new(),
            meta: VecDeque::new(),
            ghost: VecDeque::new(),
            ghost_set: HashTable::new(),
            small_bytes: 0,
            main_bytes: 0,
            meta_bytes: 0,
            data_cap,
            meta_cap,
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
        let slots = &self.slots;
        self.table
            .find(hash, |id| {
                slots[*id as usize].as_ref().is_some_and(|s| s.key == *key)
            })
            .copied()
    }

    fn get(&mut self, key: &BlockKey, hash: u64) -> Option<Bytes> {
        let id = self.find(key, hash)?;
        let slot = self.slot_mut(id);
        slot.freq = (slot.freq + 1).min(MAX_FREQ);
        Some(slot.bytes.clone())
    }

    fn remove(&mut self, id: u32) -> Slot {
        let slot = self.slots[id as usize]
            .take()
            .expect("a queued id names a live slot");
        if let Ok(entry) = self.table.find_entry(slot.hash, |x| *x == id) {
            entry.remove();
        }
        self.free.push(id);
        slot
    }

    fn insert(&mut self, key: BlockKey, hash: u64, bytes: Bytes, class: CacheClass) {
        if self.find(&key, hash).is_some() {
            return;
        }
        let queue = match class {
            CacheClass::Scan => return,
            CacheClass::Meta => Queue::Meta,
            CacheClass::Data if self.take_ghost(hash) => Queue::Main,
            CacheClass::Data => Queue::Small,
        };
        let slot = Slot {
            key,
            hash,
            bytes,
            freq: 0,
        };
        let charge = slot.charge();
        let cap = if queue == Queue::Meta {
            self.meta_cap
        } else {
            self.data_cap
        };
        if charge > cap {
            return;
        }
        let id = match self.free.pop() {
            Some(id) => {
                self.slots[id as usize] = Some(slot);
                id
            }
            None => {
                self.slots.push(Some(slot));
                u32::try_from(self.slots.len() - 1).expect("fewer than 2^32 entries per shard")
            }
        };
        let slots = &self.slots;
        self.table.insert_unique(hash, id, |x| {
            slots[*x as usize].as_ref().map_or(0, |s| s.hash)
        });
        match queue {
            Queue::Meta => {
                self.meta.push_back(id);
                self.meta_bytes += charge;
                self.evict_meta();
            }
            Queue::Main => {
                self.main.push_back(id);
                self.main_bytes += charge;
                self.evict_data();
            }
            Queue::Small => {
                self.small.push_back(id);
                self.small_bytes += charge;
                self.evict_data();
            }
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

    fn evict_data(&mut self) {
        while self.small_bytes + self.main_bytes > self.data_cap {
            if self.small_bytes > self.data_cap / 10 || self.main.is_empty() {
                let Some(id) = self.small.pop_front() else {
                    break;
                };
                let (charge, freq) = (self.slot(id).charge(), self.slot(id).freq);
                self.small_bytes -= charge;
                if freq > 0 {
                    self.slot_mut(id).freq = 0;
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

    fn evict_meta(&mut self) {
        while self.meta_bytes > self.meta_cap {
            let Some(id) = self.meta.pop_front() else {
                break;
            };
            if self.slot(id).freq > 0 {
                self.slot_mut(id).freq = 0;
                self.meta.push_back(id);
            } else {
                let slot = self.remove(id);
                self.meta_bytes -= slot.charge();
            }
        }
    }

    fn bytes(&self) -> (usize, usize) {
        (self.small_bytes + self.main_bytes, self.meta_bytes)
    }
}

/// The RAM tier, sharded by hash so readers on different cores rarely meet on a lock.
pub struct Ram {
    shards: Box<[Mutex<Shard>]>,
}

impl Ram {
    /// `data_bytes` for data blocks and `meta_bytes` for metadata, split evenly over `shards`.
    pub fn new(data_bytes: usize, meta_bytes: usize, shards: usize) -> Self {
        let n = shards.max(1);
        let shards = (0..n)
            .map(|_| Mutex::new(Shard::new(data_bytes / n, meta_bytes / n)))
            .collect();
        Self { shards }
    }

    fn shard(&self, hash: u64) -> MutexGuard<'_, Shard> {
        let i = (hash >> 32) as usize % self.shards.len();
        self.shards[i]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The block, counted as a hit for eviction.
    pub fn get(&self, key: &BlockKey, hash: u64) -> Option<Bytes> {
        self.shard(hash).get(key, hash)
    }

    /// Whether the block is here, without counting a hit.
    pub fn contains(&self, key: &BlockKey, hash: u64) -> bool {
        self.shard(hash).find(key, hash).is_some()
    }

    /// Admit the block to its class's pool; `Scan` blocks and blocks larger than a shard's pool
    /// are not admitted.
    pub fn insert(&self, key: BlockKey, hash: u64, bytes: Bytes, class: CacheClass) {
        self.shard(hash).insert(key, hash, bytes, class);
    }

    /// Bytes the data pools hold at most.
    pub fn capacity(&self) -> usize {
        self.shards
            .iter()
            .map(|s| {
                s.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .data_cap
            })
            .sum()
    }

    /// Bytes charged now: (data, meta).
    pub fn bytes(&self) -> (usize, usize) {
        self.shards.iter().fold((0, 0), |(d, m), s| {
            let (sd, sm) = s
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .bytes();
            (d + sd, m + sm)
        })
    }
}

#[cfg(test)]
mod tests;
