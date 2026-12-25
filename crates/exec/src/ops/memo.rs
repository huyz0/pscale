//! What a subquery gave for the values that it was run with.

use std::borrow::Cow;

use super::agg::GroupTable;
use super::hash;
use crate::batch::Column;
use crate::memory::{MemoryBudget, Reservation};
use crate::types::Datum;

/// What the answers may take; then they begin anew.
const MOST_BYTES: usize = 4 << 20;
/// After how many questions it is seen whether it is worth it, and one in how many must be known.
const TRIAL: u32 = 1024;
const WORTH: u32 = 16;

/// Answers by the exact bytes of the values that they were given for: values that are equal and not
/// the same, as `1.0` and `1.00`, may have others.
pub(super) struct Memo {
    table: GroupTable,
    /// The end of each key in `keys`, which are one after another.
    ends: Vec<usize>,
    keys: Vec<u8>,
    answers: Vec<Datum>,
    /// The bytes of the answers' own.
    heap: usize,
    key: Vec<u8>,
    asked: u32,
    known: u32,
    held: Reservation,
}

/// A key's hash.
pub(super) struct Hashed(u64);

fn hashed(bytes: &[u8]) -> u64 {
    hash::finish(hash::bytes(bytes))
}

impl Memo {
    pub(super) fn new(budget: &MemoryBudget) -> Memo {
        Memo {
            table: GroupTable::default(),
            ends: Vec::new(),
            keys: Vec::new(),
            answers: Vec::new(),
            heap: 0,
            key: Vec::new(),
            asked: 0,
            known: 0,
            held: budget.reservation(),
        }
    }

    /// Forgets its answers, and gives their memory back.
    pub(super) fn empty(&mut self) {
        if self.answers.is_empty() {
            return;
        }
        self.table = GroupTable::default();
        (self.ends, self.keys, self.answers) = (Vec::new(), Vec::new(), Vec::new());
        self.heap = 0;
        self.held = self.held.none();
    }

    /// Whether too few were known to go on.
    pub(super) fn is_vain(&self) -> bool {
        self.asked >= TRIAL && self.known < self.asked / WORTH
    }

    /// The answer for row `i` of `args`, or what to [`keep`](Memo::keep) it by.
    pub(super) fn find(
        &mut self,
        args: &[Cow<'_, Column>],
        i: usize,
    ) -> std::result::Result<Datum, Hashed> {
        self.key.clear();
        for a in args {
            let from = self.key.len();
            // A value's bytes, and behind them how many they are: no two rows have the same.
            let len = match a.is_valid(i) {
                true => {
                    a.pack(i, &mut self.key);
                    (self.key.len() - from) as u32
                }
                false => u32::MAX,
            };
            self.key.extend_from_slice(&len.to_le_bytes());
        }
        self.asked = self.asked.saturating_add(1);
        let h = hashed(&self.key);
        let found = self.table.find(h, |g| self.of(g as usize) == &self.key[..]);
        match found {
            Some(g) => {
                self.known = self.known.saturating_add(1);
                Ok(self.answers[g as usize].clone())
            }
            None => Err(Hashed(h)),
        }
    }

    fn of(&self, g: usize) -> &[u8] {
        let from = g.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.keys[from..self.ends[g]]
    }

    /// Keeps `answer` for the row that was asked for last. If there is no room it keeps none of them.
    pub(super) fn keep(&mut self, Hashed(h): Hashed, answer: &Datum) {
        self.table.find_or_insert(h, |_| false);
        self.keys.extend_from_slice(&self.key);
        self.ends.push(self.keys.len());
        self.heap += answer.bytes().map_or(0, <[u8]>::len);
        self.answers.push(answer.clone());
        let bytes = self.table.bytes()
            + self.keys.capacity()
            + self.ends.capacity() * size_of::<usize>()
            + self.answers.capacity() * size_of::<Datum>()
            + self.heap;
        if bytes > MOST_BYTES || self.held.resize(bytes).is_err() {
            self.empty();
        }
    }
}
