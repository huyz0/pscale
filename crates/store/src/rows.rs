//! Many operations on rows in few turns at the store.

use std::sync::Arc;

use pscale_txn::{
    Base, Current, Engine, IfHeld, Known, Laid, LockMode, Looked, Memory, Referred, RowOp, RowOps,
    RowsStop, Sheet, Step, View, row_behind,
};

use crate::StoreError;
use crate::txn::{Txn, check_key};
use crate::wait::Waits;

/// How many operations on rows run before others get their turn at the store: some 100 µs.
const ROWS_A_TURN: usize = 256;

/// A call for each row of a sheet.
pub(crate) fn apart(sheet: &Sheet) -> RowOps {
    let mut ops = RowOps::default();
    let rows = sheet.rows(0, sheet.len());
    rows.for_each(|(key, value)| ops.push(RowOp::Fresh(key, value)));
    ops
}

impl Txn {
    /// Writes the rows of a sheet, which nobody else can lock or write before this transaction commits
    /// ([`Engine::write_sheet`], [`Engine::write_fresh`]). Returns the first that it wrote a value under
    /// the key of before, if there is one; what lies behind that is not written.
    pub async fn write_sheet(
        &self,
        view: View,
        sheet: &Arc<Sheet>,
    ) -> Result<Option<usize>, StoreError> {
        let mut looked = Looked::default();
        loop {
            match self.now(|e, id| e.write_sheet_in(id, sheet, (&mut looked, ROWS_A_TURN))) {
                Ok(Some(Laid::Whole)) => return Ok(None),
                Ok(Some(Laid::There(i))) => return Ok(Some(i)),
                Ok(Some(Laid::Apart)) => break,
                Ok(None) => {}
                Err(StoreError::NotServing) if self.store.resumes().await => {}
                Err(e) => return Err(e),
            }
        }
        let ops = apart(sheet);
        let (done, r) = self.run_rows(view, &ops, 0).await;
        r.map(|()| (done < ops.len()).then_some(done))
    }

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
                Err(StoreError::NotServing) if self.store.resumes().await => continue,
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

    /// Locks the rows of `ops`, which are nothing but [`RowOp::Lock`], in order, until `want` are
    /// locked, and says where each is now that it came to ([`pscale_txn::Engine::lock_rows`]).
    pub async fn lock_rows(
        &self,
        view: View,
        ops: &RowOps,
        (held, want): (IfHeld, usize),
    ) -> Result<Vec<Current>, StoreError> {
        let mut found = Vec::new();
        loop {
            let from = found.len();
            let how = (held, want, ROWS_A_TURN);
            let lock = |e: &mut Engine, id| e.lock_rows(id, view, ops, how, &mut found);
            if held != IfHeld::Wait {
                self.wait(Waits::Commit, lock).await?;
            } else {
                let step = match self.now(lock) {
                    Err(StoreError::NotServing) if self.store.resumes().await => continue,
                    r => r?,
                };
                if let Step::Wait(_) = step
                    && let RowOp::Lock(key, mode) = ops.get(found.len())
                {
                    found.push(self.lock_current(view, key, mode).await?);
                }
            }
            let stopped = held == IfHeld::Stop && found.last() == Some(&Current::Held);
            if stopped || found.len() == ops.len() || found.len() == from {
                return Ok(found);
            }
        }
    }

    /// Whether there is a row under `key` for another to refer to, which then keeps its key
    /// ([`pscale_txn::Engine::refer`]). If it is an entry of an index, `heap` is what the rows are under.
    pub async fn refer(
        &self,
        view: View,
        key: &[u8],
        heap: Option<u32>,
    ) -> Result<bool, StoreError> {
        check_key(key);
        let mut known: Option<Known> = None;
        loop {
            let asked = self.ask(Waits::Lock, |e, id| {
                e.refer(id, view, (key, heap), known.as_ref(), true)
            });
            let base = match asked.await? {
                Memory::Has(Referred::Kept) => return Ok(true),
                Memory::Has(Referred::Missing) => return Ok(false),
                Memory::Has(Referred::InSnapshot) => {
                    let row = |v: &[u8]| heap.and_then(|heap| row_behind(key, heap, v));
                    let Some(row) = self.read(view, key, |v| v.map(row)).await? else {
                        return Ok(false);
                    };
                    if let Some(row) = row {
                        self.wait(Waits::Lock, |e, id| e.keep_key(id, &row)).await?;
                    }
                    self.lock_current(view, key, LockMode::KeyShare).await?;
                    return Ok(true);
                }
                Memory::Below(base) => base,
            };
            known = self.known(base, key).await?;
        }
    }

    /// What the files of `base` say of an operation's `key`; `None` while they are not known.
    pub(crate) async fn known(&self, base: Base, key: &[u8]) -> Result<Option<Known>, StoreError> {
        let found = self.below(&base, key).await?;
        Ok(base.files.map(|files| Known {
            files,
            value: found.and_then(|f| f.value).map(|v| v.to_vec()),
        }))
    }
}
