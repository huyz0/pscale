//! What open transactions do to keys: who locks, waits for and writes each. One hash table holds
//! all of it, so a row that is locked, written and let go is looked up once, and then named by its
//! [`KeyId`].

use std::hash::Hasher;
use std::ops::{Bound, RangeBounds};

use foldhash::SharedSeed;
use foldhash::fast::FoldHasher;
use hashbrown::HashTable;
use smallvec::SmallVec;

use crate::TxnId;
use crate::lock::KeyLocks;

/// Slots allocated together: a table grows by one such chunk, never by moving what it has.
const CHUNK: usize = 256;

/// A free slot keeps the buffer of a key up to this long.
const SPARE_KEY: usize = 64;

/// The hash table shrinks once it could hold this many times what it holds.
const SPARSE: usize = 8;

/// A key in the table, for as long as somebody locks, waits for or writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct KeyId(u32);

/// What a search for a key found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    hash: u32,
    pub(crate) id: Option<KeyId>,
}

/// A transaction with an uncommitted write of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Writer {
    pub(crate) txn: TxnId,
    /// Its newest write of the key, by position among its writes.
    pub(crate) at: u32,
}

/// One key.
#[derive(Debug, Default)]
pub(crate) struct Slot {
    key: Vec<u8>,
    hash: u32,
    pub(crate) locks: KeyLocks,
    /// Who wrote it, until the writer ends; one nearly always.
    writers: SmallVec<[Writer; 1]>,
    /// Unique inserts waiting for the key's writer: they hear of its end whoever is next in the
    /// row's queue, since the key may be taken then.
    inserts: Vec<TxnId>,
}

impl Slot {
    pub(crate) fn key(&self) -> &[u8] {
        &self.key
    }

    pub(crate) fn writers(&self) -> &[Writer] {
        &self.writers
    }

    /// Where `txn`'s newest write of the key is among its writes.
    pub(crate) fn write_of(&self, txn: TxnId) -> Option<u32> {
        let mut all = self.writers.iter();
        all.find(|w| w.txn == txn).map(|w| w.at)
    }

    /// Notes `txn`'s newest write of the key; returns the one before.
    pub(crate) fn write(&mut self, txn: TxnId, at: u32) -> Option<u32> {
        match self.writers.iter_mut().find(|w| w.txn == txn) {
            Some(w) => Some(std::mem::replace(&mut w.at, at)),
            None => {
                self.writers.push(Writer { txn, at });
                None
            }
        }
    }

    /// `txn` writes the key no more: it ended or gave the write up. Appends to `woken` the
    /// inserts that waited for it.
    pub(crate) fn unwrite(&mut self, txn: TxnId, woken: &mut Vec<TxnId>) {
        let before = self.writers.len();
        self.writers.retain(|w| w.txn != txn);
        if self.writers.len() != before {
            woken.append(&mut self.inserts);
        }
    }

    /// `txn` waits to insert the key until its writer ends.
    pub(crate) fn await_writer(&mut self, txn: TxnId) {
        if !self.inserts.contains(&txn) {
            self.inserts.push(txn);
        }
    }

    /// Whether `txn` locks or writes the key.
    pub(crate) fn is_touched_by(&self, txn: TxnId) -> bool {
        self.locks.holds(txn) || self.write_of(txn).is_some()
    }

    fn is_idle(&self) -> bool {
        self.locks.is_empty() && self.writers.is_empty() && self.inserts.is_empty()
    }
}

/// [`CHUNK`] slots.
#[derive(Debug)]
struct Chunk {
    slots: Vec<Slot>,
    free: Vec<u8>,
}

impl Chunk {
    fn new() -> Self {
        Self {
            slots: Vec::with_capacity(CHUNK),
            free: Vec::new(),
        }
    }

    fn is_full(&self) -> bool {
        self.free.is_empty() && self.slots.len() == CHUNK
    }

    fn is_unused(&self) -> bool {
        self.free.len() == self.slots.len()
    }
}

/// Every key some open transaction has to do with.
#[derive(Debug)]
pub(crate) struct Keys {
    /// Each key's slot and hash.
    index: HashTable<(u32, u32)>,
    chunks: Vec<Chunk>,
    /// The first chunk that may have a free slot: low ones fill up first, so that high ones empty.
    open: usize,
    seed: u64,
    /// Secret as well: its default is public, and keys that hold it collide under any seed.
    shared: SharedSeed,
}

impl Keys {
    /// An empty table. Without `seed` nobody can work out keys that collide.
    pub(crate) fn new(seed: u128) -> Self {
        Self {
            index: HashTable::new(),
            chunks: Vec::new(),
            open: 0,
            seed: seed as u64,
            shared: SharedSeed::from_u64((seed >> 64) as u64),
        }
    }

    /// Forgets every key.
    pub(crate) fn clear(&mut self) {
        self.index = HashTable::new();
        self.chunks = Vec::new();
        self.open = 0;
    }

    fn hash(&self, key: &[u8]) -> u32 {
        let mut h = FoldHasher::with_seed(self.seed, &self.shared);
        h.write(key);
        h.finish() as u32
    }

    fn slot(chunks: &[Chunk], id: u32) -> &Slot {
        &chunks[id as usize / CHUNK].slots[id as usize % CHUNK]
    }

    /// The key's place in the table, if anyone has to do with it.
    #[inline]
    pub(crate) fn find(&self, key: &[u8]) -> Option<KeyId> {
        if self.index.is_empty() {
            return None;
        }
        self.look(key).id
    }

    /// Whether somebody has to do with a key in a range. If so many as `many` keys are in use it is not
    /// looked at, and may be.
    pub(crate) fn may_have(&self, range: (Bound<&[u8]>, Bound<&[u8]>), many: usize) -> bool {
        let is_in = |id: u32| {
            let key = &*Self::slot(&self.chunks, id).key;
            RangeBounds::<[u8]>::contains(&range, key)
        };
        self.index.len() >= many || self.index.iter().any(|e| is_in(e.0))
    }

    /// The same, for a caller that may then [`Keys::enter_at`] it.
    pub(crate) fn look(&self, key: &[u8]) -> Look {
        let hash = self.hash(key);
        Look {
            hash,
            id: self.find_hashed(key, hash),
        }
    }

    fn find_hashed(&self, key: &[u8], hash: u32) -> Option<KeyId> {
        let same = |e: &(u32, u32)| e.1 == hash && Self::slot(&self.chunks, e.0).key == key;
        let found = self.index.find(spread(hash), same);
        found.map(|e| KeyId(e.0))
    }

    /// The key's place, a new one if it has none. The caller then locks, queues for or writes it,
    /// or gives the place back ([`Keys::tidy`]).
    pub(crate) fn enter(&mut self, key: &[u8]) -> KeyId {
        self.enter_at(key, self.look(key))
    }

    /// The same for a `key` looked for, with no change to the table since.
    pub(crate) fn enter_at(&mut self, key: &[u8], look: Look) -> KeyId {
        let hash = look.hash;
        if let Some(id) = look.id {
            return id;
        }
        while self.chunks.get(self.open).is_some_and(Chunk::is_full) {
            self.open += 1;
        }
        if self.open == self.chunks.len() {
            self.chunks.push(Chunk::new());
        }
        let chunk = &mut self.chunks[self.open];
        let at = match chunk.free.pop() {
            Some(at) => usize::from(at),
            None => {
                chunk.slots.push(Slot::default());
                chunk.slots.len() - 1
            }
        };
        let slot = &mut chunk.slots[at];
        slot.key.extend_from_slice(key);
        slot.hash = hash;
        let id = u32::try_from(self.open * CHUNK + at).expect("memory ends long before 2^32 keys");
        self.index
            .insert_unique(spread(hash), (id, hash), |e| spread(e.1));
        KeyId(id)
    }

    /// Frees the key's place if nobody has to do with it any more.
    pub(crate) fn tidy(&mut self, id: KeyId) {
        let (c, at) = (id.0 as usize / CHUNK, id.0 as usize % CHUNK);
        let chunk = &mut self.chunks[c];
        let slot = &mut chunk.slots[at];
        if !slot.is_idle() {
            return;
        }
        let entry = self.index.find_entry(spread(slot.hash), |e| e.0 == id.0);
        entry.expect("a key in use is in the index").remove();
        slot.key.clear();
        slot.key.shrink_to(SPARE_KEY);
        // What a long queue took goes with it.
        slot.locks = KeyLocks::default();
        slot.writers = SmallVec::new();
        slot.inserts = Vec::new();
        chunk.free.push(at as u8);
        self.open = self.open.min(c);
        while let [.., before, last] = &self.chunks[..]
            && before.is_unused()
            && last.is_unused()
        {
            self.chunks.pop();
        }
        let len = self.index.len().max(CHUNK);
        if self.index.capacity() / SPARSE > len {
            self.index.shrink_to(2 * len, |e| spread(e.1));
        }
    }

    /// How many keys have a place.
    pub(crate) fn len(&self) -> usize {
        self.index.len()
    }
}

/// The 64 bits the table takes from a hash of 32: a position from the low ones, a tag from the top
/// ones. With the hash in the table it grows without a look at the keys.
fn spread(hash: u32) -> u64 {
    u64::from(hash) | u64::from(hash.wrapping_mul(0x9E37_79B9)) << 32
}

impl std::ops::Index<KeyId> for Keys {
    type Output = Slot;

    fn index(&self, id: KeyId) -> &Slot {
        Self::slot(&self.chunks, id.0)
    }
}

impl std::ops::IndexMut<KeyId> for Keys {
    fn index_mut(&mut self, id: KeyId) -> &mut Slot {
        &mut self.chunks[id.0 as usize / CHUNK].slots[id.0 as usize % CHUNK]
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pscale_sim::Entropy;

    use super::*;
    use crate::LockMode;

    #[test]
    fn a_key_has_one_place_until_nobody_has_to_do_with_it() {
        let mut k = Keys::new(7);
        assert_eq!(k.find(b"a"), None);
        let a = k.enter(b"a");
        assert_eq!((k.enter(b"a"), k.find(b"a")), (a, Some(a)));
        assert_ne!(k.enter(b""), a);
        assert_eq!(k[a].key(), b"a");
        let mut woken = Vec::new();
        k[a].locks.grant(1, LockMode::Update, 0);
        assert_eq!(k[a].write(1, 3), None);
        assert_eq!(k[a].write(1, 5), Some(3));
        assert_eq!((k[a].write_of(1), k[a].write_of(2)), (Some(5), None));
        k[a].await_writer(2);
        k[a].await_writer(2);
        k[a].locks.release(1, None, &mut woken);
        assert!(k[a].is_touched_by(1) && !k[a].is_touched_by(2));
        k.tidy(a);
        assert_eq!(k.find(b"a"), Some(a), "it is still written");
        k[a].unwrite(3, &mut woken);
        assert!(woken.is_empty(), "somebody else's end");
        k[a].unwrite(1, &mut woken);
        assert_eq!(woken, [2], "once, though it asked twice");
        k.tidy(a);
        assert_eq!((k.find(b"a"), k.len()), (None, 1));
        k.clear();
        assert_eq!((k.find(b""), k.len()), (None, 0));
    }

    #[test]
    fn keys_keep_their_places_while_others_come_and_go() {
        for seed in 0..50 {
            let mut rng = Entropy::new(seed);
            let mut keys = Keys::new(seed.into());
            let mut model: BTreeMap<Vec<u8>, KeyId> = BTreeMap::new();
            // Grows to a few chunks, then empties.
            for step in 0..4_000u64 {
                let key = format!("key{}", rng.below(2_000)).into_bytes();
                let grow = if step < 2_500 { 7 } else { 1 };
                if rng.below(10) < grow {
                    let id = keys.enter(&key);
                    keys[id].write(1, 0);
                    assert_eq!(*model.entry(key).or_insert(id), id);
                } else if let Some(id) = model.remove(&key) {
                    keys[id].unwrite(1, &mut Vec::new());
                    keys.tidy(id);
                }
            }
            assert_eq!(keys.len(), model.len());
            for (key, id) in &model {
                assert_eq!((keys.find(key), keys[*id].key()), (Some(*id), &key[..]));
            }
            let mut places: Vec<KeyId> = model.values().copied().collect();
            places.sort_unstable();
            places.dedup();
            assert_eq!(places.len(), model.len(), "two keys share a place");
        }
    }

    /// Bytes at the right places that equal foldhash's public constant make its product zero,
    /// whatever else the key holds.
    #[test]
    fn keys_made_from_the_hashs_public_constant_do_not_collide() {
        let public = 0xC0AC_29B7_C97C_50DD_u64.to_le_bytes();
        for len in [24usize, 48, 60] {
            let mut rng = Entropy::new(len as u64);
            let mut made = || {
                let mut key: Vec<u8> = (0..len).map(|_| rng.below(256) as u8).collect();
                let at = len - if len > 32 { 32 } else { 16 };
                key[at..at + 8].copy_from_slice(&public);
                key[at + 8..at + 16].copy_from_slice(&public);
                key
            };
            let keys = Keys::new(0x0123_4567_89AB_CDEF_1357_9BDF_0246_8ACE);
            let mut hashes: Vec<u32> = (0..1_000).map(|_| keys.hash(&made())).collect();
            hashes.sort_unstable();
            hashes.dedup();
            assert!(hashes.len() > 990, "{len} bytes: {} hashes", hashes.len());
        }
    }

    /// Among so many keys some have the same 32 bits of hash; each is still found as itself.
    #[test]
    fn keys_of_one_hash_are_told_apart() {
        let mut keys = Keys::new(7);
        let mut rng = Entropy::new(7);
        let mut by_hash: Vec<(u32, [u8; 16])> = (0..300_000)
            .map(|_| [rng.next_u64(), rng.next_u64()].map(u64::to_be_bytes))
            .map(|k| k.concat().try_into().unwrap())
            .map(|k: [u8; 16]| (keys.hash(&k), k))
            .collect();
        by_hash.sort_unstable();
        let twins = by_hash.windows(2).filter(|w| w[0].0 == w[1].0);
        let twins: Vec<_> = twins.map(|w| (w[0].1, w[1].1)).collect();
        assert!(!twins.is_empty());
        for (a, b) in twins {
            let one = keys.enter(&a);
            keys[one].write(1, 0);
            assert_eq!(keys.find(&b), None);
            let other = keys.enter(&b);
            keys[other].write(1, 0);
            assert_eq!((keys.find(&a), keys.find(&b)), (Some(one), Some(other)));
            assert_ne!(one, other);
        }
    }

    /// The table takes a place from the low bits and a tag from the top seven.
    #[test]
    fn neighbouring_hashes_have_places_and_tags_of_their_own() {
        let mut tags = [0; 128];
        for hash in 0..12_800u32 {
            assert_eq!(spread(hash) as u32, hash);
            tags[(spread(hash) >> 57) as usize] += 1;
        }
        assert!(tags.iter().all(|n| (50..200).contains(n)), "{tags:?}");
    }

    #[test]
    fn an_emptied_table_gives_its_memory_back() {
        let mut keys = Keys::new(1);
        let many: Vec<KeyId> = (0..20_000u32)
            .map(|i| {
                let id = keys.enter(&i.to_be_bytes());
                keys[id].write(1, 0);
                id
            })
            .collect();
        assert_eq!(keys.chunks.len(), 20_000usize.div_ceil(CHUNK));
        let full = keys.index.capacity();
        for id in many {
            keys[id].unwrite(1, &mut Vec::new());
            keys.tidy(id);
        }
        assert_eq!(keys.chunks.len(), 1, "one unused chunk stays");
        assert!(keys.index.capacity() <= SPARSE * CHUNK && full >= 20_000);
        let long = keys.enter(&[9; 4_000]);
        for txn in 0..1_000 {
            keys[long].locks.enqueue(txn, LockMode::Share, false);
        }
        for txn in 0..1_000 {
            keys[long].locks.dequeue(txn, true, &mut Vec::new());
        }
        keys.tidy(long);
        let id = keys.enter(b"short");
        assert_eq!(id, long, "the last place freed is taken first");
        assert!(keys[id].key.capacity() <= SPARE_KEY);
        assert_eq!(keys[id].locks.queue_capacity(), 0);
    }
}
