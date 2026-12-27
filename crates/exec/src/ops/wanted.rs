//! What a join asks a side for that finds rows by key.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use super::hash::hash_column;
use crate::batch::Column;
use crate::memory::Reservation;
use crate::types::Datum;

/// The keys that a join wants the rows of.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// Each part's output column, if it is one.
    pub columns: Vec<Option<usize>>,
    /// The keys.
    pub keys: Arc<WantedKeys>,
}

/// Keys, with the memory they and what is made of them take.
#[derive(Debug)]
pub struct WantedKeys {
    /// A value for each part, none null where the part is a column.
    pub rows: Vec<Vec<Datum>>,
    /// Held for them.
    pub held: Option<Reservation>,
}

/// The keys that a join wants the rows of, though the scan below reads all. Shared by the copies of
/// both.
#[derive(Debug)]
pub struct Lacked {
    /// How many there are.
    pub count: u64,
    /// The parts of them that a scan asked for, by their bits: those that are columns of its table.
    asked: AtomicU64,
    /// The hashes of those parts, sorted.
    keys: OnceLock<Vec<u64>>,
}

impl Lacked {
    /// Of so many keys.
    pub fn new(count: u64) -> Lacked {
        Lacked {
            count,
            asked: AtomicU64::new(0),
            keys: OnceLock::new(),
        }
    }

    /// A long scan would count the rows with one of them, by these parts, all below
    /// [`PARTS`](Self::PARTS).
    pub(crate) fn ask(&self, parts: impl Iterator<Item = usize>) {
        let bits = parts.fold(0, |all, p| all | 1 << p);
        self.asked.store(bits, Relaxed);
    }

    /// A key has hardly more.
    pub(crate) const PARTS: usize = 64;

    /// Whether a scan wants to know them.
    pub fn is_asked(&self) -> bool {
        self.asked.load(Relaxed) != 0
    }

    /// Gives what was asked for of `keys`, a column for each part.
    pub fn answer(&self, keys: &[Column]) {
        if self.is_asked() {
            let asked = self.asked.load(Relaxed);
            self.keys.get_or_init(|| {
                // ALLOC: of the rows of one batch at most, as a join asks for no more keys.
                let rows: Vec<u32> = (0..self.count as u32).collect();
                let mut hashes = Vec::new();
                let parts = keys.iter().take(Self::PARTS).enumerate();
                let parts = parts.filter(|(p, _)| asked >> p & 1 == 1).map(|(_, c)| c);
                hash(parts, &rows, &mut hashes);
                hashes.sort_unstable();
                hashes
            });
        }
    }

    /// How many of `rows` of these columns have one of them; none before they are given. `hashes` is room.
    pub(crate) fn meets<'c>(
        &self,
        parts: impl Iterator<Item = &'c Column>,
        rows: &[u32],
        hashes: &mut Vec<u64>,
    ) -> Option<u64> {
        let keys = self.keys.get()?;
        hash(parts, rows, hashes);
        let met = hashes.iter().filter(|h| keys.binary_search(h).is_ok());
        Some(met.count() as u64)
    }
}

/// The hash of each of `rows` of some columns together. Two keys have the same so rarely that it does
/// not matter for a count.
fn hash<'c>(parts: impl Iterator<Item = &'c Column>, rows: &[u32], to: &mut Vec<u64>) {
    to.clear();
    to.resize(rows.len(), 0);
    parts.for_each(|c| hash_column(c, rows, to));
}
