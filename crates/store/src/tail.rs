//! Where the last keys of a range begin, for a scan that goes backwards.

use std::ops::Bound;

use pscale_bucket::is_gone;
use pscale_clock::Timestamp;
use pscale_fold::{FoldError, Replaced};
use pscale_txn::Memory;

use crate::StoreError;
use crate::merge::{is_known, range};
use crate::txn::Txn;
use crate::wait::Waits;

/// Times it goes on in files that replaced others before it gives up.
const REPLACEMENTS: usize = 8;

impl Txn {
    /// A key inside the range with about `keys` keys from there to the range's end, or a block of
    /// a file's; none if there are fewer. The range from that key on, that key with it, is then
    /// [`Txn::scan`]'s to read, and what comes before it the next one's.
    pub async fn tail(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        keys: usize,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let all = range(start, end);
        if all.is_empty() {
            return Ok(None);
        }
        let mut replaced = Replaced::default();
        for _ in 0..REPLACEMENTS {
            let beside = self.beside(|e, id| e.shared_tail(id, &all, keys));
            let known = match beside.filter(is_known) {
                Some(m) => m,
                None => {
                    self.ask(Waits::Commit, |e, id| e.tail(id, &all, keys))
                        .await?
                }
            };
            let Memory::Has((held, files)) = known else {
                unreachable!("asked until the files are known")
            };
            let Some(files) = files.map(|f| replaced.current(f)) else {
                return Ok(held);
            };
            match files.tail(&all, keys).await {
                Ok(below) => return Ok(held.max(below)),
                Err(e) if is_gone(&e) => {
                    // Which versions they have does not matter for where keys are.
                    let bucket = self.store.files().of(files.manifest().bucket);
                    let new = bucket.replace(&files, Timestamp::MAX, &mut replaced).await;
                    new.map_err(|e| StoreError::from(&e))?;
                }
                Err(e) => return Err(StoreError::from(&FoldError::Sst(e))),
            }
        }
        Err(StoreError::from(&FoldError::Contended))
    }
}
