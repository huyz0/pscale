//! The operations that the store left alone: they wait, or have another answer than the usual one.

use std::pin::pin;

use pscale_exec::types::Datum;
use pscale_sql::plan::program::WriteKind;
use pscale_txn::{Current, Insert, LockMode, RowOp};

use super::list::{List, Source};
use super::{Target, failed, split};
use crate::error::{Failure, Result, concurrent_update};

/// How an operation that the store left alone ended.
pub(super) enum Alone {
    /// Done as it would have been in the list.
    Done,
    /// The whole row is done, and whether it was written.
    Row(bool),
}

impl Target<'_> {
    /// Asks for `op` alone, one of those of `row`, a row of the source.
    pub(super) async fn alone(
        &mut self,
        op: RowOp<'_>,
        mut row: Vec<Datum>,
        source: &mut Source<'_>,
    ) -> Result<Alone> {
        let beside = self.beside(&mut row);
        match (op, &self.write.kind) {
            (RowOp::Lock(key, mode), kind) => match self.lock(key, mode).await? {
                Current::Same => Ok(Alone::Done),
                Current::Deleted | Current::SelfModified | Current::Held => Ok(Alone::Row(false)),
                Current::Changed(now) => {
                    let Some(row) = self.recheck(&now, &beside, source).await? else {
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
                // It broke no `CHECK`, or it would not have come to be inserted.
                let broken = self.broken(&mut row);
                if self.table.has_row_id() && self.is_row(key) {
                    self.with_next_id(row, &broken).await?;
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
                let locked = self.at.lock_object(key, mode);
                self.st.stop.unless(pin!(locked)).await?;
                Ok(Alone::Done)
            }
            (op, _) => unreachable!("{op:?} neither waits nor has two answers"),
        }
    }

    /// Writes a row that changed since the statement's view: `row` is the source's for what it is
    /// `now`, under that key, locked in `mode`.
    pub(super) async fn changed(
        &mut self,
        now: &[u8],
        mode: LockMode,
        mut row: Vec<Datum>,
        kind: &WriteKind,
    ) -> Result<()> {
        let broken = self.broken(&mut row);
        let beside = self.beside(&mut row);
        let mut list = List::default();
        list.key.extend_from_slice(now);
        let (row, added) = match kind {
            WriteKind::Update(columns) => {
                let (old, new) = split(row, self.table.rows.columns.len(), columns);
                let needs = self.mode(&old, &new);
                if mode != LockMode::Update && needs == LockMode::Update {
                    list.ops.push(RowOp::Object(now, LockMode::Update));
                }
                let added = { self.check(&new, &broken) }
                    .and_then(|()| self.update(&mut list, (&old, &new), needs))
                    .and_then(|()| self.refer(&mut list, &new, Some(&old)))
                    .and_then(|()| self.check_views(&new, &broken))
                    .map(|()| self.gone(&old, Some(&new)));
                (new, added)
            }
            _ => {
                let gone = self.gone(&row, None);
                let added = self.delete(&mut list, &row).map(|()| gone);
                (row, added)
            }
        };
        self.run_one(&list, 0, &row).await?;
        self.after.lose(added?)?;
        self.look_referred(&mut list).await?;
        self.keep(self.kept(&list, row, beside)?)
    }

    /// Inserts `row` under a row id that no row has: an id from before a restart with the clock
    /// set back is passed over.
    pub(super) async fn with_next_id(&mut self, mut row: Vec<Datum>, broken: &Datum) -> Result<()> {
        let mut list = List::default();
        loop {
            list.clear();
            self.put_row_id(&mut row);
            let added = self
                .insert(&mut list, &row, broken)
                .and_then(|()| self.refer(&mut list, &row, None))
                .and_then(|()| self.check_views(&row, broken));
            if list.ops.is_empty() || self.claim(&list.to, &list.value).await? {
                if self.write.conflict.is_some() {
                    // Those before the row's own insert were done for the id that was not free.
                    let ops = (0..list.ops.len()).map(|i| list.ops.get(i));
                    let before = ops.take_while(|op| op.key() != &list.to[..]);
                    self.take_back(before).await?;
                }
                self.run_one(&list, 0, &row).await?;
                added?;
                self.look_referred(&mut list).await?;
                return self.keep(self.written.is_some().then_some(list.value));
            }
        }
    }

    /// Runs `list`, which is of one row, from the operation at `from` on; `row` is what it writes.
    /// A row without a primary key is there already.
    pub(super) async fn run_one(&self, list: &List, mut from: usize, row: &[Datum]) -> Result<()> {
        loop {
            let (done, r) = self.ask(&list.ops, from).await?;
            r.map_err(|e| failed(&list.ops, done, e))?;
            if done >= list.ops.len() {
                return Ok(());
            }
            match list.ops.get(done) {
                RowOp::Insert(key, value) => {
                    let is_there = self.table.has_row_id() && self.is_row(key);
                    if !is_there && !self.claim(key, value).await? {
                        return Err(self.key_taken(key, row));
                    }
                }
                RowOp::Object(key, mode) => {
                    let locked = self.at.lock_object(key, mode);
                    self.st.stop.unless(pin!(locked)).await?;
                }
                op => unreachable!("{op:?} is not of a locked row"),
            }
            from = done + 1;
        }
    }

    /// Inserts under a key that one row may have; false if another has it.
    pub(super) async fn claim(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        let insert = async {
            let r = self.at.insert_unique(key, value).await;
            r.map_err(Failure::from)
        };
        Ok(self.st.stop.unless(pin!(insert)).await? == Insert::Inserted)
    }

    pub(super) async fn lock(&self, key: &[u8], mode: LockMode) -> Result<Current> {
        let lock = async {
            let r = self.at.lock_current(self.st.view, key, mode).await;
            r.map_err(concurrent_update)
        };
        self.st.stop.unless(pin!(lock)).await
    }
}
