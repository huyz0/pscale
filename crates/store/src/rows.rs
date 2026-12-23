//! Many operations on rows in few turns at the store.

use pscale_txn::{Base, Known, RowOps, RowsStop, View};

use crate::StoreError;
use crate::txn::{Txn, check_key};

/// How many operations on rows run before others get their turn at the store: some 100 µs.
const ROWS_A_TURN: usize = 256;

impl Txn {
    /// Runs `ops` from `from` on, in order, as a call for each would. Returns how many of them are
    /// done: all, or up to the first that must wait, has not its usual answer, or failed the
    /// statement. That one is to be asked for alone, which waits as it must.
    pub async fn run_rows(
        &self,
        view: View,
        ops: &RowOps,
        mut from: usize,
    ) -> (usize, Result<(), StoreError>) {
        (from..ops.len()).for_each(|i| check_key(ops.get(i).key()));
        let mut known: Option<Known> = None;
        while from < ops.len() {
            let to = ops.len().min(from + ROWS_A_TURN);
            let ran = self
                .store
                .with(|e| e.run_rows(self.id(), view, ops, (from, to), known.as_ref()));
            let stop;
            (from, stop) = match ran {
                Ok(ran) => ran,
                Err(e) => return (from, Err(e)),
            };
            known = match stop {
                RowsStop::Done => None,
                RowsStop::Alone => break,
                RowsStop::Failed(e) => return (from, Err(e.into())),
                RowsStop::Below(base) => match self.known(base, ops.get(from).key()).await {
                    Ok(known) => known,
                    Err(e) => return (from, Err(e)),
                },
            };
        }
        (from, Ok(()))
    }

    /// What the files of `base` say of an insert's `key`; `None` while they are not known.
    pub(crate) async fn known(&self, base: Base, key: &[u8]) -> Result<Option<Known>, StoreError> {
        let found = self.below(&base, key).await?;
        Ok(base.files.map(|files| Known {
            files,
            live: found.is_some_and(|f| f.value.is_some()),
        }))
    }
}
