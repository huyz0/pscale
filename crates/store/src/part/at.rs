//! The operations on a transaction's rows in one group, wherever that is led.

mod copies;
mod many;
mod refer;
mod run;
mod sheet;
mod sizes;

use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_txn::wire::Wire;
use pscale_txn::{Current, IfHeld, Insert, LockMode, RowOps, TxnError, View, fits};

use run::{ROWS_AFTER_STOP, ROWS_AT_ONCE, some_of};

use super::said::{Op, Rows, Sought, take_some};
use super::{Across, Locked, Part};
use crate::txn::Txn;
use crate::{Chunk, StoreError};

/// A transaction's rows in one group ([`Txn::at`]).
pub struct At<'a> {
    pub(super) txn: &'a Txn,
    pub(super) part: Option<(&'a Across, Part)>,
    /// If the rows have a copy in several groups, each of those: this is the first of them.
    pub(super) copies: Vec<At<'a>>,
    /// What a write locks beside each other copy, in [`LockMode::Share`].
    pub(super) beside: Vec<u8>,
}

impl At<'_> {
    /// [`Txn::read`].
    pub async fn read<R>(
        &self,
        view: View,
        key: &[u8],
        mut f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.read(view, key, f).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.read(view, key, f).await
                }
                Part::There(p) => {
                    let row = p.send(now, Op::Read(view, key)).answer().await?;
                    Ok(f(row_of(&row)?))
                }
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::read_latest`].
    pub async fn read_latest<R>(
        &self,
        key: &[u8],
        mut f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.read_latest(key, f).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.read_latest(key, f).await,
                Part::There(p) => {
                    let row = p.send(now, Op::Latest(key)).answer().await?;
                    Ok(f(row_of(&row)?))
                }
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::wrote`].
    pub async fn wrote(&self, key: &[u8]) -> Result<bool, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.wrote(key);
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.wrote(key),
                Part::There(p) => p.ask(now, Op::Wrote(key)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::scan`]. Of another node's rows the next chunk is asked for while the caller works on
    /// this one.
    pub async fn scan(
        &self,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        match &self.part {
            None => self.txn.scan(view, start, end, chunk).await,
            Some((a, p)) => {
                let scan = a.scan(p, Some(view.into()), (start, end), chunk);
                self.txn.fails(scan.await)
            }
        }
    }

    /// [`Txn::cuts`]. The rows of another group are read by one thread, so there are none for them.
    pub async fn cuts(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Vec<Vec<u8>> {
        match &self.part {
            None => self.txn.cuts(start, end).await,
            Some(_) => Vec::new(),
        }
    }

    /// [`Txn::tail`].
    pub async fn tail(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        keys: usize,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.tail(start, end, keys).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.tail(start, end, keys).await,
                Part::There(p) => p.ask(now, Op::Tail(start, end, keys)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::scan_latest`].
    pub async fn scan_latest(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        match &self.part {
            None => self.txn.scan_latest(start, end, chunk).await,
            Some((a, p)) => self.txn.fails(a.scan(p, None, (start, end), chunk).await),
        }
    }

    /// [`Txn::lock_object`].
    pub async fn lock_object(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        if !self.copies.is_empty() {
            return self.lock_object_in_all(key, mode).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.lock_object(key, mode).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.lock_object(key, mode).await,
                Part::There(p) => p.ask(now, Op::LockObject(key, mode)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::lock_object_aside`].
    pub async fn lock_object_aside(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.lock_object_aside(key, mode).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.lock_object_aside(key, mode).await,
                Part::There(p) => p.ask(now, Op::LockAside(key, mode)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::try_lock_object`].
    pub async fn try_lock_object(&self, key: &[u8], mode: LockMode) -> Result<bool, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.try_lock_object(key, mode).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.try_lock_object(key, mode).await,
                Part::There(p) => p.ask(now, Op::TryLock(key, mode)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// Whether merges are late in the group, so that commits to it wait: [`crate::Store::merges_are_late`].
    pub async fn merges_are_late(&self) -> Result<bool, StoreError> {
        match &self.part {
            None => Ok(self.txn.store.merges_are_late()),
            Some((_, Part::Here(p))) => Ok(p.merges_are_late()),
            Some((a, Part::There(p))) => {
                let now = a.state().now;
                self.txn.fails(p.ask(now, Op::Late).await)
            }
        }
    }

    /// [`Txn::lock_newest`]. The part may be asked for the row under a key too, at a `view` taken
    /// before the lock is there: none comes back if the statement needs a new view. With a mode, the
    /// row is locked as well if nobody has to be waited for: a write of it by this statement is then
    /// not waited for ([`At::run_rows`]).
    pub async fn lock_newest(
        &self,
        (key, mode): (&[u8], LockMode),
        row: Option<(View, &[u8], Option<LockMode>)>,
    ) -> Result<(Timestamp, Option<Option<Vec<u8>>>), StoreError> {
        let Some((a, part)) = &self.part else {
            return Ok((self.txn.lock_newest(key, mode).await?, None));
        };
        let now = a.state().now;
        let row = row.map(|(view, key, lock)| Sought {
            key,
            view: view.into(),
            // Here a write takes no round trip.
            lock: lock.filter(|_| matches!(part, Part::There(_))),
        });
        let r = async {
            let p = match part {
                Part::Here(p) => {
                    let (newest, read) = p.lock_newest((key, mode), now, row).await?;
                    return Ok((newest, read.map(|(row, _)| row)));
                }
                Part::There(p) => p,
            };
            let said = p.send(now, Op::LockNewest(key, mode, row)).answer().await?;
            let mut b = &said[..];
            let gone = StoreError::Txn(TxnError::NoSuchTxn);
            let newest = Timestamp::take(&mut b).ok_or(gone)?;
            let read = match bool::take(&mut b).ok_or(gone)? {
                true => {
                    let locked = bool::take(&mut b).ok_or(gone)?;
                    if let Some((r, mode)) = row.and_then(|r| Some((r, r.lock?))).filter(|_| locked)
                    {
                        a.state().locked = Some(Locked {
                            view: r.view,
                            key: r.key.to_vec(),
                            mode,
                        });
                    }
                    Some(row_of(b)?.map(<[u8]>::to_vec))
                }
                false => None,
            };
            Ok((newest, read))
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::lock_current`].
    pub async fn lock_current(
        &self,
        view: View,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Current, StoreError> {
        if !self.copies.is_empty() {
            return self.lock_current_in_all(view, key, mode).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.lock_current(view, key, mode).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.lock_current(view, key, mode).await
                }
                Part::There(p) => p.ask(now, Op::LockCurrent(view, key, mode)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::insert_unique`].
    pub async fn insert_unique(&self, key: &[u8], value: &[u8]) -> Result<Insert, StoreError> {
        if !self.copies.is_empty() {
            return self.insert_in_all(key, value).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.insert_unique(key, value).await;
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.insert_unique(now, key, value).await
                }
                Part::There(p) => {
                    check_size(key, Some(value))?;
                    p.ask(now, Op::Insert(key, value)).await
                }
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::write`].
    pub async fn write(&self, key: &[u8], value: Option<&[u8]>) -> Result<(), StoreError> {
        if !self.copies.is_empty() {
            return self.write_in_all(key, value).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.write(key, value);
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.write(now, key, value)
                }
                Part::There(p) => {
                    check_size(key, value)?;
                    p.ask(now, Op::Write(key, value)).await
                }
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::note_move`].
    pub async fn note_move(&self, old: &[u8], new: &[u8]) -> Result<(), StoreError> {
        if !self.copies.is_empty() {
            return self.note_move_in_all(old, new).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.note_move(old, new);
        };
        let now = a.state().now;
        let r = async {
            match part {
                Part::Here(p) => p.note_move(old, new),
                Part::There(p) => p.ask(now, Op::Moved(old, new)).await,
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::run_rows`].
    pub async fn run_rows(
        &self,
        view: View,
        ops: &RowOps,
        from: usize,
    ) -> (usize, Result<(), StoreError>) {
        if !self.copies.is_empty() {
            return self.run_in_all(view, ops, from).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.run_rows(view, ops, from).await;
        };
        let (done, r) = Self::run_there((a, part), view, ops, from).await;
        (done, self.txn.fails(r))
    }

    /// [`Txn::lock_rows`].
    pub async fn lock_rows(
        &self,
        view: View,
        ops: &RowOps,
        (held, want): (IfHeld, usize),
    ) -> Result<Vec<Current>, StoreError> {
        if !self.copies.is_empty() {
            return self.lock_in_all(view, ops, (held, want)).await;
        }
        let Some((a, part)) = &self.part else {
            return self.txn.lock_rows(view, ops, (held, want)).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            let p = match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    return p.lock_rows(view, ops, (held, want)).await;
                }
                Part::There(p) => p,
            };
            let mut found: Vec<Current> = Vec::new();
            let (mut left, mut most) = (want, want.clamp(ROWS_AFTER_STOP, ROWS_AT_ONCE));
            loop {
                let from = found.len();
                let to = some_of(ops, from, most);
                most = ROWS_AT_ONCE.min(most * 4);
                if left == 0 || to == from {
                    return Ok(found);
                }
                let op = Op::LockRows(view, Rows::Of(ops, from..to), held, left);
                let more = p.ask::<Vec<Current>>(now, op).await?;
                left -= left.min(more.iter().filter(|c| c.is_locked()).count());
                let ended = more.len() < to - from;
                let refused = held == IfHeld::Stop && more.last() == Some(&Current::Held);
                found.extend(more);
                if ended || refused {
                    return Ok(found);
                }
            }
        };
        self.txn.fails(r.await)
    }
}

/// One that no write takes is not worth sending, and may be larger than a message.
fn check_size(key: &[u8], value: Option<&[u8]>) -> Result<(), StoreError> {
    match fits(key, value) {
        true => Ok(()),
        false => Err(TxnError::RowTooLarge.into()),
    }
}

fn row_of(mut b: &[u8]) -> Result<Option<&[u8]>, StoreError> {
    take_some(&mut b).ok_or(StoreError::Txn(TxnError::NoSuchTxn))
}
