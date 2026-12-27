//! The operations that the store left alone: they wait, or have another answer than the usual one.

use std::pin::pin;

use pscale_exec::plan::Action;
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
    /// The whole row is done.
    Row {
        /// How many rows were written.
        wrote: u64,
        /// Whether that which was found is one of them: if not, another row may still change it.
        took: bool,
    },
}

impl Alone {
    /// The row that was found was written, or none.
    fn row(written: bool) -> Self {
        Alone::Row {
            wrote: written.into(),
            took: written,
        }
    }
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
        if let (RowOp::Lock(key, mode), WriteKind::Merge(..)) = (op, &self.write.kind) {
            let found = self.lock(key, mode).await?;
            return self.merge_again(found, mode, &beside, source).await;
        }
        match (op, &self.write.kind) {
            (RowOp::Lock(key, mode), kind) => match self.lock(key, mode).await? {
                Current::Same => Ok(Alone::Done),
                Current::Deleted | Current::SelfModified | Current::Held => Ok(Alone::row(false)),
                Current::Changed(now) => {
                    let Some(row) = self.recheck(&now, &beside, source).await? else {
                        return Ok(Alone::row(false));
                    };
                    self.changed(&now, mode, row, kind).await?;
                    Ok(Alone::row(true))
                }
            },
            (RowOp::Insert(key, value), kind) => {
                if self.claim(key, value).await? {
                    return Ok(Alone::Done);
                }
                // It broke no `CHECK`, or it would not have come to be inserted.
                let broken = self.broken(&mut row);
                let row = match kind {
                    WriteKind::Update(columns) | WriteKind::Merge(columns, _) => {
                        split(row, self.root.rows.columns.len(), columns).1
                    }
                    _ => row,
                };
                if self.root.has_row_id() && self.is_row(key) {
                    self.with_next_id(row, beside, &broken).await?;
                    return Ok(Alone::row(true));
                }
                Err(self.key_taken(key, &row))
            }
            (RowOp::Object(key, mode), _) => {
                let locked = self.at(key).lock_object(key, mode);
                self.st.stop.unless(pin!(locked)).await?;
                Ok(Alone::Done)
            }
            (RowOp::Take(entry, value), _) => {
                self.take(entry, value).await?;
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
        if self.is_divided() {
            self.find_place(&row).await?;
        }
        let place = std::mem::take(&mut self.place);
        if let Some(e) = place.refused {
            return Err(e);
        }
        self.on = place.to;
        let broken = self.broken(&mut row);
        let beside = self.beside(&mut row);
        let deletes = self.action(&beside) == Some(Action::Delete);
        let mut list = List::default();
        list.key.extend_from_slice(now);
        let (row, added) = match kind {
            WriteKind::Update(columns) | WriteKind::Merge(columns, _) if !deletes => {
                let (old, new) = split(row, self.root.rows.columns.len(), columns);
                let checked = self
                    .check_share(&new)
                    .and_then(|()| self.check(&new, &broken));
                self.on = place.from;
                let moves = place.from != place.to;
                let needs = match moves {
                    true => LockMode::Update,
                    false => self.mode(&old, &new),
                };
                if mode != LockMode::Update && needs == LockMode::Update {
                    list.ops.push(RowOp::Object(now, LockMode::Update));
                }
                let added = checked
                    .and_then(|()| match moves {
                        true => self.take_over(&mut list, (&old, &new), place.to),
                        false => self.update(&mut list, (&old, &new), needs),
                    })
                    .and_then(|()| self.refer(&mut list, &new, Some(&old)))
                    .and_then(|()| self.check_views(&new, &broken))
                    .map(|()| self.gone(&old, Some(&new)));
                (new, added)
            }
            _ => {
                row.truncate(self.root.rows.columns.len());
                if mode != LockMode::Update {
                    list.ops.push(RowOp::Object(now, LockMode::Update));
                }
                let gone = self.gone(&row, None);
                let added = self.delete(&mut list, &row).map(|()| gone);
                (row, added)
            }
        };
        self.run_one(&list, 0, &row).await?;
        self.lose(added?)?;
        self.look_referred(&mut list).await?;
        self.keep(self.kept(&list, row, beside)?)
    }

    /// Inserts `row` under a row id that no row has: an id from before a restart with the clock
    /// set back is passed over.
    pub(super) async fn with_next_id(
        &mut self,
        mut row: Vec<Datum>,
        beside: Vec<Datum>,
        broken: &Datum,
    ) -> Result<()> {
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
                let kept = self.kept(&list, row, beside)?;
                return self.keep(kept);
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
                    let is_there = self.root.has_row_id() && self.is_row(key);
                    if !is_there && !self.claim(key, value).await? {
                        return Err(self.key_taken(key, row));
                    }
                }
                RowOp::Object(key, mode) => {
                    let locked = self.at(key).lock_object(key, mode);
                    self.st.stop.unless(pin!(locked)).await?;
                }
                RowOp::Take(entry, value) => self.take(entry, value).await?,
                op => unreachable!("{op:?} is not of a locked row"),
            }
            from = done + 1;
        }
    }

    /// Removes the entry of a locked row from an index that lacks some yet, if `value` says that it is this
    /// row's: one that the index lacks keeps nobody else from having its key.
    async fn take(&self, entry: &[u8], value: &[u8]) -> Result<()> {
        self.st.course.has_written();
        let take = async {
            let at = self.at(entry);
            // Nobody else changes that: the index's builder adds this row's entry under the row's lock.
            if !at.read_latest(entry, |v| v == Some(value)).await? {
                return Ok(());
            }
            // Whoever inserts the same key waits for this row's fate.
            at.lock_object(entry, LockMode::Update).await?;
            at.write(entry, None).await
        };
        let taken = async { take.await.map_err(Failure::from) };
        self.st.stop.unless(pin!(taken)).await
    }

    /// Inserts under a key that one row may have; false if another has it.
    pub(super) async fn claim(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        self.st.course.has_written();
        let insert = async {
            let r = self.at(key).insert_unique(key, value).await;
            r.map_err(Failure::from)
        };
        Ok(self.st.stop.unless(pin!(insert)).await? == Insert::Inserted)
    }

    pub(super) async fn lock(&self, key: &[u8], mode: LockMode) -> Result<Current> {
        self.st.course.has_written();
        let lock = async {
            let r = self.at(key).lock_current(self.st.view, key, mode).await;
            r.map_err(concurrent_update)
        };
        self.st.stop.unless(pin!(lock)).await
    }
}
