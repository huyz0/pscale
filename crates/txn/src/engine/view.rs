//! What a statement sees: a snapshot and a length of its transaction's own writes.

use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;

use super::Engine;
use crate::{Step, TxnError, TxnId};

/// What a statement sees: commits at or below its snapshot, and its transaction's writes before
/// it began (what Postgres's command id does). A query keeps its view between calls, so rows
/// written or committed after it began never appear in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub(crate) ts: Timestamp,
    pub(crate) mark: usize,
}

impl View {
    /// The snapshot.
    pub fn ts(self) -> Timestamp {
        self.ts
    }
}

impl Engine {
    /// The current statement's view, taking its snapshot if it has none; every write so far is
    /// in it.
    pub fn view(&mut self, id: TxnId) -> Result<View, TxnError> {
        let ts = self.snapshot(id)?;
        let mark = self.txns[&id].writes.len();
        Ok(View { ts, mark })
    }

    /// Keeps `view` readable after its statement (a suspended portal), until as many
    /// [`Engine::unpin`]s.
    pub fn pin(&mut self, view: View) {
        *self.pins.entry(view.ts).or_default() += 1;
    }

    /// Ends one [`Engine::pin`].
    pub fn unpin(&mut self, view: View) {
        if let Some(n) = self.pins.get_mut(&view.ts) {
            *n -= 1;
            if *n == 0 {
                self.pins.remove(&view.ts);
                self.prune_moves();
            }
        }
    }

    /// The oldest snapshot an open transaction or a pinned view may still read at: no version
    /// it sees may be dropped.
    pub fn oldest_view(&self) -> Option<Timestamp> {
        let open = self.txns.values().filter_map(|t| t.snapshot);
        open.chain(self.pins.keys().next().copied()).min()
    }

    /// The commit timestamp of the version of `key` that `view` sees, zero if none, waiting for
    /// a commit at or below it that is not durable yet. SSI does not track the read: the caller
    /// uses it for the catalog, which Postgres does not predicate-lock either.
    pub fn version_at(
        &mut self,
        id: TxnId,
        view: View,
        key: &[u8],
    ) -> Result<Step<Timestamp>, TxnError> {
        self.active(id)?;
        let writers = self.pending.get(key).map_or(&[][..], Vec::as_slice);
        if let Some(w) = self.committing_below(writers, view.ts) {
            return Ok(match self.wait_for_commit(id, w) {
                Step::Wait(w) => Step::Wait(w),
                Step::Done(()) => unreachable!("a wait"),
            });
        }
        let seen = self.memtable.get(key, view.ts);
        Ok(Step::Done(seen.map_or(Timestamp::ZERO, |v| v.ts)))
    }

    /// The commit timestamp of the newest version of `key`, zero if none.
    pub fn newest_version(&self, key: &[u8]) -> Timestamp {
        self.memtable.latest(key).map_or(Timestamp::ZERO, |v| v.ts)
    }

    /// Scans `[start, end)` in key order until `visit` breaks, seeing the newest committed
    /// version of each key and all of `id`'s own writes, whatever its snapshot: an index build
    /// under the table's lock, and catalog lookup. SSI does not track it.
    pub fn scan_latest(
        &mut self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<(), TxnError> {
        self.active(id)?;
        let newest = View {
            ts: Timestamp::MAX,
            mark: usize::MAX,
        };
        self.merge_visit(id, start, end, newest, &mut visit);
        Ok(())
    }
}
