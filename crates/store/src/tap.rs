//! What an index over the rows takes from the store (decision OQ-78).

use std::sync::Arc;

use pscale_bucket::{Tap, Untapped, View as Files};
use pscale_sst::KeyRange;
use pscale_txn::View;

use crate::StoreError;
use crate::store::Store;
use crate::txn::Txn;
use crate::wait::Waits;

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
    pub async fn read_index(&self, view: View, range: &KeyRange) -> Result<(), StoreError> {
        self.wait(Waits::Commit, |e, id| e.read_index(id, view, range))
            .await
    }
}
