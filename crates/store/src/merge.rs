//! Reads that memory does not answer: points and scans that go on in the files.

use std::future::poll_fn;
use std::ops::Bound;
use std::sync::Arc;
use std::task::Poll;

use pscale_bucket::{At, Found, MergeScan, Passed, View as Files, is_gone};
use pscale_fold::{FoldError, Replaced};
use pscale_sst::KeyRange;
use pscale_sst::block::Key;
use pscale_txn::{Base, Engine, Memory, Step, TxnError, TxnId, View};

use crate::txn::Txn;
use crate::wait::Waits;
use crate::{Chunk, StoreError};

/// A chunk that took so many more reads of the files than it has rows lets others look before each further one.
const FILLS: usize = 8;

/// Is pending once, and ready at once.
async fn give_way() {
    let mut gave = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut gave, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// A scan of memory and files, between two chunks of rows.
#[derive(Debug)]
pub(crate) struct Merge {
    scan: MergeScan,
    /// The memory part and the files were taken, and are not used up.
    taken: bool,
    files: Option<Arc<Files>>,
    replaced: Replaced,
}

impl Merge {
    pub(crate) fn new(range: KeyRange, view: View, whole: bool) -> Self {
        let scan = MergeScan::new(range, view.ts());
        Self {
            scan: if whole { scan.whole() } else { scan },
            taken: false,
            files: None,
            replaced: Replaced::default(),
        }
    }

    /// Gives back the pages of the files that it holds, and keeps its place.
    pub(crate) fn pause(&mut self) {
        self.scan.pause();
    }

    /// [`Merge::take`] beside other reads, if it has nothing else to do and the files are known.
    fn take_shared(&mut self, e: &Engine, id: TxnId, view: View) -> Option<()> {
        let replaced = &self.replaced;
        let r = self
            .scan
            .chunk(|range, rows| match e.shared_chunk(id, view, range, rows) {
                Some(Memory::Has(files)) => Ok(files.map(|f| replaced.current(f))),
                _ => Err(()),
            });
        r.ok()?;
        self.taken = true;
        self.files = self.scan.files().cloned();
        Some(())
    }

    /// Takes memory's part of the next chunk, and the files as of the same moment.
    fn take(
        &mut self,
        e: &mut Engine,
        id: TxnId,
        view: View,
    ) -> Result<Step<Memory<()>>, TxnError> {
        let mut other = None;
        let replaced = &self.replaced;
        let r = self.scan.chunk(|range, rows| {
            let step = e.scan_chunk(id, view, range, rows).map_err(Some)?;
            if let Step::Done(Memory::Has(files)) = step {
                return Ok(files.map(|f| replaced.current(f)));
            }
            other = Some(step.map(|m| m.map(|_| ())));
            Err(None)
        });
        match r {
            Ok(()) => {
                self.taken = true;
                self.files = self.scan.files().cloned();
                Ok(Step::Done(Memory::Has(())))
            }
            Err(None) => Ok(other.expect("set above")),
            Err(Some(e)) => Err(e),
        }
    }
}

/// `k` and what follows it: the first key after it.
fn after(k: &[u8]) -> Vec<u8> {
    [k, &[0]].concat()
}

pub(crate) fn range(start: Bound<&[u8]>, end: Bound<&[u8]>) -> KeyRange {
    KeyRange {
        start: match start {
            Bound::Included(k) => k.to_vec(),
            Bound::Excluded(k) => after(k),
            Bound::Unbounded => Vec::new(),
        },
        end: match end {
            Bound::Included(k) => Some(after(k)),
            Bound::Excluded(k) => Some(k.to_vec()),
            Bound::Unbounded => None,
        },
    }
}

/// The bounds of `r`.
pub(crate) fn bounds(r: &KeyRange) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let end = r.end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
    (Bound::Included(&r.start), end)
}

/// Whether memory answered or named the files to read on in; those of a bucket not loaded yet
/// are asked for by [`Txn::ask`].
pub(crate) fn is_known<T>(m: &Memory<T>) -> bool {
    !matches!(m, Memory::Below(b) if b.files.is_none())
}

impl Txn {
    /// Retries `op` until memory answers or names the files to read on in, loading what the
    /// leader does not know yet.
    pub(crate) async fn ask<T>(
        &self,
        waits: Waits,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<Memory<T>>, TxnError>,
    ) -> Result<Memory<T>, StoreError> {
        loop {
            match self.wait(waits, &mut op).await? {
                Memory::Below(Base {
                    bucket,
                    files: None,
                    ..
                }) => match self.store.load(bucket).await {
                    Err(StoreError::NotServing) if self.store.resumes().await => {}
                    r => r?,
                },
                answer => return Ok(answer),
            }
        }
    }

    /// Notes where a scan at `view` found no row, for later ones to go around.
    pub(crate) fn note_gone(&self, view: View, gone: Vec<Passed>) {
        if !gone.is_empty() {
            // A store that can't is one the scan finds out about next.
            let _ = self.now(|e, id| {
                gone.into_iter().for_each(|g| e.note_gone(id, view, g));
                Ok(())
            });
        }
    }

    /// What the files say of `key`.
    pub(crate) async fn below(&self, base: &Base, key: &[u8]) -> Result<Option<Found>, StoreError> {
        let files = base.files.as_ref().expect("asked until they are known");
        let bucket = self.store.files().of(base.bucket);
        let got = bucket.get(files, key, base.ts).await;
        got.map_err(|e| StoreError::from(&e))
    }

    /// The next rows of a scan whose range has files; `noted` for SSI to know of them.
    pub(crate) async fn fill_merged(
        &self,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        noted: bool,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        let from = chunk.after().map(<[u8]>::to_vec);
        let from = from.as_deref().map_or(start, Bound::Excluded);
        // Out of the chunk while it runs: a scan given up halfway goes on after the last chunk.
        let m = chunk.merge.take();
        let mut m = m.unwrap_or_else(|| Box::new(Merge::new(range(from, end), view, chunk.whole)));
        let full = self.fill_from(&mut m, view, chunk).await?;
        if noted {
            let end = match full {
                true => Bound::Included(chunk.row(chunk.len() - 1).0),
                false => end,
            };
            let untracked = |e: &Engine, id| e.is_untracked(id).then_some(());
            if self.beside(untracked).is_none() {
                let note = || self.now(|e, id| e.note_scan(id, view, from, end));
                self.store.once_it_serves(note).await?;
            }
        }
        chunk.merge = Some(m);
        chunk.finish(full);
        Ok(())
    }

    /// Whether `chunk` is full, rather than the scan over.
    async fn fill_from(
        &self,
        m: &mut Merge,
        view: View,
        chunk: &mut Chunk,
    ) -> Result<bool, StoreError> {
        let mut fills = 0;
        loop {
            if !m.taken {
                if m.scan.rest().is_none() {
                    return Ok(false);
                }
                m.scan.set_chunk_rows(chunk.most());
                if self.beside(|e, id| m.take_shared(e, id, view)).is_none() {
                    self.ask(Waits::Commit, |e, id| m.take(e, id, view)).await?;
                }
            }
            loop {
                let step = m.scan.advance();
                if let Some(gone) = m.scan.take_gone() {
                    self.note_gone(view, vec![gone]);
                }
                let r = match step {
                    Ok(At::Row) => {
                        let mut more = match m.scan.lent() {
                            Some((k, page, at)) => chunk.push_from(Key::whole(k), page, at),
                            None => {
                                let (k, v) = m.scan.row();
                                chunk.push(k, v)
                            }
                        };
                        if more {
                            let run = m.scan.run(|k, page, at| {
                                more = chunk.push_from(k, page, at);
                                more
                            });
                            run.map_err(|e| StoreError::from(&FoldError::Sst(e)))?;
                        }
                        if more {
                            continue;
                        }
                        return Ok(true);
                    }
                    Ok(At::Fill) => {
                        // Rows that are gone may go on for long, and what is in memory is read without a wait:
                        // whoever is to stop this looks at it between two polls.
                        fills += 1;
                        if fills > FILLS + chunk.len() {
                            give_way().await;
                        }
                        m.scan.fill().await
                    }
                    Ok(At::End) => {
                        m.taken = false;
                        break;
                    }
                    Err(e) => Err(e),
                };
                let Err(e) = r else {
                    continue;
                };
                let files = m.files.clone().filter(|_| is_gone(&e));
                let failed = StoreError::from(&FoldError::Sst(e));
                let files = files.ok_or(failed)?;
                // The leader may show newer files by now: only if not is it for others to say.
                m.scan.retake();
                self.ask(Waits::Commit, |e, id| m.take(e, id, view)).await?;
                if !m.files.as_ref().is_some_and(|f| Arc::ptr_eq(f, &files)) {
                    break;
                }
                let bucket = self.store.files().of(files.manifest().bucket);
                let new = bucket.replace(&files, m.scan.ts(), &mut m.replaced).await;
                new.map_err(|e| StoreError::from(&e))?;
                m.scan.retake();
                m.taken = false;
                break;
            }
        }
    }
}
