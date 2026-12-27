//! Range scans: over memory in one call, or its part of one chunk of a scan that goes on in the
//! files ([`pscale_bucket::MergeScan`]).

use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_bucket::{Chunk, Entry, Passed, Trail, View as Files};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::serial::read_index;
use super::{Engine, Memory, View};
use crate::ssi::Tests;
use crate::{Sought, Step, TxnError, TxnId};

/// The bounds of `r`.
pub(super) fn bounds(r: &KeyRange) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = r.end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
    (Bound::Included(&r.start), end)
}

impl Engine {
    /// Scans `[start, end)` at the statement's snapshot, own writes merged,
    /// calling `visit` per live row in key order until it breaks.
    pub fn scan(
        &mut self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<Step<Memory<()>>, TxnError> {
        let view = self.view(id)?;
        self.scan_at(id, view, start, end, visit)
    }

    /// Scans `[start, end)` as `view` sees it, calling `visit` per live row in key order until
    /// it breaks. [`Memory::Below`]: the range has files, no row was visited, and the scan goes
    /// chunk by chunk ([`Engine::scan_chunk`]).
    pub fn scan_at(
        &mut self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<Step<Memory<()>>, TxnError> {
        self.active(id)?.writes.put_in_order();
        let mut gone = Vec::new();
        let last = self.scan_from(id, view, start, end, &mut visit, &mut gone);
        gone.into_iter().for_each(|g| self.note_gone(id, view, g));
        let last = match last {
            Ok(Memory::Has(last)) => last,
            Ok(Memory::Below(base)) => return Ok(Step::Done(Memory::Below(base))),
            Err(w) => return Ok(self.wait_for_commit(id, w)),
        };
        let end = last.as_deref().map_or(end, Bound::Included);
        self.note_range(id, view, (start, end), None)?;
        Ok(Step::Done(Memory::Has(())))
    }

    /// [`Engine::scan_at`] with nothing to change: the key it stopped at, if `visit` broke, or
    /// whose commit it must wait for, with no row visited. In `gone` where it found no row though it passed
    /// many entries.
    pub(super) fn scan_from(
        &self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        visit: &mut impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
        gone: &mut Vec<Passed>,
    ) -> Result<Memory<Option<Box<[u8]>>>, TxnId> {
        if let Some(base) = self.data.scan_base(start, end, view.ts) {
            return Ok(Memory::Below(base));
        }
        match self.committing_in(id, start, end, view.ts) {
            Some(w) => Err(w),
            None => Ok(Memory::Has(self.live_rows(
                id,
                (start, end),
                view,
                visit,
                gone,
            ))),
        }
    }

    /// Scans `[start, end)` in key order until `visit` breaks, seeing the newest committed
    /// version of each key and all of `id`'s own writes, whatever its snapshot: an index build
    /// under the table's lock, and catalog lookup. SSI does not track it. In a spread database it
    /// waits as [`Engine::wait_for_newest`] does. [`Memory::Below`] as
    /// for [`Engine::scan_at`]; the chunks are read at [`Engine::newest`].
    pub fn scan_latest(
        &mut self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
    ) -> Result<Step<Memory<()>>, TxnError> {
        self.active(id)?.writes.put_in_order();
        if let Bound::Included(first) | Bound::Excluded(first) = start
            && Self::is_spread(first)
            && let Some(w) = self.committing_in(id, start, end, Timestamp::MAX)
        {
            return Ok(self.wait_for_commit(id, w));
        }
        if let Some(base) = self.data.scan_base(start, end, Timestamp::MAX) {
            return Ok(Step::Done(Memory::Below(base)));
        }
        self.live_rows(
            id,
            (start, end),
            Self::newest(),
            &mut visit,
            &mut Vec::new(),
        );
        Ok(Step::Done(Memory::Has(())))
    }

    /// The view that sees the newest commits, those after it too, and all of its transaction's
    /// writes.
    pub fn newest() -> View {
        View {
            ts: Timestamp::MAX,
            mark: usize::MAX,
            tag: 0,
            holds: false,
        }
    }

    /// Memory's part of the next chunk of a scan: what `view` sees in memory from the start of
    /// `range` on, own writes and deletes included, until the range ends or `chunk` is full; and
    /// the files as of the same moment, which hold the rest. The rows its caller then takes from
    /// both must be noted ([`Engine::note_scan`]).
    ///
    /// # Panics
    ///
    /// If the range meets two buckets: a statement scans one database's keys.
    pub fn scan_chunk(
        &mut self,
        id: TxnId,
        view: View,
        range: &KeyRange,
        chunk: &mut Chunk,
    ) -> Result<Step<Memory<Option<Arc<Files>>>>, TxnError> {
        self.active(id)?.writes.put_in_order();
        chunk.go_around(self.gone_in(id, view, range));
        chunk.note_from(self.settings.dead_rows_noted);
        match self.chunk_from(id, view, range, chunk) {
            Ok(files) => Ok(Step::Done(files)),
            Err(w) => Ok(self.wait_for_commit(id, w)),
        }
    }

    /// [`Engine::scan_chunk`] with nothing to change, or whose commit it must wait for.
    pub(super) fn chunk_from(
        &self,
        id: TxnId,
        view: View,
        range: &KeyRange,
        chunk: &mut Chunk,
    ) -> Result<Memory<Option<Arc<Files>>>, TxnId> {
        let (start, end) = bounds(range);
        let base = self.data.scan_base(start, end, view.ts);
        if base.as_ref().is_some_and(|b| b.files.is_none()) {
            let base = base.expect("just seen");
            return Ok(Memory::Below(base));
        }
        assert!(self.data.is_one(start, end), "a scan stays in one bucket");
        let of_spread =
            matches!(start, Bound::Included(k) | Bound::Excluded(k) if Self::is_spread(k));
        if (view.ts < Timestamp::MAX || of_spread)
            && let Some(w) = self.committing_in(id, start, end, view.ts)
        {
            return Err(w);
        }
        let before = chunk.ends_before().map(<[u8]>::to_vec);
        let end = before.as_deref().map_or(end, Bound::Excluded);
        self.merge(id, start, end, view, |k, seen| {
            let more = match seen {
                Seen::Live(v) => chunk.push(k, Some(v)),
                Seen::Deleted => chunk.push(k, None),
                Seen::Nothing => chunk.pass(k),
            };
            if more {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        });
        let files = base.and_then(|b| b.files);
        Ok(Memory::Has(files))
    }

    /// Notes that `id` read `[start, end)` as `view` sees it, at SERIALIZABLE: to be called for the
    /// chunks of a scan, with what its statement got to, before the statement's result counts.
    /// Writes since the chunk was taken are found here, since memory keeps them.
    pub fn note_scan(
        &mut self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<(), TxnError> {
        self.active(id)?;
        self.note_range(id, view, (start, end), None)
    }

    /// SSI for a scan of a range by `id`: a SIREAD lock on it, and an edge to every concurrent
    /// writer of a version it does not see, and with `sought` finds. In a spread database the range is
    /// remembered.
    pub(super) fn note_range(
        &mut self,
        id: TxnId,
        view: View,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        sought: Option<&Sought>,
    ) -> Result<(), TxnError> {
        if self.remembers(id) {
            self.remember(id, |r| {
                r.range(start, end);
                if let Bound::Included(k) | Bound::Excluded(k) = start {
                    read_index(r, k);
                }
            })?;
            // With the chunks before it.
            let reads = self.txns[&id].reads.as_deref();
            if let Some((start, end)) = reads.and_then(|r| r.around(start)) {
                self.data.watch(start, end);
            }
            return Ok(());
        }
        if !self.is_ssi(id) {
            return Ok(());
        }
        if self.ssi.read_range(id, start, end, sought).is_err() {
            return Err(self.fail(id, TxnError::OutOfPredicateLocks));
        }
        let mut pairs = Vec::new();
        let mut tests = Tests::new();
        let mut finds = |row: Option<&[u8]>| {
            sought.is_none_or(|sought| row.is_some_and(|row| tests.finds(sought, row)))
        };
        // Nobody else's write makes an edge.
        for w in self.ssi.all_tracked().filter(|w| *w != id) {
            let writer = self.txns.get_mut(&w);
            if writer.is_some_and(|txn| txn.writes_in(start, end, &mut finds)) {
                pairs.push((id, w));
            }
        }
        let ts = view.ts;
        let newer: Vec<(Box<[u8]>, Timestamp)> = self
            .data
            .scan_versions(start, end, ts)
            .filter(|e| e.newest > ts)
            .map(|e| {
                let seen = e.visible.map_or(Timestamp::ZERO, |v| v.ts);
                (Box::from(e.key), seen)
            })
            .collect();
        for (key, seen) in newer {
            self.ssi_unseen((id, &key), seen, &mut finds, &mut pairs);
        }
        self.edges(id, &pairs)?;
        match start {
            Bound::Included(k) | Bound::Excluded(k) => self.read_dropped(id, k),
            Bound::Unbounded => Ok(()),
        }
    }

    /// Visits every live row of the range in memory, and goes around the stretches known to have none; in
    /// `gone` others that it passed. Returns the key it stopped at, if `visit` broke.
    fn live_rows(
        &self,
        id: TxnId,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        view: View,
        visit: &mut impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
        gone: &mut Vec<Passed>,
    ) -> Option<Box<[u8]>> {
        let mut trail = Trail::default();
        trail.note_from(self.settings.dead_rows_noted);
        let mut from = start.map(<[u8]>::to_vec);
        loop {
            let from_here = from.as_ref().map(|k| &k[..]);
            let around = self.gone_between(id, view, from_here, end);
            let to = around.as_ref().map_or(end, |g| Bound::Excluded(&g.start));
            let last = self.merge(id, from_here, to, view, |k, seen| match seen {
                Seen::Live(v) => {
                    if trail.is_on() {
                        note(gone, trail.row(k));
                    }
                    visit(k, v)
                }
                Seen::Deleted => {
                    trail.pass(1, k, start);
                    ControlFlow::Continue(())
                }
                Seen::Nothing => ControlFlow::Continue(()),
            });
            if last.is_some() {
                return last;
            }
            let Some(KeyRange {
                start,
                end: Some(on),
            }) = around
            else {
                break;
            };
            trail.around(&start);
            from = Bound::Included(on);
        }
        if let Bound::Included(k) | Bound::Excluded(k) = end {
            gone.extend(trail.row(k));
        }
        None
    }

    /// Visits every key of the range in memory with what `view` sees of it, own writes merged;
    /// returns the key it stopped at, if `visit` broke.
    fn merge(
        &self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        view: View,
        mut visit: impl FnMut(&[u8], Seen<'_>) -> ControlFlow<()>,
    ) -> Option<Box<[u8]>> {
        let txn = &self.txns[&id];
        let mut own = txn.writes.range(start, end, view.mark).peekable();
        if own.peek().is_none() {
            // Nothing to merge, as nearly always.
            let mut last = None;
            let each = |key: &[u8], value: Option<&[u8]>, any: bool| {
                let step = visit(key, if any { value.into() } else { Seen::Nothing });
                if step.is_break() {
                    last = Some(Box::from(key));
                }
                step
            };
            let _ = self.data.visit_versions(start, end, view.ts, each);
            return last;
        }
        let committed = self.data.scan_versions(start, end, view.ts);
        let mut committed = committed.map(|e| (e.key, seen(&e))).peekable();
        loop {
            let take_own = match (committed.peek(), own.peek()) {
                (None, None) => return None,
                (Some(_), None) => false,
                (None, Some(_)) => true,
                (Some((ck, _)), Some((ok, _))) => ok <= ck,
            };
            let (key, value) = if take_own {
                let (k, v) = own.next().expect("peeked");
                if committed.peek().is_some_and(|(ck, _)| *ck == k) {
                    committed.next();
                }
                (k, v.into())
            } else {
                committed.next().expect("peeked")
            };
            if visit(key, value).is_break() {
                return Some(Box::from(key));
            }
        }
    }
}

#[inline(never)]
fn note(gone: &mut Vec<Passed>, one: Option<Passed>) {
    gone.extend(one);
}

/// What a view sees of a key memory has versions of.
#[derive(Clone, Copy)]
enum Seen<'a> {
    Live(&'a [u8]),
    Deleted,
    /// Every version is newer: the files may have one it sees.
    Nothing,
}

impl<'a> From<Option<&'a [u8]>> for Seen<'a> {
    fn from(v: Option<&'a [u8]>) -> Self {
        v.map_or(Seen::Deleted, Seen::Live)
    }
}

fn seen<'a>(e: &Entry<'a>) -> Seen<'a> {
    e.visible.map_or(Seen::Nothing, |v| v.value.into())
}
