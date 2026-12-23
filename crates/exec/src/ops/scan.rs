//! The table scans: every row, an index's range, or one primary key.

use std::sync::Arc;

use super::basic::{filter_or_defer, place, reset};
use super::{BoxedOp, Context, Cut, KeyEnd, Known, OUT_ROWS, Operator, Part, RowCursor};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::plan::{IndexRef, KeyBound, PhysicalPlan, TableRef};
use crate::row::{Decoder, Gathered, Late};
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Schema};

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
    },
    /// The one with this primary key; a null value is a key no row has.
    Key(Vec<Expr>),
}

/// The rows an opened scan has left.
enum Rows {
    Cursor(Box<dyn RowCursor + Send>),
    /// A primary key's row, not handed out yet.
    One(Vec<u8>),
    None,
}

impl Rows {
    fn next(&mut self, decoder: &mut Decoder, cols: &mut [Column]) -> Result<bool> {
        match self {
            // A cursor's rows are read many at a time; this one-row
            // path reads the rest of none.
            Rows::Cursor(_) | Rows::None => Ok(false),
            Rows::One(row) => {
                let r = decoder.row(row, cols);
                *self = Rows::None;
                r.map(|()| true)
            }
        }
    }
}

/// What reads row values.
enum Reader {
    Many(Box<Late>),
    One(Decoder),
}

/// The values of a key prefix, `None` if one is null.
fn key_values(exprs: &[Expr], env: &Env<'_>) -> Result<Option<Vec<Datum>>> {
    let values = exprs
        .iter()
        .map(|e| eval_row(e, &[], env))
        .collect::<Result<Vec<_>>>()?;
    Ok((!values.iter().any(Datum::is_null)).then_some(values))
}

/// The one row that `plan` reads if it reads no other, by its table and primary key: the key is of
/// constants and of parameters, which `param` knows by their numbers from 1.
pub fn sole_row(
    mut plan: &PhysicalPlan,
    param: impl Fn(usize) -> Option<Datum>,
) -> Option<(&TableRef, Vec<Datum>)> {
    loop {
        match plan {
            PhysicalPlan::Filter { input, .. } | PhysicalPlan::Project { input, .. } => {
                plan = input;
            }
            PhysicalPlan::PkGet { table, key, .. } => {
                let value = |e: &Expr| match e {
                    Expr::Literal { value, .. } => Some(value.clone()),
                    Expr::Param { index, .. } => param(*index as usize),
                    _ => None,
                };
                let key = key.iter().map(|e| value(e).filter(|v| !v.is_null()));
                return Some((table, key.collect::<Option<_>>()?));
            }
            _ => return None,
        }
    }
}

/// One end's values: `Ok(None)` if it is unbounded, `Err` for a null.
type End = std::result::Result<Option<Vec<Datum>>, ()>;

fn end_values(end: Option<&KeyBound>, env: &Env<'_>) -> Result<End> {
    Ok(match end {
        None => Ok(None),
        Some(b) => key_values(&b.values, env)?.map(Some).ok_or(()),
    })
}

fn key_end<'a>(values: &'a Option<Vec<Datum>>, bound: &Option<KeyBound>) -> Option<KeyEnd<'a>> {
    let (values, bound) = (values.as_deref()?, bound.as_ref()?);
    Some(KeyEnd {
        values,
        inclusive: bound.inclusive,
    })
}

/// A scan of a table's rows, all or those an index finds, with an optional
/// filter, decoding only the columns the filter and the projection read.
pub struct Scan {
    table: Arc<TableRef>,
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
    /// It has its rows from [`Operator::feed`] only.
    copy: bool,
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
        let mut tested = vec![false; table.columns.len()];
        if let Some(f) = &filter {
            f.visit(&mut |x| {
                if let Expr::Column(i) = x {
                    wanted[*i] = true;
                    tested[*i] = true;
                }
            });
        }
        Scan {
            table,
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
            copy: false,
        }
    }
}

impl Scan {
    /// Finds the rows and plans their decoding.
    fn open(&mut self, cx: &Context<'_>) -> Result<()> {
        let mut capacity = OUT_ROWS;
        self.rows = match &self.access {
            Access::All => Rows::Cursor(cx.source.scan(&self.table)?),
            Access::Range { index, lo, hi } => {
                let (l, h) = (
                    end_values(lo.as_ref(), &cx.env)?,
                    end_values(hi.as_ref(), &cx.env)?,
                );
                match (l, h) {
                    (Ok(l), Ok(h)) => Rows::Cursor(cx.source.range(
                        &self.table,
                        index,
                        key_end(&l, lo),
                        key_end(&h, hi),
                    )?),
                    _ => Rows::None,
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
        self.plan(capacity)
    }

    /// Plans the decoding of `capacity` rows at a time.
    fn plan(&mut self, capacity: usize) -> Result<()> {
        self.cols = self
            .table
            .columns
            .iter()
            .zip(&self.wanted)
            .map(|(f, w)| Column::with_capacity(f.ty, if *w { capacity } else { 0 }))
            .collect::<Result<_>>()?;
        let columns = &self.table.columns;
        self.reader = Some(match self.rows {
            Rows::One(_) => Reader::One(Decoder::new(columns, &self.wanted)?),
            _ => Reader::Many(Box::new(Late::new(columns, &self.wanted, &self.tested))),
        });
        Ok(())
    }
}

/// The same room, empty, for slices that live for another time.
fn again<'b>(mut v: Vec<&[u8]>) -> Vec<&'b [u8]> {
    v.clear();
    // Collected in place, so nothing is allocated.
    v.into_iter().map(|_| &[][..]).collect()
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
                self.plan(OUT_ROWS)?;
            } else {
                self.open(cx)?;
            }
        }
        let mut rows = again(std::mem::take(&mut self.slots));
        let n = match self.reader.as_mut() {
            Some(Reader::Many(late)) => {
                let Rows::Cursor(c) = &mut self.rows else {
                    return Ok(false);
                };
                self.gathered.fill(c.as_mut(), OUT_ROWS, &mut rows)?;
                if rows.is_empty() {
                    self.rows = Rows::None;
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
            self.cols = view.columns;
            r?;
            if let Some(cut) = &self.cut {
                let all = self.filter.is_none();
                cut.keep(&self.cols[cut.column], n, &mut self.sel, all);
            }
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
        Ok(true)
    }

    fn cut(&mut self, mut cut: Cut) {
        if let (Some(Reader::Many(rows)), Some(&c)) =
            (&mut self.reader, self.projection.get(cut.column))
        {
            cut.column = c;
            if !std::mem::replace(&mut self.tested[c], true) {
                **rows = Late::new(&self.table.columns, &self.wanted, &self.tested);
            }
            self.cut = Some(cut);
        }
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        let parts = self.copy || matches!(self.rows, Rows::Cursor(_));
        let fine = parts && self.filter.iter().all(|f| known.allows(f));
        fine.then(|| {
            Box::new(Scan {
                table: Arc::clone(&self.table),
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
                copy: true,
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
