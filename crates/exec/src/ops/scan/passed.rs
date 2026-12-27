//! A long scan tells its session how many rows it passed, and how many of them an index would have found.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::Access;
use super::wants::{First, Keys, Wants};
use crate::batch::{Batch, Sel};
use crate::eval::qual;
use crate::expr::Expr;
use crate::ops::{Context, Lacked};
use crate::plan::{IndexRef, SortKey, TableRef};
use crate::scalar::session::{Passing, Scanned, Served};

/// To pass no more rows costs less than to think about it.
const LONG: u64 = 4_096;

/// One batch of so many tells how many rows a part of the filter lets through; and so often a scan
/// tells what it did, as one that is dropped half way says no more.
const EACH: u32 = 32;

/// What a scan counts of the rows that it passes, over all its runs in a statement.
#[derive(Default)]
pub(super) struct Passed {
    /// The rows of this run, and what it counted since it told last.
    run: u64,
    new: Counts,
    /// Of these, those of the runs before this.
    before: Counts,
    /// This run has ended, or it is another scan's: what follows are parts of the same rows.
    ended: bool,
    /// Made once it is asked for, or has a copy.
    of: OnceLock<Arc<Subject>>,
    wants: Wants,
    state: State,
}

/// Numbers of rows, and of runs.
#[derive(Clone, Copy, Default)]
struct Counts {
    read: u64,
    kept: u64,
    /// The rows of the batches that were tested by what the index stands for, and those it let through.
    tested: u64,
    found: u64,
    /// The rows of the batches that were tested by the keys wanted, and those that had one.
    given: u64,
    keyed: u64,
    ends: u32,
    /// Keys to look up in the runs that ended.
    keys: u64,
}

#[derive(Default)]
enum State {
    /// Not long yet.
    #[default]
    Short,
    /// No index would help, or nobody asks.
    Unserved,
    Served(Box<Asked>),
}

/// What there is once an index would help.
struct Asked {
    served: Served,
    batches: u32,
    /// The next rows that the scan gives are tested by the keys wanted.
    keys_next: bool,
    sel: Vec<u32>,
    hashes: Vec<u64>,
}

/// What a scan tells about, which its copies tell about too: they only know the rows that they are fed.
pub(super) struct Subject {
    table: Arc<TableRef>,
    index: Option<IndexRef>,
    held: Vec<Expr>,
    by_key: bool,
    /// What it and its copies told: whether an index would have saved something is known of all of it.
    told: Mutex<Counts>,
}

/// The scan that it counts for.
pub(super) struct Of<'s> {
    pub table: &'s Arc<TableRef>,
    /// The divided table, while `table` is the one partition that is read.
    pub whole: Option<&'s Arc<TableRef>>,
    pub access: &'s Access,
    pub filter: Option<&'s Expr>,
    /// The filter tests what the access stands for too, as the whole table is read.
    pub all_tested: bool,
    /// It finds its rows by the keys of a join.
    pub by_key: bool,
}

/// It for a scan, by its fields, as its rows may be lent meanwhile.
macro_rules! of {
    ($scan:ident) => {
        Of {
            table: &$scan.table,
            whole: $scan.whole.as_ref().map(|w| &w.0),
            access: &$scan.access,
            filter: $scan.filter.as_ref(),
            all_tested: $scan.all_tested,
            by_key: $scan.by_key,
        }
    };
}
pub(super) use of;

impl Of<'_> {
    fn subject(&self) -> Subject {
        let index = match self.access {
            _ if self.all_tested => None,
            Access::Range { index, .. } | Access::Probe { index, .. } => Some(index.clone()),
            Access::All | Access::Key(_) => None,
        };
        Subject {
            table: Arc::clone(self.whole.unwrap_or(self.table)),
            held: match index {
                Some(_) => self.access.tests(self.table),
                None => Vec::new(),
            },
            index,
            by_key: self.by_key,
            told: Mutex::default(),
        }
    }
}

impl Subject {
    fn ask(&self, filter: Option<&Expr>, wants: &Wants, cx: &Context<'_>) -> Option<Served> {
        // Rows found by a join's keys are found by an index already.
        if self.by_key {
            return None;
        }
        cx.env.session?.server()?.passing(&Passing {
            table: &self.table,
            index: self.index.as_ref(),
            held: &self.held,
            filter,
            keys: wants.keys.as_ref().map_or(&[], |k| &k.columns),
            order: wants.first.as_ref().map_or(&[], |f| &f.keys),
            first: wants.first.as_ref().map_or(0, |f| f.rows),
        })
    }

    /// What an index would have had to do for these.
    fn scanned(&self, c: &Counts, served: &Served, wants: &Wants) -> Scanned {
        let mut found = match served.test {
            None => c.kept,
            Some(_) => part(c.read, c.found, c.tested).unwrap_or(0),
        };
        if wants.keys.is_some() {
            found = part(found, c.keyed, c.given).unwrap_or(found);
        } else if let Some(first) = wants.first.as_ref().filter(|_| served.ordered) {
            // Read until so many pass the rest of the filter, in each run.
            let rows = first.rows.saturating_mul(u64::from(c.ends));
            found = part(found, rows.min(c.kept), c.kept).unwrap_or(found);
        }
        Scanned {
            read: c.read,
            found,
            ends: c.ends,
            keys: c.keys,
            looked_up: self.index.as_ref().is_some_and(|i| i.id != 0),
        }
    }
}

impl Counts {
    fn add(&mut self, o: Counts) {
        self.read += o.read;
        self.kept += o.kept;
        self.tested += o.tested;
        self.found += o.found;
        self.given += o.given;
        self.keyed += o.keyed;
        self.ends += o.ends;
        self.keys += o.keys;
    }

    /// Without `o`, which are among these.
    fn less(&mut self, o: Counts) {
        self.read -= o.read;
        self.kept -= o.kept;
        self.tested -= o.tested;
        self.found -= o.found;
        self.given -= o.given;
        self.keyed -= o.keyed;
        self.ends -= o.ends;
        self.keys -= o.keys;
    }
}

impl Passed {
    /// For a copy of the scan `of` that reads a part of its rows.
    pub(super) fn copy(&self, of: &Of<'_>) -> Self {
        let subject = self.of.get_or_init(|| Arc::new(of.subject()));
        Passed {
            ended: true,
            of: Arc::clone(subject).into(),
            wants: self.wants.clone(),
            ..Self::default()
        }
    }

    /// It finds its rows in another way from now on.
    pub(super) fn anew(&mut self) {
        *self = Passed {
            wants: std::mem::take(&mut self.wants),
            ..Passed::default()
        };
    }

    /// What a join wants. Of several the one with the fewest keys; once an index was named for some, of
    /// those with the same columns.
    pub(super) fn lacks(
        &mut self,
        columns: &[Option<usize>],
        keys: &Arc<Lacked>,
        projection: &[usize],
    ) {
        let Some(new) = Keys::new(columns, keys, projection) else {
            return;
        };
        let have = self.wants.keys.as_ref();
        let fewer = self.wants.old || have.is_none_or(|k| new.of.count < k.of.count);
        let same = have.is_some_and(|k| k.columns == new.columns);
        if have.is_none() {
            // Earlier runs had no keys, and would have read the whole table with an index too.
            self.new.less(self.before);
            if !matches!(self.state, State::Short) {
                // The filter let no row through for so long that the join comes late: it is asked anew.
                (self.state, self.of) = (State::Short, OnceLock::new());
            }
        }
        if fewer && (same || matches!(self.state, State::Short)) {
            (self.wants.keys, self.wants.old) = (Some(Arc::new(new)), false);
            self.want();
        }
    }

    /// Asks for the keys that rows are to be tested by, if an index would help.
    fn want(&mut self) {
        if let (State::Served(a), Some(k)) = (&mut self.state, &self.wants.keys) {
            a.keys_next = true;
            k.ask();
        }
    }

    /// What a sort wants.
    pub(super) fn first(&mut self, keys: &[SortKey], rows: u64, projection: &[usize]) {
        if matches!(self.state, State::Short) {
            self.wants.first = First::new(keys, rows, projection).map(Arc::new);
        }
    }

    /// The scan begins anew.
    pub(super) fn again(&mut self) {
        // Whoever wanted no more of the last run ended it.
        if self.run > 0 && !self.ended {
            self.ends();
        }
        (self.run, self.ended) = (0, false);
        self.before = self.new;
        self.wants.old = self.wants.keys.is_some();
    }

    /// This run is over, or the part of it that a copy read.
    fn ends(&mut self) {
        if self.wants.old {
            // Its join asked for no keys, so it would have read the whole table with an index too.
            self.new = self.before;
        } else if !self.ended {
            self.new.ends += 1;
            self.new.keys += self.wants.keys.as_ref().map_or(1, |k| k.of.count);
        }
        self.ended = true;
    }

    fn tell(&mut self, cx: &Context<'_>) {
        let (State::Served(a), Some(of)) = (&mut self.state, self.of.get()) else {
            return;
        };
        if let Some(host) = cx.env.session.and_then(|s| s.server()) {
            // Held until it is told, so that each of the copies says what comes after the last.
            let mut all = of.told.lock().unwrap_or_else(PoisonError::into_inner);
            let before = of.scanned(&all, &a.served, &self.wants);
            all.add(std::mem::take(&mut self.new));
            let now = of.scanned(&all, &a.served, &self.wants);
            host.scanned(&of.table, &a.served, &before, &now);
            self.before = Counts::default();
        }
    }

    /// The filter has seen `n` rows and left `kept` of them. `batch` is what it has seen.
    pub(super) fn count(
        &mut self,
        n: usize,
        kept: usize,
        batch: Option<&Batch>,
        of: &Of<'_>,
        cx: &Context<'_>,
    ) {
        self.run += n as u64;
        self.new.read += n as u64;
        self.new.kept += kept as u64;
        match &mut self.state {
            State::Unserved => return,
            State::Short if self.new.read <= LONG => return,
            State::Short => {
                let subject = self.of.get_or_init(|| Arc::new(of.subject()));
                let served = subject.ask(of.filter, &self.wants, cx);
                self.state = served.map_or(State::Unserved, |served| {
                    State::Served(Box::new(Asked::new(served)))
                });
            }
            State::Served(_) => {}
        }
        // Many short runs tell together.
        if let State::Served(asked) = &mut self.state
            && asked.count(batch, &mut self.new, cx)
        {
            self.want();
            // What keys and an order cost is known at the end, and is told with all that they save.
            if self.new.read > LONG && self.wants.keys.is_none() && self.wants.first.is_none() {
                self.tell(cx);
            }
        }
    }

    /// The scan has read `n` rows, and has no filter.
    #[inline]
    pub(super) fn unfiltered(&mut self, n: usize, of: &Of<'_>, cx: &Context<'_>) {
        if self.wants.keys.is_some() || self.wants.first.is_some() {
            self.count(n, n, None, of, cx);
        }
    }

    /// The scan gives `batch`, those of the rows counted last that are left.
    #[inline]
    pub(super) fn gives(&mut self, batch: &Batch) {
        if self.wants.keys.is_some() {
            self.gives_keyed(batch);
        }
    }

    fn gives_keyed(&mut self, batch: &Batch) {
        let (State::Served(a), Some(keys)) = (&mut self.state, &self.wants.keys) else {
            return;
        };
        if a.keys_next {
            a.sel.clear();
            batch.live().for_each(|i| a.sel.push(i as u32));
            if let Some(met) = keys.meets(batch, &a.sel, &mut a.hashes) {
                a.keys_next = false;
                self.new.given += a.sel.len() as u64;
                self.new.keyed += met;
            }
        }
    }

    /// There are no more rows.
    pub(super) fn end(&mut self, cx: &Context<'_>) {
        self.ends();
        if self.run > LONG || self.new.read > LONG {
            self.tell(cx);
        }
    }
}

/// So much of `n` as `a` is of `b`.
fn part(n: u64, a: u64, b: u64) -> Option<u64> {
    n.saturating_mul(a).checked_div(b)
}

impl Asked {
    fn new(served: Served) -> Self {
        Asked {
            served,
            batches: 0,
            keys_next: false,
            sel: Vec::new(),
            hashes: Vec::new(),
        }
    }

    /// Whether one in so many is due, after this batch, which is tested then.
    fn count(&mut self, batch: Option<&Batch>, to: &mut Counts, cx: &Context<'_>) -> bool {
        let due = self.batches.is_multiple_of(EACH);
        self.batches = self.batches.wrapping_add(1);
        if due && let (Some(test), Some(batch)) = (&self.served.test, batch) {
            // What fails here fails the scan where it matters.
            if qual(test, batch, Sel::All(batch.len), &cx.env, &mut self.sel).is_ok() {
                to.tested += batch.len as u64;
                to.found += self.sel.len() as u64;
            }
        }
        due
    }
}
