//! Reads that change nothing in the engine, so that many threads make them at once. They answer
//! `None` where a read has more to do (SSI's locks, a wait, an error that ends the transaction):
//! the caller then makes the same read alone.

use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_bucket::{Chunk, View as Files};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::{Engine, Memory, State, View};
use crate::TxnId;

impl Engine {
    fn is_active(&self, id: TxnId) -> bool {
        let open = self.txns.get(&id);
        open.is_some_and(|t| matches!(t.state, State::Active))
    }

    /// Whether reads of `id` leave no trace: it is open, and SSI does not track it. Then
    /// [`Engine::note_scan`] has nothing to do either.
    pub fn is_untracked(&self, id: TxnId) -> bool {
        self.is_active(id) && !self.is_serializable(id)
    }

    /// [`Engine::version_at`], which SSI never tracks.
    pub fn shared_version(&self, id: TxnId, view: View, key: &[u8]) -> Option<Memory<Timestamp>> {
        if !self.is_active(id) || self.ssi.is_doomed(id) {
            return None;
        }
        self.version_from(view, key).ok()
    }

    /// [`Engine::read_at`].
    pub fn shared_read(&self, id: TxnId, view: View, key: &[u8]) -> Option<Memory<Option<&[u8]>>> {
        if !self.is_untracked(id) {
            return None;
        }
        if let Some(own) = self.txns[&id].writes.get_at(key, view.mark) {
            return Some(Memory::Has(own));
        }
        let writers = self.pending.get(key).map(Vec::as_slice).unwrap_or(&[]);
        if self.committing_below(writers, view.ts).is_some() {
            return None;
        }
        let seen = self.data.get(key, view.ts);
        Some(seen.map(|v| v.and_then(|v| v.value)))
    }

    /// [`Engine::scan_at`]; no row was visited if it answers `None`.
    pub fn shared_scan(
        &self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Option<Memory<()>> {
        if !self.is_untracked(id) {
            return None;
        }
        let r = self.scan_from(id, view, start, end, &mut visit).ok()?;
        Some(r.map(|_| ()))
    }

    /// [`Engine::scan_chunk`]; nothing was pushed if it answers `None`.
    pub fn shared_chunk(
        &self,
        id: TxnId,
        view: View,
        range: &KeyRange,
        chunk: &mut Chunk,
    ) -> Option<Memory<Option<Arc<Files>>>> {
        if !self.is_untracked(id) {
            return None;
        }
        self.chunk_from(id, view, range, chunk).ok()
    }
}
