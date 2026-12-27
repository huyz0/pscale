//! Which indexes a database lacks, by what its scans read for nothing (decision OQ-112).

mod host;
mod kept;
mod listed;
mod noted;
mod uses;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::plan::Action;
use pscale_exec::scalar::session::{Scanned, Served};
use pscale_sql::plan::program::{Program, WriteKind};

use crate::with::Ran;

pub(crate) use uses::Uses;

/// Candidates that a database keeps.
const MOST: usize = 64;
/// What the candidates of all databases of a node may take.
const NODE: usize = 16 << 20;
/// Columns held equal, and one with a range.
const COLUMNS: usize = 5;

/// Core time in nanoseconds, by OQ-76: to pass a row of the table, to look one up by an entry, to begin
/// at a key, and to write an entry.
const PASSED: u64 = 45;
const LOOKED_UP: u64 = 750;
const BEGUN: u64 = 2_000;
const ENTRY: u64 = 1_000;

/// An index that would have saved something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Candidate {
    table: u32,
    /// The columns held equal, so many, sorted; then one with a range, if there is one.
    columns: [u16; COLUMNS],
    equal: u8,
    range: bool,
    /// No other column may come after these but the primary key's.
    exact: bool,
    /// Since it is kept.
    scans: u64,
    read: u64,
    found: u64,
    entries: u64,
    /// The nanoseconds that it would have saved, less what its entries cost, since the last time that
    /// they had cost as much.
    saved: u64,
    /// That as its note has it, or 0 without one.
    noted: u64,
}

impl Candidate {
    /// None if it is of more columns than one can have.
    fn new(table: u32, served: &Served) -> Option<Candidate> {
        let mut columns = [0; COLUMNS];
        let all = served.equal.iter().chain(&served.range);
        if served.equal.len() + usize::from(served.range.is_some()) > COLUMNS {
            return None;
        }
        for (to, c) in columns.iter_mut().zip(all) {
            *to = u16::try_from(*c).ok()?;
        }
        Some(Candidate {
            table,
            columns,
            equal: served.equal.len() as u8,
            range: served.range.is_some(),
            exact: served.exact,
            scans: 0,
            read: 0,
            found: 0,
            entries: 0,
            saved: 0,
            noted: 0,
        })
    }

    fn is_same(&self, o: &Candidate) -> bool {
        let of = |c: &Candidate| (c.table, c.columns, c.equal, c.range, c.exact);
        of(self) == of(o)
    }

    fn columns(&self) -> &[u16] {
        &self.columns[..usize::from(self.equal) + usize::from(self.range)]
    }

    fn equal(&self) -> &[u16] {
        &self.columns[..usize::from(self.equal)]
    }

    fn range(&self) -> Option<u16> {
        self.range.then(|| self.columns[usize::from(self.equal)])
    }

    /// A scan told `now` what it did in all, and `before` the last time.
    fn add(&mut self, [before, now]: [&Scanned; 2]) {
        let (old, new) = (saved(before), saved(now));
        // What it had seemed to save may prove wrong by its end.
        let add = |to: &mut u64, of: fn(&Scanned) -> u64| {
            let (old, new) = (old.map_or(0, |_| of(before)), new.map_or(0, |_| of(now)));
            *to = (*to + new).saturating_sub(old);
        };
        add(&mut self.scans, |s| s.ends.into());
        add(&mut self.read, |s| s.read);
        add(&mut self.found, |s| s.found);
        self.saved = (self.saved + new.unwrap_or(0)).saturating_sub(old.unwrap_or(0));
    }

    fn wrote(&mut self, entries: u64) {
        self.entries += entries;
        self.saved = self.saved.saturating_sub(entries * ENTRY);
    }
}

/// The nanoseconds that an index would have saved a scan. None if it would find too many rows: then the
/// scan would not use it, and says nothing against it.
fn saved(s: &Scanned) -> Option<u64> {
    let each = if s.looked_up { LOOKED_UP } else { PASSED };
    let cost = s.found * LOOKED_UP + s.keys * BEGUN;
    (s.read * each).checked_sub(cost).filter(|s| *s > 0)
}

/// How many candidates the databases of a node keep together.
#[derive(Default)]
pub(crate) struct Kept(AtomicUsize);

impl Kept {
    fn takes_one(&self) -> bool {
        let most = NODE / size_of::<Candidate>();
        let more = |n| (n < most).then_some(n + 1);
        self.0.fetch_update(Relaxed, Relaxed, more).is_ok()
    }
}

/// The candidates of one database.
pub(crate) struct Advice {
    /// There are some: asked by every write.
    any: AtomicBool,
    all: Mutex<Vec<Candidate>>,
    kept: Arc<Kept>,
    /// Some are to be written.
    due: AtomicBool,
    /// Those that left and have a note yet.
    gone: Mutex<Vec<Candidate>>,
    /// When its indexes were read.
    pub(crate) uses: Arc<Uses>,
}

impl Advice {
    pub(crate) fn new(kept: Arc<Kept>) -> Advice {
        Advice {
            any: AtomicBool::new(false),
            all: Mutex::default(),
            kept,
            due: AtomicBool::new(false),
            gone: Mutex::default(),
            uses: Arc::default(),
        }
    }

    /// A scan of `table`, for which `served` would have been of use, told what it did until the last
    /// time and until now.
    pub(crate) fn scanned(&self, table: u32, served: &Served, told: [&Scanned; 2]) {
        let Some(mut new) = Candidate::new(table, served) else {
            return;
        };
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = all.iter_mut().find(|c| c.is_same(&new)) {
            c.add(told);
            return self.ask_if(c.is_due());
        }
        new.add(told);
        if new.saved == 0 {
            return;
        }
        self.ask_if(new.is_due());
        if all.len() < MOST && self.kept.takes_one() {
            all.push(new);
            self.any.store(true, Relaxed);
        } else if let Some(least) = all.iter_mut().min_by_key(|c| c.saved) {
            let left = std::mem::replace(least, new);
            drop(all);
            if left.noted > 0 {
                self.leaves(left);
            }
        }
    }

    /// Has some written soon, if `due`.
    fn ask_if(&self, due: bool) {
        if due {
            self.due.store(true, Relaxed);
        }
    }

    /// Its note goes. If so many leave at once that one is forgotten, the database has it again when it is opened next.
    fn leaves(&self, left: Candidate) {
        let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
        if gone.len() < MOST {
            gone.push(left);
        }
        self.ask_if(true);
    }

    /// `program` ran.
    pub(crate) fn ran(&self, program: &Program, ran: &Ran) {
        let main = match program {
            Program::With(w) => {
                for (part, rows) in w.before.iter().chain(&w.after).zip(&ran.beside) {
                    self.wrote(part.write.table.id, *rows, &part.write.kind);
                }
                &w.main
            }
            main => main,
        };
        if let Program::Write(w) = main {
            self.wrote(w.table.id, ran.count, &w.kind);
        }
    }

    /// A statement of this kind wrote `rows` rows of `table`. One that comes or goes has an entry in every
    /// index; one that changes has two in those with a column that is set. A `MERGE` counts as what it
    /// may do that costs most, as nobody counts apart what it does.
    pub(crate) fn wrote(&self, table: u64, rows: u64, kind: &WriteKind) {
        if rows == 0 || !self.any.load(Relaxed) {
            return;
        }
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        for c in all.iter_mut().filter(|c| u64::from(c.table) == table) {
            let has = |set: &[usize]| {
                let one = |x: &u16| set.contains(&usize::from(*x));
                c.columns().iter().any(one)
            };
            let changes = |set| if has(set) { 2 * rows } else { 0 };
            c.wrote(match kind {
                WriteKind::Insert | WriteKind::Delete => rows,
                WriteKind::Update(set) => changes(set),
                WriteKind::Merge(_, m) => {
                    let moves = m.actions.iter().any(|a| *a != Action::Update);
                    changes(&m.updates).max(if moves { rows } else { 0 })
                }
            });
            self.ask_if(c.is_due());
        }
    }
}

impl Drop for Advice {
    fn drop(&mut self) {
        let all = self.all.get_mut().unwrap_or_else(PoisonError::into_inner);
        self.kept.0.fetch_sub(all.len(), Relaxed);
    }
}

#[cfg(test)]
mod tests;
