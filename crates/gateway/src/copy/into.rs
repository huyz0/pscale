//! Where the rows that `COPY FROM` reads go: straight into the table, or first through the query
//! that gives them their defaults and leaves out those that do not pass the condition.

use std::sync::Arc;

use pscale_catalog::Table;
use pscale_exec::batch::Batch;
use pscale_exec::plan::TableRef;
use pscale_exec::row::Writer;
use pscale_exec::types::{Datum, SqlType};
use pscale_sql::SqlState;
use pscale_sql::plan::program::Write;

use super::context::LONGEST;
use super::context::{At, cut, too_big};
use crate::dml::{Asked, List, Source, Target};
use crate::error::{Failure, Result};
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// So many rows are written at once.
const ROWS: usize = 1000;
/// Or fewer, of so many bytes of text, as Postgres does: which of two errors comes first depends on it.
const BYTES: usize = 65_535;
/// No table's row is as long as this.
const WIDE: usize = 2 << 20;

/// A column that is read.
#[derive(Debug)]
pub(super) struct Column {
    /// Its place in the table.
    pub(super) at: usize,
    pub(super) name: Arc<str>,
    pub(super) ty: SqlType,
    pub(super) has_default: bool,
    /// `FORCE_NULL` and `FORCE_NOT_NULL`.
    pub(super) force_null: bool,
    pub(super) force_not_null: bool,
}

/// What the rows go into.
pub(super) struct Destination {
    pub(super) st: Statement,
    pub(super) table: Arc<Table>,
    pub(super) columns: Vec<Column>,
    /// The query, whose source reads the rows.
    pub(super) write: Arc<Write>,
    /// The table that they are to it.
    pub(super) read: TableRef,
    /// Whether they are the table's as they are read.
    pub(super) is_plain: bool,
    /// After how many of the columns such a row has its row id, and in which place.
    pub(super) row_id: Option<(usize, usize)>,
    /// What the table asks of such rows.
    pub(super) asked: Asked,
    /// Whether the query leaves some out.
    pub(super) filters: bool,
}

/// A row that waits, and what is shown of its line.
struct Waiting {
    line: u64,
    text: Option<Box<str>>,
}

/// The rows that wait to be written.
#[derive(Default)]
pub(super) struct Pending {
    list: List,
    lines: Vec<Waiting>,
    /// As the query's source reads them, unless they go straight into the table.
    rows: Option<Written>,
    bytes: usize,
}

impl Pending {
    /// Whether they are to be written before more are read.
    pub(super) fn is_full(&self) -> bool {
        self.lines.len() >= ROWS || self.bytes >= BYTES || self.list.is_full()
    }

    /// Adds `row`, read from line `line`, whose `text` may be shown: the whole row of the table,
    /// with its keyed columns in `keys` too, or if a query makes that of what is read, what is read.
    pub(super) fn add(
        &mut self,
        to: &Destination,
        target: &mut Target<'_>,
        (row, keys): (&Writer, &[Datum]),
        (line, text): (u64, Option<&str>),
    ) -> Result<()> {
        // Postgres does not count binary rows, nor those that the condition leaves out: they may be more,
        // but not without a bound.
        self.bytes += match text {
            Some(text) if !to.filters => text.len(),
            _ => row.bytes().len() / 4,
        };
        if to.is_plain {
            target.add_encoded(&mut self.list, self.lines.len(), row, keys, &to.asked)?;
            self.lines.push(Waiting { line, text: None });
            return Ok(());
        }
        let value = row.bytes().to_vec();
        let rows = self.rows.get_or_insert_with(|| Written::new(&to.st));
        rows.push(value)?;
        let text = text.map(|t| cut(t).into());
        self.lines.push(Waiting { line, text });
        Ok(())
    }

    /// Writes them; returns how many went into the table.
    pub(super) async fn write(&mut self, to: &Destination, target: &mut Target<'_>) -> Result<u64> {
        let lines = std::mem::take(&mut self.lines);
        let wrote = if to.is_plain {
            let wrote = target.run(&mut self.list, Source::Stored).await;
            wrote.map_err(|e| {
                let line = lines.get(target.now).map_or(0, |w| w.line);
                to.within(e, At::Line(line))
            })
        } else {
            let rows = self.rows.take().unwrap_or_else(|| Written::new(&to.st));
            self.query(to, target, Arc::new(rows), &lines).await
        };
        self.bytes = 0;
        if wrote.is_ok() {
            self.lines = lines;
            self.lines.clear();
        }
        wrote
    }

    /// Writes what the query makes of `rows`.
    async fn query(
        &mut self,
        to: &Destination,
        target: &mut Target<'_>,
        rows: Arc<Written>,
        lines: &[Waiting],
    ) -> Result<u64> {
        let mut count = 0;
        (target.now, target.refused) = (0, false);
        let e = match self.pull(to, target, &rows, &mut count).await {
            Ok(()) => return Ok(count),
            Err(e) => e,
        };
        // The query tells the row by its place among those that it gave. If it is not known whether
        // some were left out before it, they are gone through again one by one.
        let passed = e.passed.map(|n| n + target.now);
        let at = match passed {
            Some(n) if !to.filters => n,
            passed => to.find(&rows, passed).unwrap_or(0),
        };
        let Some(w) = lines.get(at) else {
            return Err(e.failure);
        };
        // What the row itself has to do with is said with its text.
        let at = match &w.text {
            Some(text) if passed.is_none() || target.refused => {
                return Err(to.within(e.failure, At::Text(w.line, text)));
            }
            _ => At::Line(w.line),
        };
        Err(to.within(e.failure, at))
    }

    async fn pull(
        &mut self,
        to: &Destination,
        target: &mut Target<'_>,
        rows: &Arc<Written>,
        count: &mut u64,
    ) -> std::result::Result<(), Stopped> {
        let evaluating = |failure: Failure| Stopped {
            failure,
            passed: None,
        };
        let source = &to.write.source;
        let mut run = to.st.run(source, Arc::clone(rows)).map_err(evaluating)?;
        let mut pace = Pace::new(source, &to.st.node);
        let (mut batch, mut row, mut passed) = (Batch::empty(), Vec::new(), 0);
        while pace.step(&mut run, &mut batch).map_err(evaluating)? {
            for i in 0..batch.rows() {
                batch.row_into(i, |_| true, &mut row);
                if target.is_divided() {
                    let placed = target.find_place(&row).await;
                    placed.map_err(|failure| Stopped {
                        failure,
                        passed: Some(passed),
                    })?;
                }
                let failed = target.add(&mut self.list, i, &mut row, None);
                if failed || self.list.is_full() || i + 1 == batch.rows() {
                    let wrote = target
                        .run(&mut self.list, Source::Batch(&batch, &mut run))
                        .await;
                    *count += wrote.map_err(|failure| Stopped {
                        failure,
                        passed: Some(passed),
                    })?;
                }
            }
            passed += batch.rows();
        }
        Ok(())
    }
}

/// Why the query's rows were not all written.
struct Stopped {
    failure: Failure,
    /// How many it had given before those of the batch that the row is in; `None` if it failed itself.
    passed: Option<usize>,
}

impl Destination {
    /// The place of `c`, the `i`th that is read, in the rows that are made.
    #[inline]
    pub(super) fn place(&self, i: usize, c: &Column) -> usize {
        if self.is_plain { c.at } else { i }
    }

    /// Whether the value of `c` is wanted besides the row.
    #[inline]
    pub(super) fn keyed(&self, c: &Column) -> bool {
        self.is_plain && self.asked.keyed[c.at]
    }

    /// Refuses `row`, of which some columns are read, if no table takes it: columns that are filled up with
    /// spaces make much of a short line. One that a condition may leave out may be longer.
    #[inline]
    pub(super) fn check_width(&self, row: &Writer) -> Result<()> {
        let widest = if self.filters { LONGEST } else { WIDE };
        if row.bytes().len() > widest {
            Err(too_big())
        } else {
            Ok(())
        }
    }

    /// `e`, with where it is.
    pub(super) fn within(&self, e: Failure, at: At<'_>) -> Failure {
        e.within(at.context(&self.table.def.name))
    }

    /// Which of `rows` is the one that the query gives after `passed` others, or fails for.
    fn find(&self, rows: &Written, passed: Option<usize>) -> Option<usize> {
        let mut given = 0;
        rows.iter().position(|row| {
            let alone = || -> Result<usize> {
                let mut one = Written::new(&self.st);
                one.push(row.clone())?;
                let mut run = self.st.run(&self.write.source, one)?;
                let (mut batch, mut n) = (Batch::empty(), 0);
                while run.next(&mut batch)? {
                    n += batch.rows();
                }
                Ok(n)
            };
            match alone() {
                Ok(n) => given += n,
                Err(_) => return true,
            }
            passed.is_some_and(|passed| given > passed)
        })
    }
}

/// Whether what comes before a line that cannot be read is to be told first: Postgres has checked
/// those rows, but has not looked for others with their keys yet.
pub(super) fn comes_first(e: &Failure) -> bool {
    e.0.code != SqlState::UNIQUE_VIOLATION.0
}
