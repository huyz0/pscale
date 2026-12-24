//! `INSERT`, `UPDATE` and `DELETE`: the rows a write's source yields, locked, checked against the
//! table's constraints and written with their index entries (`nodeModifyTable.c`).
//!
//! What the rows of a batch ask of the store goes there as one list, as if nobody else touched
//! them. The store stops at the first operation that must wait or has another answer; that one is
//! finished alone, and the list goes on behind it, so the effects and the errors come row by row.

mod alone;
mod beside;
mod copied;
mod entries;
mod list;
mod recheck;
mod refused;
mod row;
mod seen;

use pscale_catalog::Table;
use pscale_catalog::key::PREFIX;
use pscale_exec::batch::Batch;
use pscale_exec::ops::Run;
use pscale_exec::types::{Datum, Field};
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_store::{At, StoreError};
use pscale_txn::{LockMode, RowOp, RowOps};
use std::pin::pin;

use alone::Alone;
pub(crate) use copied::Asked;
use list::Row;
pub(crate) use list::{List, Source};
use seen::{Seen, Stretch};

use crate::error::{Failure, Result, concurrent_update};
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// The table of a write, and how its rows are keyed.
pub(crate) struct Target<'a> {
    st: &'a Statement,
    /// The rows of its group.
    at: At<'a>,
    table: &'a Table,
    write: &'a Write,
    /// The columns that a primary key or a unique index has.
    keyed: Vec<usize>,
    /// The rows written, encoded, when `RETURNING` reads them.
    written: Option<Written>,
    /// What those rows consist of, if they are joined to others: the table's columns and theirs.
    columns: Vec<Field>,
    /// The rows found, if they are joined to others.
    seen: Option<Seen>,
    /// The row that is being written, counted from the first of its list.
    pub(crate) now: usize,
    /// Whether that row broke a constraint that it alone can break.
    pub(crate) refused: bool,
}

/// Runs `w` with the room of `list`; returns how many rows it wrote and, for `RETURNING`, those
/// rows and the run of its source.
pub(crate) async fn write(
    st: &Statement,
    w: &Write,
    table: &Table,
    list: &mut List,
) -> Result<(u64, Option<(Written, Run)>)> {
    let mut t = Target::new(st, w, table).await?;
    let mut run = st.run(&w.source, Written::new(st))?;
    run.all();
    let (mut batch, mut count) = (Batch::empty(), 0);
    let mut pace = Pace::new(&w.source, &st.node);
    let needs = t.needs();
    let mut stretch = Stretch::default();
    let mut row = Vec::new();
    while pace.step(&mut run, &mut batch)? {
        let mut i = 0;
        while i < batch.rows() {
            batch.row_into(i, |c| needs.as_ref().is_none_or(|n| n[c]), &mut row);
            let failed = t.add(list, i, &mut row);
            i += 1;
            // The last before the source goes on, which may fail.
            let full = list.is_full() || stretch.is_full(list.rows.len());
            if failed || full || i == batch.rows() {
                let (wrote, next) = t.run_some(list, Source::Batch(&batch, &mut run)).await?;
                count += wrote;
                stretch.ran(next.is_some());
                i = next.unwrap_or(i);
            }
        }
    }
    Ok((count, t.written.map(|w| (w, run))))
}

impl<'a> Target<'a> {
    /// The target of `w`, which writes `table`.
    pub(crate) async fn new(st: &'a Statement, w: &'a Write, table: &'a Table) -> Result<Self> {
        let mut keyed = Vec::new();
        if let WriteKind::Update(_) = w.kind {
            keyed.extend(&table.rows.primary_key);
            for i in table.indexes.iter().filter(|i| i.unique) {
                keyed.extend(&i.columns);
            }
        }
        Ok(Target {
            st,
            at: st.stop.unless(pin!(st.txn.at(table.group))).await?,
            table,
            write: w,
            keyed,
            written: w.returning.is_some().then(|| Written::new(st)),
            columns: match w.beside.is_empty() {
                true => Vec::new(),
                false => [&table.rows.columns[..], &w.beside].concat(),
            },
            seen: w.joined.then(|| Seen::new(st.budget.reservation())),
            now: 0,
            refused: false,
        })
    }
}

impl Target<'_> {
    /// The columns of the source that the write reads; `None` for all. A delete only has to find
    /// the row and its index entries.
    fn needs(&self) -> Option<Vec<bool>> {
        let finds = matches!(self.write.kind, WriteKind::Delete) && self.written.is_none();
        finds.then(|| {
            let width = self.table.rows.columns.len() + self.write.beside.len();
            let mut needs = vec![false; width];
            let indexed = self.table.indexes.iter().flat_map(|i| &i.columns);
            for c in self.table.rows.primary_key.iter().chain(indexed) {
                needs[*c] = true;
            }
            needs
        })
    }

    /// Adds the operations of `row`, the one at `at` in its batch, to `list`; true if it fails
    /// after them.
    pub(crate) fn add(&mut self, list: &mut List, at: usize, row: &mut Vec<Datum>) -> bool {
        let from = list.ops.len();
        let beside = self.beside(row);
        let mut seen = None;
        let added = match &self.write.kind {
            WriteKind::Insert => {
                let broken = self.broken(row);
                if self.table.has_row_id() {
                    self.put_row_id(row);
                }
                self.insert(list, row, broken).map(|()| false)
            }
            WriteKind::Update(columns) => {
                let broken = self.broken(row);
                let (old, new) = split(std::mem::take(row), self.table.rows.columns.len(), columns);
                // Before the lock: a row refused as the snapshot has it waits for nobody.
                let checked = self.check(&new, &broken);
                checked
                    .and_then(|()| self.key(&old, &mut list.key))
                    .and_then(|()| self.find(&list.key, &mut seen))
                    .and_then(|again| {
                        if again {
                            return Ok(true);
                        }
                        let mode = self.mode(&old, &new);
                        list.ops.push(RowOp::Lock(&list.key, mode));
                        self.update(list, (&old, &new), mode)?;
                        *row = new;
                        Ok(false)
                    })
            }
            WriteKind::Delete => { self.key(row, &mut list.key) }
                .and_then(|()| self.find(&list.key, &mut seen))
                .and_then(|again| {
                    if again {
                        return Ok(true);
                    }
                    list.ops.push(RowOp::Lock(&list.key, LockMode::Update));
                    self.delete(list, row)?;
                    Ok(false)
                }),
        };
        let kept = match added {
            Ok(true) => return false,
            Ok(false) => self.kept(list, std::mem::take(row), beside),
            Err(e) => Err(e),
        };
        let (kept, failure) = match kept {
            Ok(kept) => (kept, None),
            Err(e) => (None, Some(e)),
        };
        let failed = failure.is_some();
        list.push(Row {
            at,
            ops: from..list.ops.len(),
            failure,
            kept,
            seen,
        });
        failed
    }

    /// Notes that a joined write found the row under `key`, and where in `at`; whether it had
    /// before.
    fn find(&mut self, key: &[u8], at: &mut Option<u32>) -> Result<bool> {
        let Some(seen) = &mut self.seen else {
            return Ok(false);
        };
        *at = seen.take(key)?;
        Ok(at.is_none())
    }

    /// The row found at `place` was not written, nor were those behind it in the list, `rest`,
    /// asked for.
    fn not_written(&mut self, place: Option<u32>, rest: impl Iterator<Item = Row>) -> bool {
        let (Some(seen), Some(place)) = (&mut self.seen, place) else {
            return false;
        };
        seen.give_back(place);
        rest.filter_map(|r| r.seen).for_each(|p| seen.give_back(p));
        true
    }

    /// Takes off `row`, one of the source's, the `CHECK` that it breaks.
    fn broken(&self, row: &mut Vec<Datum>) -> Datum {
        let last = self.write.checked.then(|| row.pop()).flatten();
        last.unwrap_or(Datum::Null)
    }

    /// Runs `list`, whose rows are of `source` and are not joined, and empties it; returns how many
    /// rows it wrote.
    pub(crate) async fn run(&mut self, list: &mut List, source: Source<'_>) -> Result<u64> {
        Ok(self.run_some(list, source).await?.0)
    }

    /// Runs `list`, whose rows are of `source`, and empties it; returns how many rows it wrote. If a
    /// joined row was not written, for it does not match any more, another match of it may be, which
    /// the list left out: it stops there, and returns the row to go on with.
    async fn run_some(
        &mut self,
        list: &mut List,
        mut source: Source<'_>,
    ) -> Result<(u64, Option<usize>)> {
        let (mut from, mut count, mut next) = (0, 0, None);
        let List { ops, rows, .. } = &mut *list;
        let mut rows = rows.drain(..).peekable();
        loop {
            let (done, r) = self.ask(ops, from).await?;
            while let Some(row) = rows.next_if(|r| r.ops.end <= done) {
                count += 1;
                self.now = row.at;
                if let Some(e) = row.failure {
                    self.refused = true;
                    return Err(e);
                }
                self.keep(row.kept)?;
            }
            let Some(row) = rows.peek() else {
                break;
            };
            self.now = row.at;
            r.map_err(|e| failed(ops, done, e))?;
            let again = self.row(&source, row, ops)?;
            from = match self.alone(ops.get(done), again, &mut source).await? {
                Alone::Done => done + 1,
                Alone::Row(written) => {
                    count += u64::from(written);
                    let (end, at, seen) = (row.ops.end, row.at, row.seen);
                    rows.next();
                    if !written && self.not_written(seen, &mut rows) {
                        next = Some(at + 1);
                        break;
                    }
                    end
                }
            };
        }
        drop(rows);
        list.clear();
        Ok((count, next))
    }

    /// Runs `ops` from `from` on as far as they go at once ([`pscale_store::Txn::run_rows`]), which
    /// may read files.
    async fn ask(
        &self,
        ops: &RowOps,
        from: usize,
    ) -> Result<(usize, std::result::Result<(), StoreError>)> {
        let ran = self.at.run_rows(self.st.view, ops, from);
        let ran = async { Ok::<_, Failure>(ran.await) };
        self.st.stop.unless(pin!(ran)).await
    }

    /// `HeapDetermineColumnsInfo`: a row lock that lets others refer to the row suffices unless a
    /// key column changes.
    fn mode(&self, old: &[Datum], new: &[Datum]) -> LockMode {
        if self.keyed.iter().any(|c| old[*c] != new[*c]) {
            LockMode::Update
        } else {
            LockMode::NoKeyUpdate
        }
    }

    /// Keeps a row it wrote for `RETURNING`.
    fn keep(&mut self, value: Option<Vec<u8>>) -> Result<()> {
        match (&mut self.written, value) {
            (Some(all), Some(value)) => all.push(value),
            _ => Ok(()),
        }
    }
}

/// Whether `key` is a row's, not an index entry's.
fn is_row(key: &[u8]) -> bool {
    index_of(key) == 0
}

/// The id of the index that `key` is of, 0 for the table's rows.
fn index_of(key: &[u8]) -> u32 {
    let id = key[..PREFIX].last_chunk().expect("a key has a prefix");
    u32::from_be_bytes(*id)
}

/// Why the operation at `at` failed: a row that changed after the snapshot has words of its own.
fn failed(ops: &RowOps, at: usize, e: StoreError) -> Failure {
    match at < ops.len() && matches!(ops.get(at), RowOp::Lock(..)) {
        true => concurrent_update(e),
        false => e.into(),
    }
}

/// An update's source row as the old row and the new one.
fn split(mut row: Vec<Datum>, width: usize, columns: &[usize]) -> (Vec<Datum>, Vec<Datum>) {
    let values = row.split_off(width);
    let mut new = row.clone();
    for (c, v) in columns.iter().zip(values) {
        new[*c] = v;
    }
    (row, new)
}
