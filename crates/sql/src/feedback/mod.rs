//! What the planner knows from queries that ran (OQ-120): how many rows a filter kept or a join gave,
//! counted as they ran ([`pscale_exec::ops::Learns`]) and found by what the piece of the plan says.
//!
//! [`History`] keeps the counts of one database, `shape` says what a piece is found by, and [`Learn`]
//! compares the counts of a plan with what it was made for and says when to make another.

mod course;
mod notes;
mod part;
pub(crate) mod shape;

pub(crate) use course::{Apart, Next, Owed};
pub use course::{Learn, Learner, RowsNow};
pub(crate) use notes::{Counted, Notes};
pub(crate) use part::Part;
use shape::{Atom, Key};

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// What a row costs, in microseconds or so (OQ-76).
pub(crate) mod work {
    /// Read by a scan.
    pub(crate) const SCANNED: f64 = 0.06;
    /// Found by an index.
    pub(crate) const LOOKED_UP: f64 = 0.75;
    /// Given to a join or by one: a fifth of what a scan takes for it, or two.
    pub(crate) const JOINED: f64 = 0.02;
}

/// So many pieces are kept, some 400 KiB: about 200 bytes each.
const PIECES: usize = 2_048;

/// The last counts of a piece that are kept: their median is what it is taken to give, so that one odd
/// run changes no plan.
const LAST: usize = 5;

/// A count is of no use once a table has so many times the rows it had, or so many times fewer: OQ-76's
/// rule for plans.
const MUCH: f64 = 4.0;

/// The counts of a piece.
#[derive(Clone, Debug)]
struct Counts {
    /// Rows, or a share of all that is joined.
    last: [f32; LAST],
    /// How many of those there are, and the next to be overwritten.
    len: u8,
    next: u8,
    /// The rows of its tables at the last count.
    sizes: Box<[f32]>,
    used: bool,
}

impl Counts {
    fn new(sizes: &[f64]) -> Counts {
        Counts {
            last: [0.0; LAST],
            len: 0,
            next: 0,
            sizes: sizes.iter().map(|n| *n as f32).collect(),
            used: false,
        }
    }

    fn add(&mut self, count: f64) {
        self.last[usize::from(self.next)] = count as f32;
        self.next = (self.next + 1) % LAST as u8;
        self.len = (self.len + 1).min(LAST as u8);
    }

    fn median(&self) -> f64 {
        let mut all = self.last;
        let all = &mut all[..usize::from(self.len)];
        all.sort_by(f32::total_cmp);
        f64::from(all[all.len() / 2])
    }

    /// Whether the tables have about the rows that they had.
    fn holds(&self, sizes: &[f64]) -> bool {
        let near = |(then, now): (&f32, &f64)| {
            let (then, now) = (f64::from(*then).max(1.0), now.max(1.0));
            now < MUCH * then && then < MUCH * now
        };
        self.sizes.len() == sizes.len() && self.sizes.iter().zip(sizes).all(near)
    }

    /// What to expect now: rows grow with the largest table, and their share of what is joined shrinks
    /// as the others do.
    fn now(&self, sizes: &[f64], share: bool) -> Option<f64> {
        if !self.holds(sizes) {
            return None;
        }
        let grown = |i: usize| sizes[i].max(1.0) / f64::from(self.sizes[i]).max(1.0);
        let most = (0..sizes.len()).max_by(|a, b| self.sizes[*a].total_cmp(&self.sizes[*b]));
        let most = most.map_or(1.0, grown);
        let all = (0..sizes.len()).map(grown).product::<f64>();
        Some(self.median() * if share { most / all } else { most })
    }
}

#[derive(Debug, Default)]
struct Kept {
    of: BTreeMap<u64, Counts>,
    /// Where the search for one to drop goes on.
    hand: u64,
}

impl Kept {
    fn count(&mut self, key: u64, sizes: &[f64], share: bool) -> Option<f64> {
        let c = self.of.get_mut(&key)?;
        c.used = true;
        c.now(sizes, share)
    }

    /// The rows of a relation: whole counts tell more than samples.
    fn leaf(&mut self, key: u64, sizes: &[f64]) -> Option<f64> {
        let whole = self.count(key, sizes, false);
        whole.or_else(|| self.count(shape::sampled(key), sizes, false))
    }

    /// The rows with other constants.
    fn usual(&mut self, key: u64, of: &Of<'_>) -> Option<f64> {
        match of.product {
            None => self.leaf(key, of.sizes),
            Some(all) => Some(self.count(key, of.sizes, true)? * all),
        }
    }

    fn rows(&mut self, key: Key, of: &Of<'_>) -> Option<f64> {
        let own = match of.product {
            None => self.leaf(key.exact, of.sizes),
            Some(_) => self.count(key.exact, of.sizes, false),
        };
        if own.is_some() || key.exact == key.loose {
            return own;
        }
        self.usual(key.loose, of)
    }

    /// Drops the first past the hand that was not used since the hand passed it.
    fn drop_one(&mut self) {
        loop {
            let Some(key) = { self.of.range(self.hand..).next() }.map(|(k, _)| *k) else {
                if self.of.is_empty() {
                    return;
                }
                self.hand = 0;
                continue;
            };
            self.hand = key.wrapping_add(1);
            match self.of.get_mut(&key) {
                Some(c) if c.used => c.used = false,
                _ => {
                    self.of.remove(&key);
                    return;
                }
            }
        }
    }

    fn note(&mut self, key: u64, count: f64, sizes: &[f64]) {
        if !self.of.contains_key(&key) && self.of.len() >= PIECES {
            self.drop_one();
        }
        let c = self.of.entry(key).or_insert_with(|| Counts::new(sizes));
        if !c.holds(sizes) {
            *c = Counts::new(sizes);
        } else {
            for (s, now) in c.sizes.iter_mut().zip(sizes) {
                *s = *now as f32;
            }
        }
        c.add(count);
    }
}

/// What a piece is made of when it is counted or looked up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Of<'a> {
    /// The rows of its tables, by their ids.
    pub sizes: &'a [f64],
    /// Of a join, the rows of its relations multiplied. What it gives with other constants is a share of
    /// these: how many rows each relation has with its constants is known by itself.
    pub product: Option<f64>,
}

/// The counts of one database's queries, shared by its sessions. In memory only: after a restart each
/// statement runs once by guesses.
#[derive(Debug, Default)]
pub struct History(Mutex<Kept>);

/// Two databases' are never the same.
impl PartialEq for History {
    fn eq(&self, other: &History) -> bool {
        std::ptr::eq(self, other)
    }
}

impl History {
    fn with<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// How many pieces it has counts of.
    pub fn len(&self) -> usize {
        self.with(|k| k.of.len())
    }

    /// Whether nothing was counted.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The rows that the piece `key` is likely to give: those that it gave with the same constants, or, if
    /// that is not known, with others. A scan that was asked for some keys only tells less than one that
    /// was read whole.
    pub(crate) fn rows(&self, key: Key, of: &Of<'_>) -> Option<f64> {
        self.with(|k| k.rows(key, of))
    }

    /// Notes that the piece `key` gave `rows`; or, `sampled`, that it would have by those it was asked for.
    /// Unless `is_share`, that says nothing of other constants.
    pub(crate) fn note(&self, key: Key, sampled: bool, is_share: bool, rows: f64, of: &Of<'_>) {
        let at = |key: u64| match sampled {
            true => shape::sampled(key),
            false => key,
        };
        self.with(|k| {
            if key.exact == key.loose {
                return k.note(at(key.exact), rows, of.sizes);
            }
            let usual = k.usual(key.loose, of);
            if is_share {
                k.note(at(key.loose), rows / of.product.unwrap_or(1.0), of.sizes);
            }
            // Constants that keep about what others keep need no counts of their own.
            let is_usual = match usual {
                Some(usual) => !is_off(rows, usual, 2.0),
                None => is_share,
            };
            if !is_usual || k.of.contains_key(&at(key.exact)) {
                k.note(at(key.exact), rows, of.sizes);
            }
        });
    }
}

/// Fewer rows than so many are all the same for a plan.
pub(crate) const FEW: f64 = 10.0;

/// Whether `a` and `b` rows differ by `times` or more.
pub(crate) fn is_off(a: f64, b: f64, times: f64) -> bool {
    let (a, b) = (a.max(FEW), b.max(FEW));
    a >= times * b || b >= times * a
}

#[cfg(test)]
pub(crate) mod shape_tests;
#[cfg(test)]
mod tests;
