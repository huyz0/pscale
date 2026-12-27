//! Reads that change nothing in the engine, so that many threads make them at once. They answer
//! `None` where a read has more to do (SSI's locks, a wait, own writes to put in order, an error
//! that ends the transaction): the caller then makes the same read alone.

use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_bucket::{Chunk, Marks, Passed, TOGETHER, View as Files};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::data::{Base, Bucket};
use super::scan::bounds;
use super::{Engine, Memory, View};
use crate::TxnId;

/// Ranges read between two looks at whether others wait.
const LOOK: usize = 16;

/// About how many keys a range has ([`Engine::shared_count`]).
#[derive(Debug)]
pub struct Count {
    /// In memory.
    pub held: usize,
    /// The transaction's own writes in the range, about.
    pub own: usize,
    /// The files that have others.
    pub files: Option<Arc<Files>>,
}

impl Engine {
    /// Whether reads of `id` leave no trace: it is open, and nothing notes what it reads. Then
    /// [`Engine::note_scan`] has nothing to do either.
    pub fn is_untracked(&self, id: TxnId) -> bool {
        self.is_active(id) && !self.is_ssi(id) && !self.remembers(id)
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
        if let Some(own) = self.own_write(id, key, view.mark) {
            return Some(Memory::Has(own));
        }
        if self.committing_at(key, view.ts).is_some() {
            return None;
        }
        let seen = self.data.get(key, view.ts);
        Some(seen.map(|v| v.and_then(|v| v.value)))
    }

    /// [`Engine::shared_read`] of each of `keys`, up to [`TOGETHER`], calling `visit` with the answers
    /// in their order until it breaks: the value, or where the files that know are. Rows in memory are looked up all at once, so it takes a
    /// fraction of the time. `None` at a key whose read has more to do.
    pub fn shared_reads(
        &self,
        id: TxnId,
        view: View,
        keys: &[&[u8]],
        mut visit: impl FnMut(Result<Option<&[u8]>, &Base>) -> ControlFlow<()>,
    ) -> Option<()> {
        if !self.is_untracked(id) {
            return None;
        }
        let of = |key: &[u8]| self.data.of(key);
        for keys in keys.chunk_by(|a, b| std::ptr::eq(of(a), of(b))) {
            let bucket = of(keys[0]);
            let base = bucket.base(view.ts);
            let mut seen = [None; TOGETHER];
            bucket.parts.get_many(keys, view.ts, &mut seen);
            for (key, seen) in keys.iter().zip(seen) {
                let read = match (self.own_write(id, key, view.mark), seen, &base) {
                    (Some(own), ..) => Ok(own),
                    _ if self.committing_at(key, view.ts).is_some() => {
                        return None;
                    }
                    (None, None, Some(base)) => Err(base),
                    (None, seen, _) => Ok(seen.and_then(|v| v.value)),
                };
                if visit(read).is_break() {
                    return Some(());
                }
            }
        }
        Some(())
    }

    /// [`Engine::scan_at`]; no row was visited if it answers `None`. What it leaves in `gone` is worth to be
    /// noted ([`Engine::note_gone`]).
    pub fn shared_scan(
        &self,
        id: TxnId,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut visit: impl FnMut(&[u8], &[u8]) -> ControlFlow<()>,
        gone: &mut Vec<Passed>,
    ) -> Option<Memory<()>> {
        if !self.is_untracked(id) || !self.txns[&id].writes.is_ordered() {
            return None;
        }
        let r = self.scan_from(id, view, start, end, &mut visit, gone);
        let r = r.ok()?;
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
        if !self.is_untracked(id) || !self.txns[&id].writes.is_ordered() {
            return None;
        }
        chunk.go_around(self.gone_in(id, view, range));
        chunk.note_from(self.settings.dead_rows_noted);
        self.chunk_from(id, view, range, chunk).ok()
    }

    /// Memory's part of the first of some short `ranges`, as [`Engine::scan_chunk`] gives that of one,
    /// all in `chunk`; stops early once others are `waiting`. Answers how many it is whole of, and
    /// their files. Not one if the first has more to do. If SSI tracks `id`, its caller notes each range
    /// it takes ([`Engine::note_scan`]).
    pub fn shared_chunks(
        &self,
        id: TxnId,
        view: View,
        ranges: &[KeyRange],
        chunk: &mut Chunk,
        waiting: impl Fn() -> bool,
    ) -> (usize, Option<Arc<Files>>) {
        let mut of = None;
        if !self.is_active(id) || self.ssi.is_doomed(id) || !self.txns[&id].writes.is_ordered() {
            return (0, of);
        }
        for (i, range) in ranges.iter().enumerate() {
            let Ok(Memory::Has(files)) = self.chunk_from(id, view, range, chunk) else {
                return (i, of);
            };
            let same = i == 0 || files.as_ref().map(Arc::as_ptr) == of.as_ref().map(Arc::as_ptr);
            if !same || chunk.is_cut() {
                return (i, of);
            }
            of = files;
            if i % LOOK == LOOK - 1 && waiting() {
                return (i + 1, of);
            }
        }
        (ranges.len(), of)
    }

    /// Adds to `found` the keys of memory to cut a scan of the range at, with about
    /// [`KEYS_PER_MARK`](pscale_bucket::KEYS_PER_MARK) keys between two neighbours, up to
    /// `enough` ([`Parts::marks`](pscale_bucket::Parts::marks)). Whether these are all, and the
    /// files that know others; `None` if the scan is not one to cut: SSI tracks it, it meets
    /// several buckets, or their files are not known.
    pub fn shared_marks(
        &self,
        id: TxnId,
        range: &KeyRange,
        found: &mut Marks,
        enough: impl Fn() -> bool,
    ) -> Option<(bool, Option<Arc<Files>>)> {
        if !self.is_untracked(id) {
            return None;
        }
        let (start, end) = bounds(range);
        let bucket = self.only_bucket(range)?;
        let all = bucket.parts.marks(start, end, found, enough);
        Some((all, bucket.files().cloned()))
    }

    /// The bucket that holds all of a range; none if several do, or if its files are not known.
    fn only_bucket(&self, range: &KeyRange) -> Option<&Bucket> {
        let (start, end) = bounds(range);
        let bucket = (self.data.is_one(start, end)).then(|| self.data.of(&range.start))?;
        (!bucket.is_unknown()).then_some(bucket)
    }

    /// About how many keys memory has in the range ([`Parts::count`](pscale_bucket::Parts::count)), how many
    /// writes the transaction has made in it, and the files that know of others. `None` as
    /// [`Engine::shared_marks`] says.
    pub fn shared_count(&self, id: TxnId, range: &KeyRange) -> Option<Count> {
        if !self.is_untracked(id) {
            return None;
        }
        let (start, end) = bounds(range);
        let bucket = self.only_bucket(range)?;
        Some(Count {
            held: bucket.parts.count(start, end),
            own: self.txns[&id].writes.count(|k| range.contains(k)),
            files: bucket.files().cloned(),
        })
    }

    /// About how many bytes memory has in the range
    /// ([`Parts::takes`](pscale_bucket::Parts::takes)), and the files of each bucket there that have others;
    /// or a bucket whose files are not known yet.
    pub fn shared_size(&self, range: &KeyRange) -> Result<(u64, Vec<Arc<Files>>), u64> {
        let (start, end) = bounds(range);
        let buckets = self.data.over(start, end);
        if let Some(unknown) = buckets.iter().find(|b| b.is_unknown()) {
            return Err(unknown.id);
        }
        let held = buckets.iter().map(|b| b.parts.takes(start, end)).sum();
        let files = buckets.iter().filter_map(|b| b.files().cloned());
        Ok((held, files.collect()))
    }
}
