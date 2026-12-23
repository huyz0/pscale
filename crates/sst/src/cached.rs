//! [`Sections`] over `pscale-cache` (decision OQ-48, BYOK): every section is decoded once per miss
//! straight into the cache's managed pages (locked, never swapped or dumped, zeroed when freed),
//! and a hit is the decoded page itself. The decode hook opens the sealed bytes in the sink's
//! managed scratch and writes the page there, with zstd's decoding context in a managed
//! workspace the cache keeps from one miss to the next (decision OQ-54), so no plaintext
//! reaches the heap and the context is set up once. `Cache::revoke(db)`
//! drops a database's pages; its key's revocation makes the next miss fail as
//! [`Error::Revoked`].

use crate::error::{Error, Result};
use crate::index::Handle;
use crate::scan::{Action, DEFAULT_GAP, coalesce};
use crate::source::{Bufs, Decode, Out, Sections};
use bytes::{Buf, Bytes};
use futures_util::future::try_join_all;
use pscale_blob::BlobError;
use pscale_cache::{CachedObject, PageSink};
use std::ops::Range;
use std::sync::Mutex;

/// An [`Out`] over a cache decode's [`PageSink`].
struct SinkOut<'s, 'p>(&'s mut PageSink<'p>);

fn blob(e: BlobError) -> Error {
    Error::Read(Box::new(e))
}

impl Out for SinkOut<'_, '_> {
    fn scratch(&mut self, len: usize) -> Result<&mut [u8]> {
        self.0.scratch(len).map_err(blob)
    }

    /// A zstd section's decoder is one the cache keeps between misses, in a managed workspace,
    /// so its context is set up once rather than on every miss.
    fn page(&mut self, len: usize, work: usize) -> Result<Bufs<'_>> {
        if work == 0 {
            let (page, scratch, work) = self.0.alloc_with_work(len, 0).map_err(blob)?;
            return Ok(Bufs {
                page,
                scratch,
                work,
                zstd: None,
            });
        }
        let (page, scratch, d) = crate::static_zstd::kept_page(self.0, len)?;
        Ok(Bufs {
            page,
            scratch,
            work: &mut [],
            zstd: Some(d),
        })
    }
}

/// One read's decode hook in the cache's terms. The cache sees an integrity failure as such (so
/// it drops a bad NVMe entry), while the reader's own error is kept in `failed` and reported as
/// it was, not as the cache's rewording.
struct Hook<'a> {
    decode: &'a Decode<'a>,
    failed: Mutex<Option<Error>>,
}

impl<'a> Hook<'a> {
    fn new(decode: &'a Decode<'a>) -> Self {
        Hook {
            decode,
            failed: Mutex::new(None),
        }
    }

    fn run(&self, raw: Bytes, sink: &mut PageSink<'_>) -> std::result::Result<(), BlobError> {
        let h = Handle {
            offset: sink.offset(),
            len: u32::try_from(raw.len()).map_err(|_| BlobError::InvalidRange)?,
        };
        let e = match (self.decode)(h, &raw, &mut SinkOut(sink)) {
            Ok(()) => return Ok(()),
            Err(Error::Read(e)) => match e.downcast::<BlobError>() {
                // The sink's own refusal (no pages left, revoked): the cache's to report.
                Ok(b) => return Err(*b),
                Err(e) => Error::Read(e),
            },
            Err(e) => e,
        };
        let to_cache = match e {
            Error::Revoked(_) => BlobError::Revoked,
            // A bug of ours, not a verdict on the bytes: refused, so they are not condemned.
            Error::Internal(_) => BlobError::Refused(e.to_string()),
            ref e => BlobError::Integrity(e.to_string()),
        };
        // The first failure is the one reported; later runs of the same call only repeat it.
        self.failed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert(e);
        Err(to_cache)
    }

    /// The read's result in the reader's terms: the reader's own error when the cache's is the
    /// one this hook reported, else the cache's.
    fn finish<T>(self, db: u64, r: std::result::Result<T, BlobError>) -> Result<T> {
        r.map_err(|e| {
            let kept = self.failed.into_inner().unwrap_or_else(|p| p.into_inner());
            match (e, kept) {
                (BlobError::Integrity(_) | BlobError::Revoked, Some(mine)) => mine,
                (BlobError::Refused(_), Some(mine @ Error::Internal(_))) => mine,
                (BlobError::Revoked, None) => Error::Revoked(db),
                (e, _) => blob(e),
            }
        })
    }
}

impl Sections for CachedObject {
    type Page = Bytes;

    async fn read_suffix(&self, len: u32) -> Result<Bytes> {
        CachedObject::read_suffix(self, len).await.map_err(blob)
    }

    /// One round: the handles coalesce as [`crate::Uncached`] coalesces them, those at hand too, so
    /// that they split no run, and each run is one `read_blocks_decoded` (one GET) of what is not at
    /// hand, all runs at once.
    async fn pages(&self, db: u64, handles: &[Handle], decode: &Decode<'_>) -> Result<Vec<Bytes>> {
        let mut pages = Vec::with_capacity(handles.len());
        let mut missing: Vec<(usize, Handle)> = Vec::new();
        for (i, &h) in handles.iter().enumerate() {
            let hit = self.hit(h);
            if hit.is_none() {
                missing.push((i, h));
            }
            pages.push(hit.unwrap_or_default());
        }
        if missing.is_empty() {
            return Ok(pages);
        }
        let mut wanted: Vec<(u64, u32)> = missing.iter().map(|(_, h)| (h.offset, h.len)).collect();
        wanted.sort_unstable();
        let mut sorted: Vec<(u64, u32, Action)> = handles
            .iter()
            .map(|h| (h.offset, h.len, Action::Read))
            .collect();
        sorted.sort_unstable_by_key(|b| (b.0, b.1));
        sorted.dedup_by_key(|b| (b.0, b.1));
        let runs = coalesce(&sorted, DEFAULT_GAP);
        let hook = Hook::new(decode);
        let run = |raw: Bytes, sink: &mut PageSink<'_>| hook.run(raw, sink);
        let blocks: Vec<Vec<(u64, u32)>> = runs
            .iter()
            .map(|r| {
                r.blocks
                    .iter()
                    .map(|&(off, len, _)| (r.offset + u64::from(off), len))
                    .filter(|b| wanted.binary_search(b).is_ok())
                    .collect()
            })
            .filter(|b: &Vec<_>| !b.is_empty())
            .collect();
        let got = try_join_all(blocks.iter().map(|b| self.read_blocks_decoded(db, b, &run))).await;
        let got: Vec<Bytes> = hook.finish(db, got)?.into_iter().flatten().collect();
        let flat: Vec<(u64, u32)> = blocks.into_iter().flatten().collect();
        for (i, h) in missing {
            let at = flat.binary_search(&(h.offset, h.len));
            pages[i] = got[at.map_err(|_| Error::Corrupt("no page"))?].clone();
        }
        Ok(pages)
    }

    async fn page(&self, db: u64, h: Handle, decode: &Decode<'_>) -> Result<Bytes> {
        let hook = Hook::new(decode);
        let run = |raw: Bytes, sink: &mut PageSink<'_>| hook.run(raw, sink);
        let got = self.read_decoded(db, h.offset, h.len, &run).await;
        hook.finish(db, got)
    }

    #[inline]
    fn hit(&self, h: Handle) -> Option<Bytes> {
        self.decoded_hit(h.offset, h.len)
    }

    /// The page itself, cut down: no copy, and no second count of its readers.
    #[inline]
    fn part(mut page: Bytes, at: Range<usize>) -> Bytes {
        page.truncate(at.end);
        page.advance(at.start);
        page
    }

    fn seeded(&self, db: u64, h: Handle, sealed: &[u8], decode: &Decode<'_>) -> Result<Bytes> {
        let hook = Hook::new(decode);
        let run = |raw: Bytes, sink: &mut PageSink<'_>| hook.run(raw, sink);
        let got = self.seed_decoded(db, h.offset, h.len, sealed, &run);
        hook.finish(db, got)
    }
}
