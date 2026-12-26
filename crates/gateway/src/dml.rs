//! `INSERT`, `UPDATE` and `DELETE`: the rows a write's source yields, locked, checked against the
//! table's constraints and written with their index entries (`nodeModifyTable.c`).
//!
//! What the rows of a batch ask of the store goes there as one list, as if nobody else touched
//! them. The store stops at the first operation that must wait or has another answer; that one is
//! finished alone, and the list goes on behind it, so the effects and the errors come row by row.

mod alone;
mod beside;
mod conflict;
mod copied;
mod entries;
mod filled;
mod list;
mod look;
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
use conflict::{Claimed, Met};
pub(crate) use copied::Asked;
pub(crate) use filled::fill;
use list::Row;
pub(crate) use list::{List, Source};
use look::{Ahead, InTheWay};
use seen::{Seen, Stretch};

use crate::error::{Failure, Result, concurrent_update};
use crate::foreign::{After, Columns, Refs, Watch};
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
    /// The rows in the way of those to insert, for `ON CONFLICT DO UPDATE`.
    met: Met,
    /// How many rows it wrote.
    count: u64,
    /// The row that is being written, counted from the first of its list.
    pub(crate) now: usize,
    /// Whether that row broke a constraint that it alone can break.
    pub(crate) refused: bool,
    /// The foreign keys that it has to do with, and what they leave to be done.
    watch: Watch<'a>,
    after: After,
}

/// What a write did.
pub(crate) struct Wrote {
    /// How many rows it wrote.
    pub(crate) count: u64,
    /// Those rows, for `RETURNING`.
    pub(crate) rows: Option<Written>,
    /// The run of its source, whose init values its `RETURNING` goes on with.
    pub(crate) source: Run,
    /// What is to be done for foreign keys, if anything is.
    pub(crate) after: Option<After>,
}

/// Runs `w` with the room of `list`, and with the init values of `values`, which it takes.
pub(crate) async fn write(
    st: &Statement,
    w: &Write,
    table: &Table,
    list: &mut List,
    values: Option<&mut Run>,
) -> Result<Wrote> {
    let mut t = Target::new(st, w, table).await?;
    let mut run = st.run(&w.source, Written::new(st))?;
    if let Some(values) = values {
        run.swap_values(values);
    }
    run.all();
    let mut batch = Batch::empty();
    let mut pace = Pace::new(&w.source, &st.node);
    let needs = t.needs();
    let mut stretch = Stretch::default();
    let mut row = Vec::new();
    while pace.step(&mut run, &mut batch)? {
        let mut i = 0;
        // What `ON CONFLICT` sees in the way of the next rows.
        let mut ahead = Ahead::default();
        while i < batch.rows() {
            batch.row_into(i, |c| needs.as_ref().is_none_or(|n| n[c]), &mut row);
            if w.conflict.is_some() && ahead.rows.len() == 0 {
                ahead = t.look(&batch, i).await?;
            }
            let failed = t.add(list, i, &mut row, ahead.rows.next().flatten());
            i += 1;
            // The last before the source goes on, which may fail.
            let full = list.is_full() || t.waits_for(list) || stretch.is_full(list.rows.len());
            if failed || full || i == batch.rows() {
                let next = t.run_some(list, Source::Batch(&batch, &mut run)).await?;
                t.update_met(&mut run).await?;
                stretch.ran(next.is_some());
                i = next.unwrap_or(i);
            }
        }
    }
    let after = Some(t.after).filter(|a| !a.is_empty());
    Ok(Wrote {
        count: t.count,
        rows: t.written,
        source: run,
        after,
    })
}

impl<'a> Target<'a> {
    /// What is to be done for foreign keys, once all is written.
    pub(crate) fn after(self) -> Option<After> {
        Some(self.after).filter(|a| !a.is_empty())
    }

    /// Goes on with what another target of the same write left to be done.
    pub(crate) fn go_on(&mut self, after: Option<After>) {
        if let Some(after) = after {
            self.after = after;
        }
    }

    /// The target of `w`, which writes `table`.
    pub(crate) async fn new(st: &'a Statement, w: &'a Write, table: &'a Table) -> Result<Self> {
        let mut keyed = Vec::new();
        let updates = w.conflict.as_ref().and_then(|c| c.update.as_ref());
        let (gives, takes) = match &w.kind {
            WriteKind::Insert => {
                let sets = updates.map(|u| Columns::These(&u.columns));
                (Columns::All, sets.unwrap_or(Columns::None))
            }
            WriteKind::Update(columns) => (Columns::These(columns), Columns::These(columns)),
            WriteKind::Delete => (Columns::None, Columns::All),
        };
        let watch = Watch::new(st, table, gives, takes).await?;
        if updates.is_some() || matches!(w.kind, WriteKind::Update(_)) {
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
            met: Met::new(st),
            count: 0,
            now: 0,
            refused: false,
            after: After::new(st, table.def.id, w.kind == WriteKind::Delete, &watch),
            watch,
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
            let keys = self
                .table
                .rows
                .primary_key
                .iter()
                .chain(&self.watch.referred);
            for c in keys.chain(indexed) {
                needs[*c] = true;
            }
            needs
        })
    }

    /// Adds the operations of `row`, the one at `at` in its batch, to `list`; true if it fails
    /// after them. `way` is the row that is in its way, if one was seen.
    pub(crate) fn add(
        &mut self,
        list: &mut List,
        at: usize,
        row: &mut Vec<Datum>,
        way: Option<InTheWay>,
    ) -> bool {
        let (from, refs) = (list.ops.len(), list.refs.len());
        let beside = self.beside(row);
        let (mut seen, mut met, mut gone) = (None, None, None);
        let added = match &self.write.kind {
            WriteKind::Insert => {
                let broken = self.broken(row);
                if self.table.has_row_id() {
                    self.put_row_id(row);
                }
                match way {
                    None => { self.insert(list, row, &broken) }
                        .and_then(|()| self.refer(list, row, None))
                        .and_then(|()| self.check_views(row, &broken)),
                    Some(way) => {
                        { self.check(row, &broken) }.map(|()| met = Some(self.leave(list, way)))
                    }
                }
                .map(|()| false)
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
                        self.refer(list, &new, Some(&old))?;
                        self.check_views(&new, &broken)?;
                        gone = self.gone(&old, Some(&new));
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
                    gone = self.gone(row, None);
                    self.delete(list, row)?;
                    Ok(false)
                }),
        };
        let kept = match added {
            Ok(true) => return false,
            Ok(false) if met.is_some() => Ok(None),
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
            met,
            kept,
            seen,
            refs: refs..list.refs.len(),
            gone,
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
    fn not_written(
        &mut self,
        place: Option<u32>,
        rest: impl Iterator<Item = Row>,
        refs: &mut Refs,
    ) -> bool {
        let (Some(seen), Some(place)) = (&mut self.seen, place) else {
            return false;
        };
        seen.give_back(place);
        for row in rest {
            refs.forget(row.refs);
            row.seen.into_iter().for_each(|p| seen.give_back(p));
        }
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
        let before = self.count;
        self.run_some(list, source).await?;
        Ok(self.count - before)
    }

    /// Runs `list`, whose rows are of `source`, and empties it. If a joined row was not written, for it
    /// does not match any more, another match of it may be, which the list left out: it stops there, and
    /// returns the row to go on with.
    async fn run_some(&mut self, list: &mut List, mut source: Source<'_>) -> Result<Option<usize>> {
        let (mut from, mut next) = (0, None);
        let List {
            ops, rows, refs, ..
        } = &mut *list;
        let mut rows = rows.drain(..).peekable();
        loop {
            let (done, r) = self.ask(ops, from).await?;
            while let Some(row) = rows.next_if(|r| r.ops.end <= done) {
                if let Some(now) = row.met {
                    let seen = ops.get(row.ops.start);
                    let (batch, run) = source.batch();
                    self.meet(seen.key(), now, (batch, row.at), run).await?;
                    continue;
                }
                self.count += 1;
                self.now = row.at;
                if let Some(e) = row.failure {
                    self.refused = true;
                    // An earlier row's update may fail first.
                    if let Source::Batch(_, run) = &mut source {
                        self.update_met(run).await?;
                    }
                    return Err(e);
                }
                self.keep(row.kept)?;
                self.after.lose(row.gone)?;
            }
            let Some(row) = rows.peek() else {
                break;
            };
            self.now = row.at;
            r.map_err(|e| failed(ops, done, e))?;
            if row.met.is_some() {
                let end = row.ops.end;
                let met = rows.next().map(|r| (r.at, r.met));
                let (at, met) = met.expect("it was there");
                let (batch, run) = source.batch();
                self.look_again(ops.get(done), met, (batch, at), run)
                    .await?;
                from = end;
                continue;
            }
            if let RowOp::Insert(key, value) = ops.get(done)
                && self.is_arbiter(key)
            {
                let (batch, run) = source.batch();
                let met = self.claim_or_meet((key, value), batch.row(row.at), run);
                from = match met.await? {
                    Claimed::Done => done + 1,
                    Claimed::Not => {
                        self.take_back((row.ops.start..done).map(|i| ops.get(i)))
                            .await?;
                        let end = row.ops.end;
                        refs.forget(row.refs.clone());
                        rows.next();
                        end
                    }
                };
                continue;
            }
            let again = self.row(&source, row, ops)?;
            let ended = self.alone(ops.get(done), again, &mut source).await;
            if let Err(e) = &ended
                && e.is_of_a_row()
                && let Source::Batch(_, run) = &mut source
            {
                self.update_met(run).await?;
            }
            from = match ended? {
                Alone::Done => done + 1,
                Alone::Row(written) => {
                    self.count += u64::from(written);
                    let (end, at, seen) = (row.ops.end, row.at, row.seen);
                    refs.forget(row.refs.clone());
                    rows.next();
                    if !written && self.not_written(seen, &mut rows, refs) {
                        next = Some(at + 1);
                        break;
                    }
                    end
                }
            };
        }
        drop(rows);
        self.look_referred(list).await?;
        list.clear();
        Ok(next)
    }

    /// Finds what the rows of `list`, which are written, refer to.
    async fn look_referred(&mut self, list: &mut List) -> Result<()> {
        let (refers, left) = (&self.watch.refers, &mut self.after.pending);
        list.refs.look(self.st, refers, left).await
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

    /// Whether `key` is a row's, not an index entry's.
    fn is_row(&self, key: &[u8]) -> bool {
        index_of(key) == self.table.rows.heap
    }
}

/// The id of the index that `key` is of, or the number that the table's rows are stored under.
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
