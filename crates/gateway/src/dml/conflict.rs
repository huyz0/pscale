//! `ON CONFLICT`: a row to insert that another is in the way of (`ExecOnConflictUpdate`).
//!
//! The rows in the way that the statement's view shows are looked up first, many at once, and are
//! asked for as they are; what is not as it was seen then is found by the insert itself. The keys that
//! count, the arbiters', are inserted before anything else of a row, so the store's answer to that is
//! the test, and once they are all there no other can come between.
//!
//! The rows in the way are locked in the order of the rows to insert, and updated together, with one
//! run of the statement's `SET` and `WHERE` for all of a list.

use std::pin::pin;

use pscale_catalog::entry::row_of_entry;
use pscale_exec::batch::{Batch, Column};
use pscale_exec::memory::Reservation;
use pscale_exec::ops::Run;
use pscale_exec::row::{Decoder, encode};
use pscale_exec::types::{Datum, Field};
use pscale_sql::plan::program::DoUpdate;
use pscale_sql::{SqlError, SqlState};
use pscale_store::StoreError;
use pscale_txn::{Current, LockMode, RowOp, RowOps, TxnError};

use super::list::{LIST_BYTES, List, Source};
use super::look::InTheWay;
use super::seen::Seen;
use super::{Target, failed, split};
use crate::error::{Result, changed_since, concurrent_update};
use crate::pace::Pace;
use crate::written::Written;

/// The rows in the way that wait to be updated, all locked.
pub(super) struct Met {
    /// As they are stored.
    rows: Written,
    /// Their bytes.
    bytes: usize,
    /// The row that was to be inserted instead of each.
    instead: Vec<Vec<Datum>>,
    held: Reservation,
    /// Their keys: each may be updated once.
    keys: Seen,
    /// What `RETURNING` reads, in the order of the rows to insert.
    kept: Vec<Kept>,
}

enum Kept {
    /// Of the row in the way with this number, if it is updated.
    Updated(usize),
    Inserted(Vec<u8>),
}

/// What became of the insert of an arbiter's key.
pub(super) enum Claimed {
    /// Nothing was in the way any more.
    Done,
    /// The row is not inserted.
    Not,
}

impl Met {
    pub(super) fn new(st: &crate::run::Statement) -> Met {
        Met {
            rows: Written::new(st),
            bytes: 0,
            instead: Vec::new(),
            held: st.budget.reservation(),
            keys: Seen::new(st.budget.reservation()),
            kept: Vec::new(),
        }
    }
}

impl Target<'_> {
    pub(super) fn do_update(&self) -> Option<&DoUpdate> {
        self.write.conflict.as_ref()?.update.as_ref()
    }

    /// Whether the update changes a key, by which the next rows may meet it.
    fn sets_keys(&self) -> bool {
        self.do_update()
            .is_some_and(|u| u.columns.iter().any(|c| self.keyed().contains(c)))
    }

    /// Whether the last row of `list` is one to update whose keys change.
    pub(super) fn waits_for(&self, list: &List) -> bool {
        list.rows.last().is_some_and(|r| r.met.is_some()) && self.sets_keys()
    }

    /// Asks in `list` for what is left alone or updated instead of inserting a row; returns it as it
    /// was seen.
    pub(super) fn leave(&self, list: &mut List, way: InTheWay) -> Vec<u8> {
        list.ops.push(RowOp::Seen(&way.key));
        if let Some(update) = self.do_update() {
            list.ops
                .push(RowOp::Lock(&way.key, self.update_mode(update)));
        }
        way.row
    }

    /// `ExecUpdateLockMode`.
    fn update_mode(&self, update: &DoUpdate) -> LockMode {
        match update.columns.iter().any(|c| self.keyed().contains(c)) {
            true => LockMode::Update,
            false => LockMode::NoKeyUpdate,
        }
    }

    /// Notes `now`, the row under `there` that is locked, for the update, if there is one: it was in
    /// the way of the row `at` of `batch`.
    pub(super) async fn meet(
        &mut self,
        there: &[u8],
        now: Vec<u8>,
        (batch, at): (&Batch, usize),
        source: &mut Run,
    ) -> Result<()> {
        if self.do_update().is_none() {
            return Ok(());
        }
        if self.met.keys.take(there)?.is_none() {
            // Whether it was updated before is known once that is done.
            self.update_met(source).await?;
            return self.insert_anew((batch, at), source).await;
        }
        let mut row = batch.row(at);
        self.broken(&mut row);
        self.note(now, row, source).await
    }

    /// Notes a row in the way, whose key is taken, for the update.
    async fn note(&mut self, now: Vec<u8>, instead: Vec<Datum>, source: &mut Run) -> Result<()> {
        if self.written.is_some() {
            self.met.kept.push(Kept::Updated(self.met.rows.len()));
        }
        // What it lacks may be long: it counts like the rest.
        let now = self.table().rows.whole(now)?;
        let long = |d: &Datum| d.bytes().map_or(0, <[u8]>::len);
        let long: usize = instead.iter().map(long).sum();
        self.met.bytes += now.len() + long;
        self.met.held.grow(size_of_val(&instead[..]) + long)?;
        self.met.rows.push(now)?;
        self.met.instead.push(instead);
        // The next rows may meet it under its new keys.
        if self.sets_keys() || self.met.bytes >= LIST_BYTES {
            self.update_met(source).await?;
        }
        Ok(())
    }

    /// The store stopped at `op`: the row in the way of the row `at` of `batch` is not as it was seen, or
    /// is locked. `now` is what it was.
    pub(super) async fn look_again(
        &mut self,
        op: RowOp<'_>,
        now: Option<Vec<u8>>,
        (batch, at): (&Batch, usize),
        source: &mut Run,
    ) -> Result<()> {
        // At READ COMMITTED the lock could follow the row to where it is no more in the way.
        if let (RowOp::Lock(key, mode), Some(now), true) = (op, now, self.st.one_snapshot)
            && self.lock(key, mode).await? == Current::Same
        {
            return self.meet(key, now, (batch, at), source).await;
        }
        self.insert_anew((batch, at), source).await
    }

    /// Inserts the row `at` of `batch` as if nothing had been seen in its way.
    async fn insert_anew(&mut self, (batch, at): (&Batch, usize), source: &mut Run) -> Result<()> {
        let mut list = List::default();
        let mut row = batch.row(at);
        if self.is_divided() {
            self.find_place(&row).await?;
        }
        self.add(&mut list, at, &mut row, None);
        // It does not come here again, having met nothing.
        Box::pin(self.run_some(&mut list, Source::Batch(batch, source))).await?;
        Ok(())
    }

    /// Inserts `key`, an arbiter's, of `row`, unless a row is in the way: that one is locked and
    /// noted for the update, or left alone.
    pub(super) async fn claim_or_meet(
        &mut self,
        (key, value): (&[u8], &[u8]),
        mut row: Vec<Datum>,
        source: &mut Run,
    ) -> Result<Claimed> {
        self.broken(&mut row);
        let mode = self.do_update().map(|u| self.update_mode(u));
        let mut there = Vec::new();
        loop {
            if self.claim(key, value).await? {
                return Ok(Claimed::Done);
            }
            if mode.is_none() && !self.st.one_snapshot {
                return Ok(Claimed::Not);
            }
            if !self.find_in_the_way(key, &mut there).await? {
                continue;
            }
            let Some(mode) = mode else {
                self.is_seen(&there).await?;
                return Ok(Claimed::Not);
            };
            let mut place = self.met.keys.take(&there)?;
            if place.is_none() {
                self.update_met(source).await?;
                place = self.met.keys.take(&there)?;
            }
            let Some(now) = self.hold(mode, key, &there).await? else {
                place.into_iter().for_each(|p| self.met.keys.give_back(p));
                continue;
            };
            self.note(now, row, source).await?;
            return Ok(Claimed::Not);
        }
    }

    /// Writes the key of the row that has `key`, an arbiter's, over `out`; false if none has now.
    async fn find_in_the_way(&self, key: &[u8], out: &mut Vec<u8>) -> Result<bool> {
        if self.is_row(key) {
            out.clear();
            out.extend_from_slice(key);
            return Ok(true);
        }
        let heap = self.table_of(key).rows.stored_under()?;
        let found = self.at(key).read_latest(key, |value| {
            let value = value?;
            Some(row_of_entry(out, heap, key, value))
        });
        let found = self.st.stop.unless(pin!(found)).await?;
        Ok(found.transpose()?.is_some())
    }

    /// `ExecCheckTIDVisible`: from REPEATABLE READ on, a row that others wrote after the snapshot is
    /// an error, though nothing is done to it.
    async fn is_seen(&self, key: &[u8]) -> Result<()> {
        let is = async {
            if self.at(key).wrote(key).await? {
                return Ok(true);
            }
            let copy = |r: Option<&[u8]>| r.map(<[u8]>::to_vec);
            let then = self.at(key).read(self.st.view, key, copy).await?;
            let same = |now: Option<&[u8]>| now == then.as_deref();
            self.at(key).read_latest(key, same).await
        };
        match self.st.stop.unless(pin!(is)).await? {
            true => Ok(()),
            false => Err(changed_since()),
        }
    }

    /// Locks the row under `there`, which has `key`, for the update, and returns it as it is now;
    /// `None` if it has that key no more.
    async fn hold(&self, mode: LockMode, key: &[u8], there: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut ops = RowOps::default();
        ops.push(RowOp::Seen(there));
        ops.push(RowOp::Lock(there, mode));
        let (done, r) = self.ask(&ops, 0).await?;
        r.map_err(|e| failed(&ops, done, e))?;
        let (at, stop) = (self.at(there), &self.st.stop);
        if done == 0 && stop.unless(pin!(at.wrote(there))).await? {
            // By this statement, or it would be as seen.
            return Err(twice());
        }
        let same = if done == 2 {
            true
        } else if self.st.one_snapshot {
            // It fails, unless whoever has a lock lets go of it.
            let lock = async {
                let r = at.lock_current(self.st.view, there, mode).await;
                r.map_err(|e| match e {
                    StoreError::Txn(TxnError::ConcurrentDelete) => changed_since(),
                    e => concurrent_update(e),
                })
            };
            stop.unless(pin!(lock)).await? == Current::Same
        } else {
            // Not where the row went that the view has there: the one that is in the way now.
            stop.unless(pin!(at.lock_object(there, mode))).await?;
            false
        };
        if !same && !self.is_row(key) {
            let mut now = Vec::new();
            if !self.find_in_the_way(key, &mut now).await? || now != there {
                return Ok(None);
            }
        }
        if self.st.one_snapshot {
            // Its columns decide what comes of it, so SERIALIZABLE counts it as read.
            let read = self.at(there).read(self.st.view, there, |_| ());
            self.st.stop.unless(pin!(read)).await?;
        }
        let now = self.at(there).read_latest(there, |r| r.map(<[u8]>::to_vec));
        self.st.stop.unless(pin!(now)).await
    }

    /// What the update reads: each of `rows`, its number, and the row to insert that it met.
    fn pairs(
        &self,
        update: &DoUpdate,
        rows: &[Vec<u8>],
        instead: Vec<Vec<Datum>>,
    ) -> Result<Written> {
        let fields: &[Field] = &self.root.rows.columns;
        // The rows again, by columns.
        let mut held = self.st.budget.reservation();
        held.grow(rows.iter().map(Vec::len).sum())?;
        let column = |f: &Field| Column::with_capacity(f.ty, rows.len());
        let mut columns = fields
            .iter()
            .map(column)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut decoder = Decoder::new(fields, &vec![true; fields.len()])?;
        for row in rows {
            decoder.row(row, &mut columns)?;
        }
        decoder.finish(&mut columns);
        let mut pairs = Written::new(self.st);
        let mut all = Vec::with_capacity(update.met.len());
        for (i, row) in instead.into_iter().enumerate() {
            all.clear();
            all.extend(columns.iter().map(|c| c.datum(i)));
            all.push(Datum::Int4(i as i32));
            all.extend(row);
            let mut value = Vec::new();
            encode(&all, &update.met, &mut value)?;
            pairs.push(value)?;
        }
        Ok(pairs)
    }

    /// Updates the rows that were in the way, and hands on to `RETURNING` what waited for them.
    pub(super) async fn update_met(&mut self, source: &mut Run) -> Result<()> {
        let update = self.write.conflict.as_ref().and_then(|c| c.update.as_ref());
        let Some(update) = update.filter(|_| !self.met.rows.is_empty()) else {
            return Ok(());
        };
        let met = std::mem::replace(&mut self.met, Met::new(self.st));
        let mut kept: Vec<Option<Vec<u8>>> = Vec::new();
        if self.written.is_some() {
            kept.resize(met.rows.len(), None);
        }
        let rows = self.pairs(update, &met.rows, met.instead)?;
        let mut run = self.st.run(&update.source, rows)?;
        let mut pace = Pace::new(&update.source, &self.st.node);
        let (mut batch, mut list) = (Batch::empty(), List::default());
        let width = self.root.rows.columns.len();
        let on = self.on;
        run.swap_values(source);
        while pace.step(&mut run, &mut batch)? {
            for i in 0..batch.rows() {
                let mut row = batch.row(i);
                let broken = self.broken(&mut row);
                let place = row.remove(width);
                let (old, new) = split(row, width, &update.columns);
                self.on = self.leaf_for(&old)?;
                self.stays(&old, &new)?;
                self.check(&new, &broken)?;
                self.key(&old, &mut list.key)?;
                self.update(&mut list, (&old, &new), self.mode(&old, &new))?;
                self.refer(&mut list, &new, Some(&old))?;
                self.after.lose(self.gone(&old, Some(&new)))?;
                if let (Datum::Int4(at), true) = (place, self.written.is_some()) {
                    kept[at as usize] = Some(list.value.clone());
                }
                self.count += 1;
                // One whose keys change comes alone, and only that can break a unique one.
                if list.is_full() || i + 1 == batch.rows() {
                    self.run_one(&list, 0, &new).await?;
                    self.look_referred(&mut list).await?;
                    list.clear();
                }
            }
        }
        self.on = on;
        run.swap_values(source);
        for k in met.kept {
            let row = match k {
                Kept::Updated(at) => kept[at].take(),
                Kept::Inserted(row) => Some(row),
            };
            if let (Some(all), Some(row)) = (&mut self.written, row) {
                all.push(row)?;
            }
        }
        Ok(())
    }

    /// That the update leaves the row in its partition.
    fn stays(&self, old: &[Datum], new: &[Datum]) -> Result<()> {
        let by = self.root.def.divided.iter().flat_map(|d| &d.columns);
        let is_same = by.into_iter().all(|c| old[*c] == new[*c]);
        let stays = match is_same {
            true => true,
            false => matches!(self.leaf_for(new), Ok(leaf) if leaf == self.on),
        };
        if stays && self.is_within(new)? {
            return Ok(());
        }
        let e = SqlError::new(
            SqlState::FEATURE_NOT_SUPPORTED,
            "invalid ON UPDATE specification",
        );
        Err(e
            .with_detail(
                "The result tuple would appear in a different partition than the original tuple.",
            )
            .into())
    }

    /// Keeps a row that was inserted for `RETURNING`, behind those that are still to be updated.
    pub(super) fn keep(&mut self, value: Option<Vec<u8>>) -> Result<()> {
        match (&mut self.written, value) {
            (Some(_), Some(row)) if !self.met.rows.is_empty() => {
                self.met.kept.push(Kept::Inserted(row));
                Ok(())
            }
            (Some(all), Some(row)) => all.push(row),
            _ => Ok(()),
        }
    }

    /// Takes back the keys that `ops` inserted: another of the row's was not free.
    pub(super) async fn take_back<'o>(&self, ops: impl Iterator<Item = RowOp<'o>>) -> Result<()> {
        let mut back = RowOps::default();
        for op in ops {
            if let RowOp::Insert(key, _) = op {
                back.push(RowOp::Delete(key));
            }
        }
        if back.is_empty() {
            return Ok(());
        }
        let (done, r) = self.ask(&back, 0).await?;
        r.map_err(|e| failed(&back, done, e))
    }
}

#[cold]
fn twice() -> crate::error::Failure {
    let e = SqlError::new(
        SqlState::CARDINALITY_VIOLATION,
        "ON CONFLICT DO UPDATE command cannot affect row a second time",
    );
    e.with_hint(
        "Ensure that no rows proposed for insertion within the same command have duplicate \
         constrained values.",
    )
    .into()
}
