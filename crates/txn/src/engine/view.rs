//! What a statement sees: a snapshot and a length of its transaction's own writes.

use pscale_clock::Timestamp;

use super::{Engine, Memory};
use crate::txn::Txn;
use crate::{Isolation, Step, TxnError, TxnId};

/// What a statement sees: commits at or below its snapshot, and its transaction's writes before
/// it began (what Postgres's command id does). A query keeps its view between calls, so rows
/// written or committed after it began never appear in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub(crate) ts: Timestamp,
    pub(crate) mark: usize,
    /// Its transaction looks for versions newer than the snapshot, which only memory answers.
    pub(crate) holds: bool,
    /// Which of its transaction's views it is, for a caller that counts them; 0 from the engine.
    pub tag: u64,
}

impl View {
    /// What a statement of a transaction, `READ ONLY` or not, sees whose snapshot is `ts`: of the
    /// writes made here, the first `mark`. For one below SERIALIZABLE.
    pub fn at(ts: Timestamp, mark: usize, read_only: bool) -> View {
        View {
            ts,
            mark,
            holds: !read_only,
            tag: 0,
        }
    }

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
        let txn = &self.txns[&id];
        Ok(View {
            ts,
            mark: txn.writes.len(),
            holds: holds_memory(txn),
            tag: 0,
        })
    }

    /// Keeps `view` readable after its statement (a suspended portal), until as many
    /// [`Engine::unpin`]s.
    pub fn pin(&mut self, view: View) {
        *self.pins.entry((view.ts, view.holds)).or_default() += 1;
    }

    /// Ends one [`Engine::pin`].
    pub fn unpin(&mut self, view: View) {
        if let Some(n) = self.pins.get_mut(&(view.ts, view.holds)) {
            *n -= 1;
            if *n == 0 {
                self.pins.remove(&(view.ts, view.holds));
                self.prune_moves();
            }
        }
    }

    /// The oldest snapshot an open transaction or a pinned view may still read at: no version
    /// it sees may be dropped.
    pub fn oldest_view(&self) -> Option<Timestamp> {
        let open = self.txns.values().filter_map(|t| t.snapshot);
        open.chain(self.pins.keys().next().map(|(ts, _)| *ts)).min()
    }

    /// The oldest snapshot of those that look for newer versions, for write conflicts and SSI:
    /// memory keeps every version above it. A READ ONLY transaction below SERIALIZABLE does not
    /// look, so a long one (`pg_dump`) stops no fold from freeing memory.
    pub(super) fn oldest_held(&self) -> Option<Timestamp> {
        let open = self.txns.values().filter(|t| holds_memory(t));
        let open = open.filter_map(|t| t.snapshot);
        let pins = self.pins.keys().filter(|(_, holds)| *holds);
        open.chain(pins.map(|(ts, _)| *ts).next()).min()
    }

    /// The commit timestamp of the version of `key` that `view` sees, zero if none, waiting for
    /// a commit at or below it that is not durable yet. SSI does not track the read: the caller
    /// uses it for the catalog, which Postgres does not predicate-lock either.
    pub fn version_at(
        &mut self,
        id: TxnId,
        view: View,
        key: &[u8],
    ) -> Result<Step<Memory<Timestamp>>, TxnError> {
        self.active(id)?;
        match self.version_from(view, key) {
            Ok(ts) => Ok(Step::Done(ts)),
            Err(w) => Ok(self.wait_for_commit(id, w)),
        }
    }

    /// [`Engine::version_at`] with nothing to change, or whose commit it must wait for.
    pub(super) fn version_from(&self, view: View, key: &[u8]) -> Result<Memory<Timestamp>, TxnId> {
        let writers = self.writers(key);
        if let Some(w) = self.committing_below(writers, view.ts) {
            return Err(w);
        }
        let seen = self.data.get(key, view.ts);
        Ok(seen.map(|v| v.map_or(Timestamp::ZERO, |v| v.ts)))
    }

    /// The commit timestamp of the newest version of `key`, zero if none.
    pub fn newest_version(&self, key: &[u8]) -> Memory<Timestamp> {
        let newest = self.data.latest(key);
        newest.map(|v| v.map_or(Timestamp::ZERO, |v| v.ts))
    }
}

fn holds_memory(t: &Txn) -> bool {
    !t.opts.read_only || t.opts.isolation == Isolation::Serializable
}
