//! What an index over the rows takes from the store (decision OQ-78).

use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_bucket::{Tap, Untapped, View as Files};
use pscale_clock::Timestamp;
use pscale_fold::{BoxFuture, Reading, Rows, RowsError};
use pscale_sst::KeyRange;
use pscale_txn::{BeginOptions, Isolation, Sought, View};

use crate::limits::Limits;
use crate::store::Store;
use crate::txn::Txn;
use crate::wait::Waits;
use crate::{Chunk, StoreError};

impl Store {
    /// The files of the bucket with the key `key`, as this leader's reads see them now; none if it has
    /// none.
    pub async fn files_at(&self, key: &[u8]) -> Result<Option<Arc<Files>>, StoreError> {
        loop {
            let bucket = {
                let g = self.lock();
                if g.stopped {
                    return Err(StoreError::Stopped);
                }
                let replica = &g.groups[self.at].replica;
                if replica.tenure().is_none() {
                    return Err(StoreError::NotServing);
                }
                match replica.files_at(key) {
                    Ok(files) => return Ok(files),
                    Err(bucket) => bucket,
                }
            };
            self.load(bucket).await?;
        }
    }

    /// A tap on the keys of `range`, for whoever has what the files hold up to the freeze at `after`
    /// ([`pscale_txn::Engine::tap`]). Commits go on while memory is copied. If it is refused, the
    /// files are to be asked for anew.
    pub fn tap(
        &self,
        range: &KeyRange,
        after: u64,
        limit: usize,
    ) -> Result<Result<Tap, Untapped>, StoreError> {
        let mut tap = None;
        loop {
            let mut g = self.lock();
            if g.stopped {
                return Err(StoreError::Stopped);
            }
            let replica = &mut g.groups[self.at].replica;
            let Some(engine) = replica.engine() else {
                return Err(StoreError::NotServing);
            };
            let tap = match &mut tap {
                Some(tap) => tap,
                none => match engine.tap(range.clone(), after, limit) {
                    Ok(new) => none.insert(new),
                    Err(why) => return Ok(Err(why)),
                },
            };
            if engine.copy(tap) {
                break;
            }
        }
        Ok(tap.ok_or(Untapped::Gone))
    }
}

impl Txn {
    /// To be called before an index over the rows of `range` is read as `view` sees them: every commit
    /// that `view` sees is in the taps on that range then ([`pscale_txn::Engine::read_index`]).
    pub async fn read_index(
        &self,
        view: View,
        range: &KeyRange,
        sought: Option<&Sought>,
    ) -> Result<(), StoreError> {
        self.wait(Waits::Commit, |e, id| e.read_index(id, view, range, sought))
            .await
    }

    /// What the transaction itself wrote to `range`, as [`pscale_txn::Engine::own_writes`] gives it.
    /// Nobody else gets at the store meanwhile, so `visit` is to break after a while and go on in
    /// another call.
    pub fn own_writes(
        &self,
        view: View,
        range: &KeyRange,
        visit: impl FnMut(&[u8], Option<&[u8]>) -> ControlFlow<()>,
    ) -> Result<(), StoreError> {
        self.alone(|e, id| e.own_writes(id, view, range, visit))
    }
}

impl Rows for Store {
    fn files<'a>(&'a self, key: &'a [u8]) -> BoxFuture<'a, Result<Option<Arc<Files>>, RowsError>> {
        Box::pin(async { Ok(self.files_at(key).await?) })
    }

    fn tap(
        &self,
        range: &KeyRange,
        after: u64,
        limit: usize,
    ) -> Result<Result<Tap, Untapped>, RowsError> {
        Ok(Store::tap(self, range, after, limit)?)
    }

    fn read(&self, range: &KeyRange) -> Result<Box<dyn Reading>, RowsError> {
        let options = BeginOptions {
            read_only: true,
            ..BeginOptions::new(Isolation::RepeatableRead)
        };
        let txn = self.begin(options, Limits::default())?;
        Ok(Box::new(Scan {
            view: txn.view()?,
            txn,
            range: range.clone(),
            chunk: Chunk::whole(),
            more: true,
        }))
    }
}

/// A transaction that reads a range from its start to its end.
struct Scan {
    txn: Txn,
    view: View,
    range: KeyRange,
    chunk: Chunk,
    more: bool,
}

impl Reading for Scan {
    fn ts(&self) -> Timestamp {
        self.view.ts()
    }

    fn next<'a>(
        &'a mut self,
        row: &'a mut (dyn FnMut(&[u8], &[u8]) + Send),
    ) -> BoxFuture<'a, Result<bool, RowsError>> {
        Box::pin(async {
            if !self.more {
                return Ok(false);
            }
            let start = Bound::Included(&*self.range.start);
            let end = self.range.end.as_deref();
            let end = end.map_or(Bound::Unbounded, Bound::Excluded);
            let chunk = &mut self.chunk;
            self.txn.scan(self.view, start, end, chunk).await?;
            for i in 0..chunk.len() {
                let (key, value) = chunk.row(i);
                row(key, value);
            }
            self.more = chunk.more();
            Ok(self.more)
        })
    }
}
