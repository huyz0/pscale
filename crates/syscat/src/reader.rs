//! The system tables as the executor reads them.

use std::ops::Range;
use std::sync::Arc;

use pscale_catalog::Snapshot;
use pscale_catalog::key::{self, KeyRange};
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::ops::{KeyEnd, RowCursor};
use pscale_exec::plan::TableRef;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::TableDef;

use crate::directory::Directory;
use crate::made::{self, Of, Wanted};
use crate::rows::Rows;
use crate::tables::{self, FIRST_OWN, Table};

type Cursor = Box<dyn RowCursor + Send>;

/// Whether table `id` is a system table.
pub fn is_system(id: u64) -> bool {
    id < u64::from(FIRST_OWN)
}

/// The system table `name` in `schema`.
pub fn table(schema: &str, name: &str) -> Option<Arc<TableDef>> {
    Some(Arc::clone(&tables::named(schema, name)?.def))
}

/// About how many rows system table `id` has.
pub fn rows(id: u32, catalog: &Snapshot) -> Option<f64> {
    let table = tables::by_id(id.into())?;
    let stored = table.stored().map_or(0, Rows::len);
    Some((stored + made::count(table, catalog)).max(1) as f64)
}

/// The system tables of one statement: what they show is made of the catalog that it sees.
pub struct Reader<'a> {
    /// That catalog.
    pub catalog: &'a Snapshot,
    /// Whose session it is.
    pub directory: &'a Directory,
    /// The database.
    pub db: u64,
    /// What pays for the rows that are made.
    pub budget: &'a MemoryBudget,
}

/// The values of the first column of a key that `values` begin with.
fn first<'a>(values: impl Iterator<Item = &'a [Datum]>) -> Wanted {
    let one = |v: &[Datum]| match v.first() {
        Some(Datum::Oid(v)) => Some(*v),
        _ => None,
    };
    let Some(mut all) = values.map(one).collect::<Option<Vec<u32>>>() else {
        return Wanted::All;
    };
    all.sort_unstable();
    all.dedup();
    Wanted::These(all)
}

impl Reader<'_> {
    fn found(&self, table: &TableRef) -> Result<&'static Table> {
        tables::by_id(table.id).ok_or_else(|| {
            let e = format!("system table {} is not there", table.id);
            ExecError::new(SqlState::DataCorrupted, e)
        })
    }

    fn cursor(&self, table: &TableRef, ranges: &[KeyRange], wanted: &Wanted) -> Result<Found> {
        let table = self.found(table)?;
        let stored = table.stored()?;
        let mut made = Rows::default();
        let of = Of {
            catalog: self.catalog,
            directory: self.directory,
            // A number is what a client reads of it.
            db: self.db as u32,
        };
        let mut held = self.budget.reservation();
        made::make(table, &of, wanted, &mut made, &mut held)?;
        let made = made.sorted();
        let spans = ranges.iter().map(|r| (stored.within(r), made.within(r)));
        let rows = spans.clone().map(|(a, b)| a.len() + b.len()).sum();
        held.grow(rows * size_of::<u32>())?;
        let mut order = Vec::with_capacity(rows);
        for (a, b) in spans {
            merge(stored, &made, a, b, &mut order);
        }
        let mut hidden = Vec::new();
        for k in made::in_place(table, &of)? {
            let mut key = Vec::new();
            key::find(&mut key, &k)?;
            hidden.push(key);
        }
        if !hidden.is_empty() {
            hidden.sort_unstable();
            let is = |i: u32| hidden.binary_search_by(|k| (**k).cmp(stored.key(i as usize)));
            order.retain(|&i| i & MADE != 0 || is(i).is_err());
        }
        Ok(Found {
            stored,
            made,
            order,
            next: 0,
            _held: held,
        })
    }

    /// `TableSource::scan`.
    pub fn scan(&self, table: &TableRef) -> Result<Cursor> {
        let found = self.cursor(table, &[key::all(&[])], &Wanted::All)?;
        Ok(Box::new(found))
    }

    /// `TableSource::get`.
    pub fn get(&self, table: &TableRef, values: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        let one = [values.to_vec()];
        let mut found = self.probe(table, &one)?;
        let next = found.next_row()?;
        row.clear();
        row.extend_from_slice(next.unwrap_or_default());
        Ok(next.is_some())
    }

    /// `TableSource::range`, of the primary key: a system table has no other index.
    pub fn range(
        &self,
        table: &TableRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Cursor> {
        let range = key::range(&[], lo, hi)?;
        // One number if both ends begin with it.
        let ends = [lo, hi].map(|e| e.map_or(&[][..], |e| e.values));
        let wanted = match (ends[0].first(), ends[1].first()) {
            (Some(Datum::Oid(a)), Some(Datum::Oid(b))) if a == b => first(ends.into_iter()),
            _ => Wanted::All,
        };
        Ok(Box::new(self.cursor(table, &[range], &wanted)?))
    }

    /// `TableSource::probe`, likewise.
    pub fn probe(&self, table: &TableRef, keys: &[Vec<Datum>]) -> Result<Cursor> {
        let mut ranges = Vec::with_capacity(keys.len());
        for k in keys {
            let mut start = Vec::new();
            if key::find(&mut start, k)? {
                ranges.push(start);
            }
        }
        ranges.sort_unstable();
        ranges.dedup();
        let ranges: Vec<KeyRange> = ranges.iter().map(|k| key::all(k)).collect();
        let wanted = first(keys.iter().map(Vec::as_slice));
        Ok(Box::new(self.cursor(table, &ranges, &wanted)?))
    }
}

/// Marks a row that was made, in the order of a [`Found`].
const MADE: u32 = 1 << 31;

/// Appends rows `a` of the one and `b` of the other, in the order of their keys.
fn merge(
    stored: &Rows,
    made: &Rows,
    mut a: Range<usize>,
    mut b: Range<usize>,
    order: &mut Vec<u32>,
) {
    // Mostly the numbers of a user's objects are above all others.
    while !a.is_empty() && !b.is_empty() {
        if stored.key(a.start) <= made.key(b.start) {
            order.extend(a.next().map(|i| i as u32));
        } else {
            order.extend(b.next().map(|i| i as u32 | MADE));
        }
    }
    order.extend(a.map(|i| i as u32));
    order.extend(b.map(|i| i as u32 | MADE));
}

/// Rows that were found, recorded ones and made ones.
struct Found {
    stored: &'static Rows,
    made: Rows,
    order: Vec<u32>,
    next: usize,
    _held: Reservation,
}

impl Found {
    fn row(&self, i: u32) -> &[u8] {
        match i & MADE {
            0 => self.stored.row(i as usize),
            _ => self.made.row((i & !MADE) as usize),
        }
    }
}

impl RowCursor for Found {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let i = self.order.get(self.next).copied();
        self.next += usize::from(i.is_some());
        Ok(i.map(|i| self.row(i)))
    }

    fn turn(&mut self) -> Result<()> {
        self.order.reverse();
        Ok(())
    }

    fn lends(&self) -> bool {
        true
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        let from = self.next;
        self.next = self.order.len().min(from + max);
        let this = &*self;
        rows.extend(this.order[from..this.next].iter().map(|&i| this.row(i)));
        Ok(())
    }
}
