//! Point reads and re-checks, with SSI's SIREAD locks and edges.

use pscale_clock::Timestamp;

use super::serial::read_key;
use super::{Engine, Memory, View};
use crate::{Step, TxnError, TxnId};

impl Engine {
    /// SSI for a read of `key` at `ts` by serializable `id`: a SIREAD lock,
    /// and an edge to every concurrent writer of a version it does not see.
    fn ssi_read_key(
        &mut self,
        id: TxnId,
        key: &[u8],
        ts: Timestamp,
        pairs: &mut Vec<(TxnId, TxnId)>,
    ) {
        let others = self.writers(key).iter().filter(|w| w.txn != id);
        pairs.extend(others.map(|w| (id, w.txn)));
        let seen = self.data.held(key, ts).map_or(Timestamp::ZERO, |v| v.ts);
        self.ssi_unseen((id, key), seen, |_| true, pairs);
    }

    /// Edges from `id` to the writer of every version of `key` after the one it saw. Writers of
    /// one key can be concurrent: a unique insert or a derived write lands over a version newer
    /// than its snapshot. Only those that `finds` finds count.
    pub(super) fn ssi_unseen(
        &self,
        (id, key): (TxnId, &[u8]),
        mut seen: Timestamp,
        mut finds: impl FnMut(Option<&[u8]>) -> bool,
        pairs: &mut Vec<(TxnId, TxnId)>,
    ) {
        while let Some(next) = self.data.first_after(key, seen) {
            let writer = self.ssi.writer_at(next);
            let row = || self.data.held(key, next).and_then(|v| v.value);
            pairs.extend(writer.filter(|_| finds(row())).map(|w| (id, w)));
            seen = next;
        }
    }

    /// Reads `key` at the statement's snapshot, own writes first.
    pub fn read(&mut self, id: TxnId, key: &[u8]) -> Result<Step<Memory<Option<&[u8]>>>, TxnError> {
        let view = self.view(id)?;
        self.read_at(id, view, key)
    }

    /// Reads `key` as `view` sees it. With [`Memory::Below`] the read is noted like any other,
    /// and the answer is what the files say.
    pub fn read_at(
        &mut self,
        id: TxnId,
        view: View,
        key: &[u8],
    ) -> Result<Step<Memory<Option<&[u8]>>>, TxnError> {
        self.active(id)?;
        let View { ts, mark, .. } = view;
        if self.own_write(id, key, mark).is_none() {
            if let Some(w) = self.committing_below(self.writers(key), ts) {
                return Ok(self.wait_for_commit(id, w));
            }
            if self.remembers(id) {
                self.remember(id, |r| read_key(r, key))?;
            }
            if self.is_ssi(id) {
                if self.ssi.read_point(id, key).is_err() {
                    return Err(self.fail(id, TxnError::OutOfPredicateLocks));
                }
                let mut pairs = Vec::new();
                self.ssi_read_key(id, key, ts, &mut pairs);
                self.edges(id, &pairs)?;
                self.read_dropped(id, key)?;
            }
        }
        if let Some(own) = self.own_write(id, key, mark) {
            return Ok(Step::Done(Memory::Has(own)));
        }
        let seen = self.data.get(key, ts);
        Ok(Step::Done(seen.map(|v| v.and_then(|v| v.value))))
    }

    /// The newest committed version of `key`, own writes first: what READ
    /// COMMITTED re-checks after [`RowLock::Changed`](crate::RowLock::Changed). In a database spread
    /// over groups [`Engine::wait_for_newest`] comes first.
    pub fn read_latest(&mut self, id: TxnId) -> Result<LatestReader<'_>, TxnError> {
        self.active(id)?;
        Ok(LatestReader { engine: self, id })
    }

    /// Waits for a writer of `key` whose fate is open though it may let go of what guards the row: in
    /// a spread database a table's lock lies in one group and its catalog rows in another, so the
    /// lock can be free while the rows are still in doubt.
    pub fn wait_for_newest(&mut self, id: TxnId, key: &[u8]) -> Result<Step<()>, TxnError> {
        self.active(id)?;
        if !Self::is_spread(key) {
            return Ok(Step::Done(()));
        }
        // Its own is not in the log while it reads.
        Ok(
            match self.committing_below(self.writers(key), Timestamp::MAX) {
                Some(w) => self.wait_for_commit(id, w),
                None => Step::Done(()),
            },
        )
    }
}

/// Reads the newest committed versions for one transaction's re-checks.
#[derive(Debug)]
pub struct LatestReader<'a> {
    engine: &'a Engine,
    id: TxnId,
}

impl LatestReader<'_> {
    /// Whether the transaction's own newest write of `key` is a live value.
    pub fn own(&self, key: &[u8]) -> bool {
        let own = self.engine.own_write(self.id, key, usize::MAX);
        own.is_some_and(|v| v.is_some())
    }

    /// The newest version of `key`: the transaction's own write, else the newest committed.
    pub fn get(&self, key: &[u8]) -> Memory<Option<&[u8]>> {
        if let Some(own) = self.engine.own_write(self.id, key, usize::MAX) {
            return Memory::Has(own);
        }
        let newest = self.engine.data.latest(key);
        newest.map(|v| v.and_then(|v| v.value))
    }
}
