//! The operations on a transaction's rows in one group, wherever that is led.

use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_txlog::GroupId;
use pscale_txn::wire::Wire;
use pscale_txn::{Current, Insert, LockMode, RowOp, RowOps, TxnError, View, fits};

use super::said::{Op, Point, Rows, ScanOf, take_some};
use super::{Across, Part};
use crate::txn::Txn;
use crate::{Chunk, LOOKUPS, StoreError, Weight};

/// How many row operations go to another node at once, and about how many bytes of them.
const ROWS_AT_ONCE: usize = 1_024;
const BYTES_AT_ONCE: usize = 256 << 10;

/// A transaction's rows in one group ([`Txn::at`]).
pub struct At<'a> {
    pub(super) txn: &'a Txn,
    pub(super) part: Option<(&'a Across, Part)>,
}

impl Txn {
    /// [`Txn::weigh`] in `group`, as [`Txn::at`] has it. Nothing fails with it: what cannot be asked has no
    /// weight, and the reads that follow tell why.
    pub async fn weigh_at(
        &self,
        group: GroupId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Option<Weight> {
        let across = self.across.as_ref().filter(|a| a.home.group != group);
        let Some(a) = across else {
            return self.weigh(start, end).await;
        };
        if !self.is_open() {
            return None;
        }
        match a.part(&self.store, group).await.ok()? {
            Part::Here(p) => p.weigh(start, end).await,
            Part::There(p) => {
                let now = a.state().now;
                p.ask(now, Op::Weigh(start, end)).await.ok()?
            }
        }
    }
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

    /// [`Txn::read_many`], in one message to another node.
    pub async fn read_many(
        &self,
        view: View,
        keys: &[&[u8]],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        let Some((a, part)) = self.part.as_ref().filter(|_| !keys.is_empty()) else {
            return self.txn.read_many(view, keys, chunk).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.read_many(view, keys, chunk).await
                }
                Part::There(p) => {
                    let keys = &keys[..keys.len().min(LOOKUPS)];
                    let said = p.send(now, Op::Reads(view, keys.into())).answer().await?;
                    let mut b = &said[..];
                    chunk.restart();
                    let looked = usize::take(&mut b).filter(|n| (1..=keys.len()).contains(n));
                    let looked = looked.filter(|_| chunk.fill_with(b).is_some());
                    looked.ok_or(StoreError::Txn(TxnError::NoSuchTxn))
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

    /// [`Txn::lock_newest`]. The part may be asked for the row under a key too, at a `view` taken
    /// before the lock is there: none comes back if the statement needs a new view.
    pub async fn lock_newest(
        &self,
        (key, mode): (&[u8], LockMode),
        row: Option<(View, &[u8])>,
    ) -> Result<(Timestamp, Option<Option<Vec<u8>>>), StoreError> {
        let Some((a, part)) = &self.part else {
            return Ok((self.txn.lock_newest(key, mode).await?, None));
        };
        let now = a.state().now;
        let row = row.map(|(view, k)| (Point::from(view), k));
        let r = async {
            let p = match part {
                Part::Here(p) => return p.lock_newest((key, mode), now, row).await,
                Part::There(p) => p,
            };
            let said = p.send(now, Op::LockNewest(key, mode, row)).answer().await?;
            let mut b = &said[..];
            let gone = StoreError::Txn(TxnError::NoSuchTxn);
            let newest = Timestamp::take(&mut b).ok_or(gone)?;
            let read = match bool::take(&mut b).ok_or(gone)? {
                true => Some(row_of(b)?.map(<[u8]>::to_vec)),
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
        let Some((a, part)) = &self.part else {
            return self.txn.run_rows(view, ops, from).await;
        };
        let (done, r) = Self::run_there((a, part), view, ops, from).await;
        (done, self.txn.fails(r))
    }

    async fn run_there(
        (a, part): (&Across, &Part),
        view: View,
        ops: &RowOps,
        mut from: usize,
    ) -> (usize, Result<(), StoreError>) {
        let (now, view) = (a.state().now, view.into());
        let p = match part {
            Part::Here(p) => {
                if let Err(e) = p.follow(now).await {
                    return (from, Err(e));
                }
                return p.run_rows((now, view), ops, from).await;
            }
            Part::There(p) => p,
        };
        while from < ops.len() {
            let to = some_of(ops, from);
            if to == from {
                return (from, Err(TxnError::RowTooLarge.into()));
            }
            let op = Op::Rows(view, Rows::Of(ops, from..to));
            let (done, failed) = match p.ask::<(usize, Option<StoreError>)>(now, op).await {
                Ok(r) => r,
                Err(e) => return (from, Err(e)),
            };
            from = to.min(from + done);
            if let Some(e) = failed {
                return (from, Err(e));
            }
            if from < to {
                break;
            }
        }
        (from, Ok(()))
    }
}

/// One that no write takes is not worth sending, and may be larger than a message.
fn check_size(key: &[u8], value: Option<&[u8]>) -> Result<(), StoreError> {
    match fits(key, value) {
        true => Ok(()),
        false => Err(TxnError::RowTooLarge.into()),
    }
}

/// Up to where the operations of `ops` from `from` on go in one message: before one that is too
/// large.
fn some_of(ops: &RowOps, from: usize) -> usize {
    let mut bytes = 0;
    let mut to = from;
    while to < ops.len().min(from + ROWS_AT_ONCE) && bytes < BYTES_AT_ONCE {
        let (key, value) = match ops.get(to) {
            RowOp::Insert(k, v) | RowOp::Put(k, v) | RowOp::Fresh(k, v) => (k, Some(v)),
            // A new key is no longer than the one of the row's insert.
            RowOp::Lock(k, _) | RowOp::Object(k, _) | RowOp::Delete(k) | RowOp::Moved(k, _) => {
                (k, None)
            }
        };
        if !fits(key, value) {
            break;
        }
        bytes += key.len() + value.map_or(0, <[u8]>::len);
        to += 1;
    }
    to
}

fn row_of(mut b: &[u8]) -> Result<Option<&[u8]>, StoreError> {
    take_some(&mut b).ok_or(StoreError::Txn(TxnError::NoSuchTxn))
}

impl Across {
    async fn scan(
        &self,
        part: &Part,
        view: Option<Point>,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        let p = match part {
            Part::Here(p) => {
                let now = self.state().now;
                p.follow(now).await?;
                return p.scan(view, (start, end), chunk).await;
            }
            Part::There(p) => p,
        };
        if chunk.is_done() {
            chunk.clear();
            return Ok(());
        }
        let ask = |scan: u64, after: Option<&[u8]>| {
            let now = self.state().now;
            let next = ScanOf {
                scan,
                view,
                start,
                end,
                after,
            };
            p.send(now, Op::Scan(next))
        };
        let (scan, asked) = match chunk.ahead.take() {
            Some(ahead) => ahead,
            None => {
                let scan = {
                    let mut s = self.state();
                    s.scans += 1;
                    s.scans
                };
                (scan, ask(scan, chunk.after()))
            }
        };
        let came = asked.answer().await?;
        chunk
            .fill_with(&came)
            .ok_or(StoreError::Txn(TxnError::NoSuchTxn))?;
        // Not of the newest versions, which the caller may change before it asks for more.
        if view.is_some() && chunk.more() {
            chunk.ahead = Some((scan, ask(scan, chunk.after())));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of 2,000 rows of `len` bytes, under keys of eight, go in the first message.
    fn first(len: usize) -> usize {
        let mut ops = RowOps::default();
        for i in 0..2_000_u64 {
            ops.push(RowOp::Put(&i.to_be_bytes(), &vec![1; len]));
        }
        some_of(&ops, 0)
    }

    #[test]
    fn a_message_has_so_many_rows_or_bytes_of_them() {
        assert_eq!(first(10), ROWS_AT_ONCE);
        // The one that reaches the bound is the last.
        assert_eq!(first(1_016), BYTES_AT_ONCE / 1_024);
        assert_eq!(first(1_015), BYTES_AT_ONCE / 1_023 + 1);
        assert_eq!(first(BYTES_AT_ONCE), 1);
    }
}
