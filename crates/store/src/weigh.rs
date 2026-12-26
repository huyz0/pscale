//! About how many keys a range has, so that a query can tell a small one from a large one.

use pscale_fold::FoldError;
use pscale_txn::{Memory, wire_struct};
use std::ops::Bound;

use crate::StoreError;
use crate::merge::range;
use crate::txn::Txn;
use crate::wait::Waits;

/// About how many keys a range has ([`Txn::weigh`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Weight {
    /// Those that were committed. One written again since it went to a file counts twice, and one
    /// deleted until no file has it.
    pub keys: usize,
    /// Those that the transaction has written, about.
    pub own: usize,
}

wire_struct! {
    Weight { keys, own }
}

impl Txn {
    /// About how many keys `[start, end)` has: within a factor of two for many, and within some
    /// thousand, or a block of each file, for few. It reads of the files' indexes what is not in
    /// hand of the range's two ends. `None` for a serializable transaction, a range over
    /// several buckets, and files that are not known yet or do not answer.
    pub async fn weigh(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Weight> {
        let all = range(start, end);
        if all.is_empty() {
            return Some(Weight::default());
        }
        let count = self.beside(|e, id| e.shared_count(id, &all))?;
        let filed = match count.files {
            // A failure is for the scan to meet, if it still does.
            Some(files) => files.count(&all).await.ok()?.entries,
            None => 0.0,
        };
        Some(Weight {
            keys: count.held + filed as usize,
            own: count.own,
        })
    }

    /// About how many bytes `[start, end)` takes: of files what they have of it, compressed as it is, and of
    /// memory its keys and values, each version for itself. Of a file that holds the beginning or the
    /// end, it is right to a block at each. The range may be over several buckets; the files of those
    /// that the leader does not know yet are loaded. A commit of several groups that is on its way counts.
    pub async fn size(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, StoreError> {
        let all = range(start, end);
        if all.is_empty() {
            return Ok(0);
        }
        let settled = self.ask(Waits::Commit, |e, id| {
            Ok(e.wait_for_commits(id, &all).map(Memory::Has))
        });
        settled.await?;
        let (held, files) = loop {
            let sized = match self.store.shared(|e| Some(e.shared_size(&all))) {
                Some(sized) => sized,
                None => {
                    let g = self.store.lock();
                    if g.stopped {
                        return Err(StoreError::Stopped);
                    }
                    let engine = g.groups[self.store.at].replica.shared();
                    engine.ok_or(StoreError::NotServing)?.shared_size(&all)
                }
            };
            match sized {
                Ok(sized) => break sized,
                Err(bucket) => self.store.load(bucket).await?,
            }
        };
        let mut filed = 0.0;
        for bucket in files {
            let counted = bucket.count(&all).await;
            filed += counted
                .map_err(|e| StoreError::from(&FoldError::Sst(e)))?
                .bytes;
        }
        Ok(held + filed as u64)
    }
}
