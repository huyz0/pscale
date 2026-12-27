//! The table scans: every row, an index's range, or one primary key.

mod fields;
mod keys;
mod part;
mod passed;
mod rows;
mod wants;
mod whole;

use std::sync::Arc;

use super::basic::{filter_or_defer, place, reset};
use super::{
    BoxedOp, Context, Cut, KeyEnd, Known, Lacked, OUT_ROWS, Operator, Part, RowCursor, Told,
    Wanted, WantedKeys,
};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{IndexRef, KeyBound, KeyPart, SortKey, TableRef};
use crate::row::{Decoder, Gathered, Late};
use crate::types::Schema;
use fields::Read;
pub use keys::sole_row;
use keys::{all_keys, before_nulls, end_values, key_end, key_values};
use passed::{Of, Passed, of};
use rows::{Rows, again};
use whole::By;

/// Which rows of its table a scan reads.
#[derive(Clone, Debug)]
pub enum Access {
    /// Every one.
    All,
    /// Those in a range of an index; the bounds are evaluated once, when
    /// the scan opens, and a null one is a range without rows.
    Range {
        /// The index.
        index: IndexRef,
        /// The low end, or unbounded.
        lo: Option<KeyBound>,
        /// The high end, or unbounded.
        hi: Option<KeyBound>,
        /// Without the nulls of the column after those the ends have values for.
        not_null: bool,
        /// From the last row to the first.
        backward: bool,
        /// Its rows must come in the index's order.
        ordered: bool,
    },
    /// Those whose first index columns equal one of several keys.
    Probe {
        /// The index.
        index: IndexRef,
        /// What each of those columns is to equal.
        key: Vec<KeyPart>,
        /// From the last row to the first.
        backward: bool,
        /// Its rows must come in the index's order.
        ordered: bool,
    },
    /// The one with this primary key; a null value is a key no row has.
    Key(Vec<Expr>),
}

/// What reads row values.
enum Reader {
    Many(Box<Late>),
    One(Decoder),
}

/// A scan of a table's rows, all or those an index finds, with an optional
/// filter, decoding only the columns the filter and the projection read.
pub struct Scan {
    table: Arc<TableRef>,
    /// The divided table and its indexes, while `table` is the one partition that is read.
    whole: Option<part::Whole>,
    projection: Vec<usize>,
    filter: Option<Expr>,
    schema: Arc<Schema>,
    wanted: Vec<bool>,
    access: Access,
    /// What is left to read, once opened.
    rows: Rows,
    /// Reads the table's row values, planned when the scan opens: many, or a primary key's.
    reader: Option<Reader>,
    /// Rows copied to be read together, from a cursor that does not lend them.
    gathered: Gathered,
    /// Room for the places of a batch's rows, empty between batches.
    slots: Vec<&'static [u8]>,
    /// By the table's columns: whether the filter reads it.
    tested: Vec<bool>,
    /// The table's columns, refilled per batch (unread ones stay empty).
    cols: Vec<Column>,
    sel: Vec<u32>,
    /// The rows a sort above still wants, by a column of the table.
    cut: Option<Cut>,
    /// An error held back until more rows are asked for.
    pending: Option<ExecError>,
    /// What the keys it looks up take.
    held: Option<Reservation>,
    /// How rows are found by keys, how many columns the range has values for, whether only by keys; and
    /// which are asked for.
    index: Option<(IndexRef, usize, bool)>,
    keys: Option<(Arc<WantedKeys>, Vec<By>)>,
    /// The rows of its next batch at most: few first if few are expected.
    most: usize,
    /// It has its rows from [`Operator::feed`] only.
    copy: bool,
    read: Read,
    dropped: u64,
    /// It finds its rows by the keys that it is asked for.
    by_key: bool,
    /// The filter tests what the range or the keys of the access stand for too.
    all_tested: bool,
    /// What it tells its session of the rows it passes.
    passed: Passed,
}

impl Scan {
    /// A scan of `table`'s rows by `access`, yielding `projection`'s columns where `filter`
    /// (over the table's columns) is true.
    pub fn new(
        table: impl Into<Arc<TableRef>>,
        access: Access,
        projection: Vec<usize>,
        filter: Option<Expr>,
        schema: impl Into<Arc<Schema>>,
    ) -> Scan {
        let table = table.into();
        let mut wanted = vec![false; table.columns.len()];
        projection.iter().for_each(|&i| wanted[i] = true);
        let tested = vec![false; table.columns.len()];
        let mut scan = Scan {
            table,
            whole: None,
            projection,
            filter,
            schema: schema.into(),
            wanted,
            access,
            rows: Rows::None,
            reader: None,
            gathered: Gathered::default(),
            slots: Vec::new(),
            tested,
            cols: Vec::new(),
            sel: Vec::new(),
            cut: None,
            pending: None,
            held: None,
            index: None,
            keys: None,
            most: OUT_ROWS,
            copy: false,
            read: Read::default(),
            dropped: 0,
            by_key: false,
            all_tested: false,
            passed: Passed::default(),
        };
        scan.reads_of_filter();
        scan
    }
}

/// With more keys than so many a scan by an index is never one of the whole table.
const COMPARED: usize = 16;

impl Scan {
    /// The same, for which `index` finds rows by their keys: many of them too, or `only` else are many
    /// read from the table. The scan is of the whole table, or of the rows with some values, so many, in
    /// the first columns of an index.
    pub fn keyed(mut self, index: Option<(&IndexRef, usize, bool)>) -> Scan {
        self.index = index.map(|(i, pins, only)| (i.clone(), pins, only));
        self
    }

    /// Finds the rows and plans their decoding.
    fn open(&mut self, cx: &Context<'_>) -> Result<()> {
        let mut capacity = self.most;
        self.leave_part();
        if self.table.is_divided() {
            self.find_part(cx)?;
        }
        if let Some(rows) = self.asked(cx)? {
            self.rows = rows;
            return self.plan(capacity, &cx.env);
        }
        self.rows = match &self.access {
            Access::All => {
                let mut all = cx.source.scan(&self.table)?;
                all.knows(&self.table, &self.wanted);
                self.begun(all, false)?
            }
            Access::Range {
                index,
                lo,
                hi,
                not_null,
                backward,
                ordered,
            } => {
                let (l, h) = (
                    end_values(lo.as_ref(), &cx.env)?,
                    end_values(hi.as_ref(), &cx.env)?,
                );
                match (l, h) {
                    (Ok(l), Ok(h)) => {
                        let (l, h) = (key_end(&l, lo), key_end(&h, hi));
                        let nulls = not_null.then(|| before_nulls(l, h)).flatten();
                        let nulls = nulls.as_deref().map(|values| KeyEnd {
                            values,
                            inclusive: false,
                        });
                        let rows = cx.source.range(&self.table, index, l, nulls.or(h))?;
                        let free = !(*ordered || *backward);
                        self.found(rows, *backward, free, cx)?
                    }
                    _ => Rows::None,
                }
            }
            Access::Probe {
                index,
                key,
                backward,
                ordered,
            } => {
                let mut room = cx.env.budget.map(MemoryBudget::reservation);
                let keys = all_keys(key, &cx.env, room.as_mut())?;
                self.held = room;
                if keys.is_empty() {
                    Rows::None
                } else {
                    if index.unique && key.len() == index.columns.len() {
                        capacity = keys.len().min(self.most);
                    }
                    let rows = cx.source.probe(&self.table, index, &keys)?;
                    // Each row of the table would be compared with each of them.
                    let free = !(*ordered || *backward) && keys.len() <= COMPARED;
                    self.found(rows, *backward, free, cx)?
                }
            }
            Access::Key(key) => {
                capacity = 1;
                let mut row = Vec::new();
                match key_values(key, &cx.env)? {
                    Some(k) if cx.source.get(&self.table, &k, &mut row)? => Rows::One(row),
                    _ => Rows::None,
                }
            }
        };
        self.plan(capacity, &cx.env)
    }

    /// The rows of `cursor`, which gave none yet.
    fn begun(&self, mut cursor: Box<dyn RowCursor + Send>, backward: bool) -> Result<Rows> {
        if backward {
            cursor.turn()?;
        }
        if self.most < OUT_ROWS {
            cursor.expect(self.most);
        }
        Ok(Rows::Cursor(cursor))
    }
}

impl Operator for Scan {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {
        if let Rows::Cursor(c) = &mut self.rows {
            c.rest();
        }
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        cx.check()?;
        if self.reader.is_none() {
            if self.copy {
                self.plan(OUT_ROWS, &cx.env)?;
            } else {
                self.open(cx)?;
            }
        } else if self.read.late {
            self.reader = Some(Reader::Many(Box::new(self.late(&cx.env))));
        }
        let mut rows = again(std::mem::take(&mut self.slots));
        let n = match self.reader.as_mut() {
            Some(Reader::Many(late)) => {
                let Rows::Cursor(c) = &mut self.rows else {
                    return Ok(false);
                };
                self.gathered.fill(c.as_mut(), self.most, &mut rows)?;
                if rows.len() == self.most {
                    self.most = (self.most * 4).min(OUT_ROWS);
                }
                if rows.is_empty() {
                    self.rows = Rows::None;
                    self.passed.end(cx);
                    return Ok(false);
                }
                // A filter's columns first: the others may be read of few rows.
                let all = self.filter.is_none() && self.cut.is_none();
                late.first(&rows, &mut self.cols, |c| all || self.tested[c])?;
                rows.len()
            }
            Some(Reader::One(decoder)) => {
                let columns = self.cols.iter_mut().zip(&self.wanted);
                columns.filter(|(_, w)| **w).for_each(|(c, _)| reset(c));
                let one = self.rows.next(decoder, &mut self.cols)?;
                decoder.finish(&mut self.cols);
                usize::from(one)
            }
            None => unreachable!("opened above"),
        };
        if n == 0 {
            return Ok(false);
        }
        if self.filter.is_none() {
            self.passed.unfiltered(n, &of!(self), cx);
        }
        let (mut sel, mut n) = (None, n);
        if self.filter.is_some() || self.cut.is_some() {
            // The filter reads the table's columns by ordinal; unread ones
            // are empty and never touched.
            let view = Batch {
                columns: std::mem::take(&mut self.cols),
                len: n,
                sel: None,
            };
            let (env, kept) = (&cx.env, &mut self.sel);
            let r = self.filter.as_ref().map_or(Ok(()), |f| {
                filter_or_defer(f, &view, Sel::All(n), env, kept, &mut self.pending)
            });
            if self.filter.is_some() {
                let kept = self.sel.len();
                self.passed.count(n, kept, Some(&view), &of!(self), cx);
            }
            self.cols = view.columns;
            r?;
            if let Some(cut) = &self.cut {
                let all = self.filter.is_none();
                cut.keep(&self.cols[cut.column], n, &mut self.sel, all);
            }
            self.dropped += (n - self.sel.len()) as u64;
            if let Some(Reader::Many(late)) = &mut self.reader {
                let kept = self.sel.len();
                let few = kept * 4 < n * 3;
                late.rest(&rows, &mut self.cols, (&self.sel, few), |c| !self.tested[c])?;
                if few {
                    for &c in &self.projection {
                        if self.tested[c] && self.cols[c].len() == n {
                            self.cols[c].keep(&self.sel);
                        }
                    }
                    n = kept;
                }
                if n != kept {
                    sel = Some(std::mem::take(&mut self.sel));
                }
            } else {
                sel = Some(std::mem::take(&mut self.sel));
            }
        }
        self.slots = again(rows);
        place(out, &mut self.cols, &self.projection, n)?;
        if let Some(s) = sel {
            // Hand the selection over and take the old one back to reuse.
            self.sel = out.sel.replace(s).unwrap_or_default();
        } else {
            out.sel = None;
        }
        self.passed.gives(out);
        Ok(true)
    }

    fn told(&self) -> Told {
        Told {
            dropped: self.dropped,
            by_key: self.by_key,
            ..Told::default()
        }
    }

    fn cut(&mut self, mut cut: Cut) {
        if let (Some(Reader::Many(_)), Some(&c)) = (&self.reader, self.projection.get(cut.column)) {
            cut.column = c;
            if !std::mem::replace(&mut self.tested[c], true) {
                self.reader = Some(Reader::Many(Box::new(self.many())));
            }
            self.cut = Some(cut);
        }
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        let c = self.projection[column];
        if self.projection.iter().filter(|p| **p == c).count() == 1 {
            self.read.above.push((c, names));
        }
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        // Each row makes such a call, whether it is wanted or not.
        !self.filter.as_ref().is_some_and(Expr::is_volatile) && !self.parts(columns).is_empty()
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        let parts = self.parts(&keys.columns);
        self.keys = Some((Arc::clone(&keys.keys), parts));
        self.rows = Rows::None;
        self.reader = None;
        self.pending = None;
        // What it reads now is another way to the rows.
        self.passed = Passed::default();
        Ok(())
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        if !self.filter.as_ref().is_some_and(Expr::is_volatile) {
            self.passed.lacks(columns, keys, &self.projection);
        }
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        self.passed.first(keys, rows, &self.projection);
    }

    fn again(&mut self) -> bool {
        (self.rows, self.reader, self.pending) = (Rows::None, None, None);
        (self.keys, self.held, self.cut) = (None, None, None);
        self.passed.again();
        !self.copy
    }

    fn expect(&mut self, rows: usize) {
        // Of a filtered scan nobody knows how many rows it takes.
        let passing = if self.filter.is_some() { 4 } else { 1 };
        self.most = rows.saturating_mul(passing).clamp(1, OUT_ROWS);
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        let parts = self.copy || matches!(self.rows, Rows::Cursor(_));
        let fine = parts && self.filter.iter().all(|f| known.allows(f));
        fine.then(|| {
            Box::new(Scan {
                table: Arc::clone(&self.table),
                whole: None,
                projection: self.projection.clone(),
                filter: self.filter.clone(),
                schema: Arc::clone(&self.schema),
                wanted: self.wanted.clone(),
                access: Access::All,
                rows: Rows::None,
                reader: None,
                gathered: Gathered::default(),
                slots: Vec::new(),
                tested: self.tested.clone(),
                cols: Vec::new(),
                sel: Vec::new(),
                cut: self.cut.clone(),
                pending: None,
                held: None,
                index: None,
                keys: None,
                most: OUT_ROWS,
                copy: true,
                read: self.read.clone(),
                dropped: 0,
                by_key: false,
                all_tested: false,
                passed: self.passed.copy(&of!(self)),
            }) as BoxedOp
        })
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        match &mut self.rows {
            Rows::Cursor(c) => c.split(),
            _ => Ok(Vec::new()),
        }
    }

    fn feed(&mut self, part: Part) {
        self.rows = Rows::Cursor(part);
    }
}
