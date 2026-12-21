//! Reads: points, scans and re-checks, with SSI's SIREAD locks and edges.

use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;

use super::{Engine, View, bounds_or_empty};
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
        for &w in self.pending.get(key).map(Vec::as_slice).unwrap_or(&[]) {
            if w != id {
                pairs.push((id, w));
            }
        }
        let seen = self.memtable.get(key, ts).map_or(Timestamp::ZERO, |v| v.ts);
        self.ssi_unseen(id, key, seen, pairs);
    }

    /// Edges from `id` to the writer of every version of `key` after the one it saw. Writers of
    /// one key can be concurrent: a unique insert or a derived write lands over a version newer
    /// than its snapshot.
    fn ssi_unseen(
        &self,
        id: TxnId,
        key: &[u8],
        mut seen: Timestamp,
        pairs: &mut Vec<(TxnId, TxnId)>,
    ) {
        while let Some(next) = self.memtable.first_after(key, seen) {
            pairs.extend(self.ssi.writer_at(next).map(|w| (id, w)));
            seen = next;
        }
    }

    /// Reads `key` at the statement's snapshot, own writes first.
    pub fn read(&mut self, id: TxnId, key: &[u8]) -> Result<Step<Option<&[u8]>>, TxnError> {
        let view = self.view(id)?;
        self.read_at(id, view, key)
    }

    /// Reads `key` as `view` sees it.
    pub fn read_at(
        &mut self,
        id: TxnId,
        view: View,
        key: &[u8],
    ) -> Result<Step<Option<&[u8]>>, TxnError> {
        self.active(id)?;
        let View { ts, mark } = view;
        if self.txns[&id].writes.get_at(key, mark).is_none() {
            let writers = self.pending.get(key).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(w) = self.committing_below(writers, ts) {
                return Ok(match self.wait_for_commit(id, w) {
                    Step::Wait(w) => Step::Wait(w),
                    Step::Done(()) => unreachable!(),
                });
            }
            if self.is_serializable(id) {
                if self.ssi.read_point(id, key).is_err() {
                    return Err(self.fail(id, TxnError::OutOfPredicateLocks));
                }
                let mut pairs = Vec::new();
                self.ssi_read_key(id, key, ts, &mut pairs);
                self.edges(id, &pairs)?;
            }
        }
        if let Some(own) = self.txns[&id].writes.get_at(key, mark) {
            return Ok(Step::Done(own));
        }
        Ok(Step::Done(self.memtable.get(key, ts).and_then(|v| v.value)))
    }

    /// The newest committed version of `key`, own writes first: what READ
    /// COMMITTED re-checks after [`RowLock::Changed`](crate::RowLock::Changed).
    pub fn read_latest(&mut self, id: TxnId) -> Result<LatestReader<'_>, TxnError> {
        self.active(id)?;
        Ok(LatestReader { engine: self, id })
    }

    /// Scans `[start, end)` at the statement's snapshot, own writes merged,
    /// calling `visit` per live row in key order until it breaks.
    pub fn scan(
        &mut self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<Step<()>, TxnError> {
        let view = self.view(id)?;
        self.scan_at(id, view, start, end, visit)
    }

    /// Scans `[start, end)` as `view` sees it, calling `visit` per live row in key order until
    /// it breaks.
    pub fn scan_at(
        &mut self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<Step<()>, TxnError> {
        self.active(id)?;
        let ts = view.ts;
        let blocker = self
            .pending
            .range::<[u8], _>(bounds_or_empty(start, end))
            .find_map(|(_, ws)| self.committing_below(ws, ts).filter(|w| *w != id));
        if let Some(w) = blocker {
            return Ok(self.wait_for_commit(id, w));
        }
        let last = self.merge_visit(id, start, end, view, &mut visit);
        if self.is_serializable(id) {
            let end = last.as_deref().map_or(end, Bound::Included);
            if self.ssi.read_range(id, start, end).is_err() {
                return Err(self.fail(id, TxnError::OutOfPredicateLocks));
            }
            let mut pairs = Vec::new();
            for (_, writers) in self.pending.range::<[u8], _>(bounds_or_empty(start, end)) {
                pairs.extend(writers.iter().filter(|w| **w != id).map(|w| (id, *w)));
            }
            let newer: Vec<(Box<[u8]>, Timestamp)> = self
                .memtable
                .scan_versions(start, end, ts)
                .filter(|e| e.newest > ts)
                .map(|e| {
                    (
                        Box::from(e.key),
                        e.visible.map_or(Timestamp::ZERO, |v| v.ts),
                    )
                })
                .collect();
            for (key, seen) in newer {
                self.ssi_unseen(id, &key, seen, &mut pairs);
            }
            self.edges(id, &pairs)?;
        }
        Ok(Step::Done(()))
    }

    /// Visits live rows of the range at `view`, own writes merged; returns the
    /// key it stopped at, if `visit` broke.
    pub(super) fn merge_visit(
        &self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        view: View,
        visit: &mut impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Option<Box<[u8]>> {
        let txn = &self.txns[&id];
        let mut last: Option<Box<[u8]>> = None;
        let mut committed = self.memtable.scan(start, end, view.ts).peekable();
        let mut own = txn.writes.range(start, end, view.mark).peekable();
        loop {
            let take_own = match (committed.peek(), own.peek()) {
                (None, None) => break,
                (Some(_), None) => false,
                (None, Some(_)) => true,
                (Some((ck, _)), Some((ok, _))) => ok <= ck,
            };
            let (key, value) = if take_own {
                let (k, v) = own.next().expect("peeked");
                if committed.peek().is_some_and(|(ck, _)| *ck == k) {
                    committed.next();
                }
                match v {
                    Some(v) => (k, v),
                    None => continue,
                }
            } else {
                committed.next().expect("peeked")
            };
            if visit(key, value).is_break() {
                last = Some(Box::from(key));
                break;
            }
        }
        last
    }
}

/// Reads the newest committed versions for one transaction's re-checks.
#[derive(Debug)]
pub struct LatestReader<'a> {
    engine: &'a Engine,
    id: TxnId,
}

impl LatestReader<'_> {
    /// The newest version of `key`: the transaction's own write, else the newest committed.
    pub fn get(&self, key: &[u8]) -> Option<&[u8]> {
        if let Some(own) = self.engine.txns[&self.id].writes.get(key) {
            return own;
        }
        self.engine.memtable.latest(key).and_then(|v| v.value)
    }
}
