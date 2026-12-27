//! What a database is told of its candidates: the few indexes that serve them all.

use std::collections::BTreeMap;
use std::sync::PoisonError;

use super::{Advice, Candidate};

/// Nanoseconds that an index has to have saved for each row it is built of, and once. To build it takes
/// 0.5 µs a row and three PUTs, worth 1.35 s of a core; a client's waiting counts ten times that (OQ-96).
const A_ROW: u64 = 50;
pub(super) const ONCE: u64 = 135_000_000;

/// What has to be known of a table.
pub(crate) struct Table {
    pub(crate) rows: u64,
    /// Of each column, whether it was dropped.
    pub(crate) gone: Vec<bool>,
    /// The columns of each index it has, the primary key's too, and whether its entries end with that.
    pub(crate) indexes: Vec<(Vec<usize>, bool)>,
    pub(crate) key: Vec<usize>,
}

/// An index that would have paid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub(crate) table: u32,
    pub(crate) columns: Vec<usize>,
    pub(crate) rows: u64,
    pub(crate) scans: u64,
    pub(crate) read: u64,
    pub(crate) found: u64,
    /// Entries that it would have been written.
    pub(crate) entries: u64,
    /// Nanoseconds saved, less what the entries cost.
    pub(crate) saved: u64,
}

/// An index that serves several candidates.
struct Merged {
    /// The one with the most columns, with the sums of all.
    of: Candidate,
    /// Those of its columns held equal that come first, as sets of its columns' places, each within the
    /// next: so many orders are left.
    first: Vec<u8>,
}

impl Merged {
    fn new(of: Candidate) -> Merged {
        Merged {
            first: vec![(1 << of.equal) - 1],
            of,
        }
    }

    /// The places of `columns` among those held equal, if all are.
    fn places(&self, columns: &[u16]) -> Option<u8> {
        columns.iter().try_fold(0, |set, c| {
            let at = self.of.equal().iter().position(|o| o == c)?;
            Some(set | 1 << at)
        })
    }

    /// Serves `c` too, if an order of its columns can.
    fn take(&mut self, c: &Candidate) -> bool {
        let as_long = c.columns().len() == self.of.columns().len();
        if c.table != self.of.table || c.exact && !as_long {
            return false;
        }
        let Some(equal) = self.places(c.equal()) else {
            return false;
        };
        let mut sets = vec![equal];
        match c.range() {
            None => {}
            range if range == self.of.range() && c.equal == self.of.equal => {}
            Some(r) => match self.places(&[r]) {
                Some(r) => sets.push(equal | r),
                None => return false,
            },
        }
        let nested = |a: u8, b: u8| a & b == a || a & b == b;
        let fits = |new: &u8| self.first.iter().all(|old| nested(*old, *new));
        if !sets.iter().all(fits) {
            return false;
        }
        self.first.extend(sets);
        let of = &mut self.of;
        of.scans += c.scans;
        of.read += c.read;
        of.found += c.found;
        // Each has paid for the same entries.
        of.entries = of.entries.max(c.entries);
        of.saved += c.saved;
        true
    }

    fn columns(&self) -> Vec<usize> {
        let mut sets = self.first.clone();
        // Each has the ones before it in it, and so more of them.
        sets.sort_unstable_by_key(|s| s.count_ones());
        let mut taken = 0;
        let mut columns = Vec::with_capacity(super::COLUMNS);
        for set in sets {
            let equal = self.of.equal().iter().enumerate();
            let new = equal.filter(|(i, _)| (set & !taken) >> i & 1 == 1);
            columns.extend(new.map(|(_, c)| usize::from(*c)));
            taken |= set;
        }
        columns.extend(self.of.range().map(usize::from));
        columns
    }
}

/// Whether an index of `columns` finds the rows of `c` as well as its own would. `key` are the columns
/// that an entry ends with, if it does.
fn serves(columns: &[usize], key: Option<&[usize]>, c: &Candidate) -> bool {
    let equal = usize::from(c.equal);
    let has = |of: &[usize]| c.equal().iter().all(|e| of.contains(&usize::from(*e)));
    let ends = |rest: &[usize]| {
        let Some(key) = key else {
            return false;
        };
        let mut key = key.iter().filter(|k| !c.columns().contains(&(**k as u16)));
        rest.iter().all(|c| key.next() == Some(c))
    };
    columns.get(..equal).is_some_and(has)
        && (!c.exact || columns.get(c.columns().len()..).is_some_and(ends))
        && c.range()
            .is_none_or(|r| columns.get(equal) == Some(&usize::from(r)))
}

impl Advice {
    /// Those that have saved what they cost to build, the best first. `table` tells of a table, or that
    /// there is none now.
    pub(crate) fn listed(&self, mut table: impl FnMut(u32) -> Option<Table>) -> Vec<Suggestion> {
        let mut all = {
            let all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
            all.clone()
        };
        all.retain(|c| c.saved > 0);
        let mut tables = BTreeMap::new();
        for c in &all {
            tables.entry(c.table).or_insert_with(|| table(c.table));
        }
        let is_new = |c: &Candidate| {
            let t = tables.get(&c.table).and_then(Option::as_ref);
            t.is_some_and(|t| {
                let is_there = |c: &u16| t.gone.get(usize::from(*c)) == Some(&false);
                c.columns().iter().all(is_there)
                    && !t
                        .indexes
                        .iter()
                        .any(|(i, ends)| serves(i, ends.then_some(&t.key), c))
            })
        };
        all.retain(is_new);
        // The longest take the others, those that save most first.
        let order = |c: &Candidate| (c.equal + u8::from(c.range), c.saved, c.columns);
        all.sort_unstable_by_key(|c| std::cmp::Reverse(order(c)));
        let mut merged: Vec<Merged> = Vec::new();
        for c in &all {
            if !merged.iter_mut().any(|m| m.take(c)) {
                merged.push(Merged::new(*c));
            }
        }
        let suggest = |m: Merged| {
            let rows = tables.get(&m.of.table)?.as_ref()?.rows;
            let pays = m.of.saved >= rows.saturating_mul(A_ROW).saturating_add(ONCE);
            pays.then(|| Suggestion {
                table: m.of.table,
                columns: m.columns(),
                rows,
                scans: m.of.scans,
                read: m.of.read,
                found: m.of.found,
                entries: m.of.entries,
                saved: m.of.saved,
            })
        };
        let mut out: Vec<_> = merged.into_iter().filter_map(suggest).collect();
        out.sort_unstable_by_key(|s| std::cmp::Reverse(s.saved));
        out
    }
}
