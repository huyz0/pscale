//! About how many keys a range has, so that a query can tell a small one from a large one.

use std::ops::Bound;

use pscale_txn::wire_struct;

use crate::merge::range;
use crate::txn::Txn;

/// About how many keys a range has ([`Txn::weigh`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Weight {
    /// Those that were committed. One written again since it went to a file counts twice, and one
    /// deleted until no file has it.
    pub keys: usize,
    /// All that the transaction has written itself, inside the range or not.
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
            Some(files) => files.count(&all).await.ok()?,
            None => 0.0,
        };
        Some(Weight {
            keys: count.held + filed as usize,
            own: count.own,
        })
    }
}
