//! `INSERT`, `UPDATE` and `DELETE`: the rows a write's source yields, locked, checked against the
//! table's constraints and written with their index entries (`nodeModifyTable.c`).
//!
//! What the rows of a batch ask of the store goes there as one list, as if nobody else touched
//! them. The store stops at the first operation that must wait or has another answer; that one is
//! finished alone, and the list goes on behind it, so the effects and the errors come row by row.

mod refused;

use std::ops::Range;

use pscale_catalog::Table;
use pscale_catalog::entry::{index_entry, row_key};
use pscale_catalog::key::PREFIX;
use pscale_exec::batch::Batch;
use pscale_exec::row::encode;
use pscale_exec::types::Datum;
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_store::StoreError;
use pscale_txn::{Current, Insert, LockMode, RowOp, RowOps};

use crate::error::{Failure, Result, concurrent_update};
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// A list this large is run before more rows are added.
const LIST_BYTES: usize = 256 << 10;

/// The table of a write, and how its rows are keyed.
struct Target<'a> {
    st: &'a Statement,
    table: &'a Table,
    write: &'a Write,
    /// The columns that a primary key or a unique index has.
    keyed: Vec<usize>,
    /// The rows written, encoded, when `RETURNING` reads them.
    written: Option<Written>,
}

/// A list with more room than this is not kept for the session's next statement.
const KEPT_BYTES: usize = 8 << 10;

/// What rows ask of the store.
#[derive(Default)]
pub(crate) struct List {
    ops: RowOps,
    rows: Vec<Row>,
    /// Room for the keys and values of one row.
    key: Vec<u8>,
    to: Vec<u8>,
    value: Vec<u8>,
    entries: [(Vec<u8>, Vec<u8>); 2],
}

/// One row of a [`List`].
struct Row {
    /// Its place in the batch.
    at: usize,
    /// Its operations.
    ops: Range<usize>,
    /// Why it fails once those are done.
    failure: Option<Failure>,
    /// What `RETURNING` reads.
    kept: Option<Vec<u8>>,
}

impl List {
    fn clear(&mut self) {
        self.ops.clear();
        self.rows.clear();
    }

    /// Gives its room back if a statement took much.
    fn trim(&mut self) {
        let row = self.key.capacity() + self.to.capacity() + self.value.capacity();
        let entries = self
            .entries
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity());
        let rows = self.rows.capacity() * size_of::<Row>();
        if self.ops.capacity() + rows + row + entries.sum::<usize>() > KEPT_BYTES {
            *self = List::default();
        }
    }
}

/// How an operation that the store left alone ended.
enum Alone {
    /// Done as it would have been in the list.
    Done,
    /// The whole row is done, and whether it was written.
    Row(bool),
}

/// Runs `w` with the room of `list`; returns how many rows it wrote and, for `RETURNING`, those
/// rows.
pub(crate) async fn write(
    st: &Statement,
    w: &Write,
    table: &Table,
    list: &mut List,
) -> Result<(u64, Option<Written>)> {
    let mut keyed = Vec::new();
    if let WriteKind::Update(_) = w.kind {
        keyed.extend(&table.rows.primary_key);
        for i in table.indexes.iter().filter(|i| i.unique) {
            keyed.extend(&i.columns);
        }
    }
    let mut t = Target {
        st,
        table,
        write: w,
        keyed,
        written: w.returning.is_some().then(|| Written::new(st)),
    };
    let mut run = st.run(&w.source, Written::new(st))?;
    let (mut batch, mut count) = (Batch::empty(), 0);
    // A statement that failed left what it had.
    list.clear();
    let mut pace = Pace::new(&w.source, &st.node);
    while pace.step(&mut run, &mut batch)? {
        for i in 0..batch.rows() {
            let failed = t.add(list, i, batch.row(i));
            if failed || list.ops.bytes() >= LIST_BYTES {
                count += t.run(list, &batch).await?;
            }
        }
        // Before the source goes on, which may fail.
        count += t.run(list, &batch).await?;
    }
    list.trim();
    Ok((count, t.written))
}

impl Target<'_> {
    /// Adds the operations of row `at` of a batch to `list`; true if it fails after them.
    fn add(&self, list: &mut List, at: usize, mut row: Vec<Datum>) -> bool {
        let from = list.ops.len();
        let added = match &self.write.kind {
            WriteKind::Insert => {
                if self.table.has_row_id() {
                    self.put_row_id(&mut row);
                }
                self.insert(list, &row)
            }
            WriteKind::Update(columns) => {
                let (old, new) = split(row, self.table.rows.columns.len(), columns);
                self.key(&old, &mut list.key).and_then(|()| {
                    let mode = self.mode(&old, &new);
                    list.ops.push(RowOp::Lock(&list.key, mode));
                    self.update(list, &old, &new, mode)
                })
            }
            WriteKind::Delete => self.key(&row, &mut list.key).and_then(|()| {
                list.ops.push(RowOp::Lock(&list.key, LockMode::Update));
                self.delete(list, &row)
            }),
        };
        let (kept, failure) = match added {
            Ok(()) => (self.written.is_some().then(|| list.value.clone()), None),
            Err(e) => (None, Some(e)),
        };
        let failed = failure.is_some();
        list.rows.push(Row {
            at,
            ops: from..list.ops.len(),
            failure,
            kept,
        });
        failed
    }

    /// Inserts `row`, which has its row id.
    fn insert(&self, list: &mut List, row: &[Datum]) -> Result<()> {
        self.check_nulls(row)?;
        self.value(row, &mut list.value)?;
        self.key(row, &mut list.to)?;
        list.ops.push(RowOp::Insert(&list.to, &list.value));
        self.index(list, None, Some(row))
    }

    /// Makes `old`, locked in `mode` under `list.key`, `new`.
    fn update(&self, list: &mut List, old: &[Datum], new: &[Datum], mode: LockMode) -> Result<()> {
        self.check_nulls(new)?;
        self.value(new, &mut list.value)?;
        self.key(new, &mut list.to)?;
        let (key, to) = (&list.key[..], &list.to[..]);
        if to == key {
            list.ops.push(RowOp::Put(key, &list.value));
            if mode == LockMode::Update {
                list.ops.push(RowOp::Moved(key, key));
            }
        } else {
            list.ops.push(RowOp::Insert(to, &list.value));
            list.ops.push(RowOp::Delete(key));
            list.ops.push(RowOp::Moved(key, to));
        }
        self.index(list, Some(old), Some(new))
    }

    /// Deletes `row`, locked under `list.key`.
    fn delete(&self, list: &mut List, row: &[Datum]) -> Result<()> {
        list.ops.push(RowOp::Delete(&list.key));
        self.index(list, Some(row), None)?;
        if self.written.is_some() {
            self.value(row, &mut list.value)?;
        }
        Ok(())
    }

    /// Writes the entries of `new`, whose key is `list.to`, and removes those of `old`, whose key
    /// is `list.key`.
    fn index(&self, list: &mut List, old: Option<&[Datum]>, new: Option<&[Datum]>) -> Result<()> {
        let (db, rows) = (self.st.db, &self.table.rows);
        let List { ops, key, to, .. } = list;
        let [(from_entry, from_value), (to_entry, to_value)] = &mut list.entries;
        for i in &self.table.indexes {
            let had = old
                .map(|row| index_entry(from_entry, from_value, db, rows, i, row, key))
                .transpose()?;
            let has = new
                .map(|row| index_entry(to_entry, to_value, db, rows, i, row, to))
                .transpose()?;
            let same = had.is_some() && has.is_some() && from_entry == to_entry;
            if same && from_value == to_value {
                continue;
            }
            if let Some(alone) = has {
                if alone && same {
                    // The row's key changed under it: whoever inserts the same key waits.
                    ops.push(RowOp::Object(to_entry, LockMode::Update));
                }
                ops.push(match alone && !same {
                    true => RowOp::Insert(to_entry, to_value),
                    false => RowOp::Put(to_entry, to_value),
                });
            }
            if let (Some(alone), false) = (had, same) {
                if alone {
                    // Whoever inserts the same key waits for this row's fate.
                    ops.push(RowOp::Object(from_entry, LockMode::Update));
                }
                ops.push(RowOp::Delete(from_entry));
            }
        }
        Ok(())
    }

    /// Runs `list`, whose rows are of `batch`, and empties it; returns how many rows it wrote.
    async fn run(&mut self, list: &mut List, batch: &Batch) -> Result<u64> {
        let (mut from, mut count) = (0, 0);
        let List { ops, rows, .. } = &mut *list;
        let mut rows = rows.drain(..).peekable();
        loop {
            let (done, r) = self.st.txn.run_rows(self.st.view, ops, from).await;
            while let Some(row) = rows.next_if(|r| r.ops.end <= done) {
                count += 1;
                if let Some(e) = row.failure {
                    return Err(e);
                }
                self.keep(row.kept)?;
            }
            let Some(row) = rows.peek() else {
                break;
            };
            r.map_err(|e| failed(ops, done, e))?;
            from = match self.alone(ops.get(done), batch.row(row.at)).await? {
                Alone::Done => done + 1,
                Alone::Row(written) => {
                    count += u64::from(written);
                    let end = row.ops.end;
                    rows.next();
                    end
                }
            };
        }
        drop(rows);
        list.clear();
        Ok(count)
    }

    /// Asks for `op` alone, one of those of `row`, a row of the source.
    async fn alone(&mut self, op: RowOp<'_>, row: Vec<Datum>) -> Result<Alone> {
        match (op, &self.write.kind) {
            (RowOp::Lock(key, mode), kind) => match self.lock(key, mode).await? {
                Current::Same => Ok(Alone::Done),
                Current::Deleted | Current::SelfModified => Ok(Alone::Row(false)),
                Current::Changed(now) => {
                    let Some(row) = self.recheck(&now, self.write).await? else {
                        return Ok(Alone::Row(false));
                    };
                    self.changed(&now, mode, row, kind).await?;
                    Ok(Alone::Row(true))
                }
            },
            (RowOp::Insert(key, value), kind) => {
                if self.claim(key, value).await? {
                    return Ok(Alone::Done);
                }
                if self.table.has_row_id() && is_row(key) {
                    self.with_next_id(row).await?;
                    return Ok(Alone::Row(true));
                }
                let row = match kind {
                    WriteKind::Update(columns) => {
                        split(row, self.table.rows.columns.len(), columns).1
                    }
                    _ => row,
                };
                Err(self.key_taken(key, &row))
            }
            (RowOp::Object(key, mode), _) => {
                let locked = self.st.txn.lock_object(key, mode);
                self.st.stop.unless(locked).await?;
                Ok(Alone::Done)
            }
            (op, _) => unreachable!("{op:?} neither waits nor has two answers"),
        }
    }

    /// Writes a row that changed since the statement's view: `row` is the source's for what it is
    /// `now`, under that key, locked in `mode`.
    async fn changed(
        &mut self,
        now: &[u8],
        mode: LockMode,
        row: Vec<Datum>,
        kind: &WriteKind,
    ) -> Result<()> {
        let mut list = List::default();
        list.key.extend_from_slice(now);
        let (row, added) = match kind {
            WriteKind::Update(columns) => {
                let (old, new) = split(row, self.table.rows.columns.len(), columns);
                let needs = self.mode(&old, &new);
                if mode != LockMode::Update && needs == LockMode::Update {
                    list.ops.push(RowOp::Object(now, LockMode::Update));
                }
                let added = self.update(&mut list, &old, &new, needs);
                (new, added)
            }
            _ => {
                let added = self.delete(&mut list, &row);
                (row, added)
            }
        };
        self.run_one(&list, 0, &row).await?;
        added?;
        self.keep(self.written.is_some().then_some(list.value))
    }

    /// Inserts `row` under a row id that no row has: an id from before a restart with the clock
    /// set back is passed over.
    async fn with_next_id(&mut self, mut row: Vec<Datum>) -> Result<()> {
        let mut list = List::default();
        loop {
            list.clear();
            self.put_row_id(&mut row);
            let added = self.insert(&mut list, &row);
            if list.ops.is_empty() || self.claim(&list.to, &list.value).await? {
                self.run_one(&list, 1, &row).await?;
                added?;
                return self.keep(self.written.is_some().then_some(list.value));
            }
        }
    }

    /// Runs `list`, which is of one row, from the operation at `from` on; `row` is what it writes.
    async fn run_one(&self, list: &List, mut from: usize, row: &[Datum]) -> Result<()> {
        loop {
            let (done, r) = self.st.txn.run_rows(self.st.view, &list.ops, from).await;
            r.map_err(|e| failed(&list.ops, done, e))?;
            if done >= list.ops.len() {
                return Ok(());
            }
            match list.ops.get(done) {
                RowOp::Insert(key, value) => {
                    if !self.claim(key, value).await? {
                        return Err(self.key_taken(key, row));
                    }
                }
                RowOp::Object(key, mode) => {
                    let locked = self.st.txn.lock_object(key, mode);
                    self.st.stop.unless(locked).await?;
                }
                op => unreachable!("{op:?} is not of a locked row"),
            }
            from = done + 1;
        }
    }

    /// Writes the key of `row` over `out`.
    fn key(&self, row: &[Datum], out: &mut Vec<u8>) -> Result<()> {
        Ok(row_key(out, self.st.db, &self.table.rows, row)?)
    }

    /// Writes `row` as it is stored over `out`.
    fn value(&self, row: &[Datum], out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        Ok(encode(row, &self.table.rows.columns, out)?)
    }

    /// Inserts under a key that one row may have; false if another has it.
    async fn claim(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        let insert = async {
            let r = self.st.txn.insert_unique(key, value).await;
            r.map_err(Failure::from)
        };
        Ok(self.st.stop.unless(insert).await? == Insert::Inserted)
    }

    async fn lock(&self, key: &[u8], mode: LockMode) -> Result<Current> {
        let lock = async {
            let r = self.st.txn.lock_current(self.st.view, key, mode).await;
            r.map_err(concurrent_update)
        };
        self.st.stop.unless(lock).await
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

    /// `EvalPlanQual`: the row as it is now under `key`, if it still passes the statement's
    /// conditions, with the values computed from it.
    async fn recheck(&self, key: &[u8], w: &Write) -> Result<Option<Vec<Datum>>> {
        let now = self
            .st
            .txn
            .read_latest(key, |r| r.map(<[u8]>::to_vec))
            .await?;
        let (Some(now), Some(query)) = (now, &w.recheck) else {
            return Ok(None);
        };
        let mut changed = Written::new(self.st);
        changed.push(now)?;
        let mut run = self.st.run(query, changed)?;
        let mut batch = Batch::empty();
        let mut pace = Pace::new(query, &self.st.node);
        while pace.step(&mut run, &mut batch)? {
            // The first, if a join gives several: which one is not defined.
            if batch.rows() > 0 {
                return Ok(Some(batch.row(0)));
            }
        }
        Ok(None)
    }

    fn put_row_id(&self, row: &mut [Datum]) {
        if let Some(last) = row.last_mut() {
            *last = Datum::Int8(self.st.node.next_row_id());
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
