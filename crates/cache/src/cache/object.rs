//! [`CachedObject`]: the handle a reader holds for one immutable object, with plain, decoded
//! and coalesced decoded reads.

use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use futures_util::future::join_all;
use pscale_blob::{BlobError, ByteRange, ObjectKey, Priority};

use super::decoded::Source;
use super::{Admit, Cache, Verifier};

use crate::key::decoded_hash;
use crate::{BlockKey, CacheClass, PageSink};

/// The most bytes one coalesced read fetches in one GET, gaps between blocks included: a scan
/// coalesces up to this, and a longer span is refused rather than buffered whole.
pub const MAX_COALESCED_SPAN: u32 = 8 << 20;

/// One immutable object, read through the cache.
#[derive(Clone)]
pub struct CachedObject {
    pub(super) cache: Cache,
    pub(super) key: ObjectKey,
    /// Its [`object_hash`](crate::key::object_hash).
    pub(super) hash: u64,
    pub(super) len: Arc<OnceLock<u64>>,
    pub(super) class: CacheClass,
    pub(super) priority: Priority,
    pub(super) verify: Option<Verifier>,
}

impl CachedObject {
    /// The same object, cached as `class`.
    pub fn with_class(mut self, class: CacheClass) -> Self {
        self.class = class;
        self
    }

    /// The same object, fetched at `priority`.
    pub fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    /// The same object, with each fetched range checked by `verify` before it is admitted.
    /// It runs on misses (and on a fetch this reader joins), not on hits: a block admitted by a
    /// reader without a verifier is served unchecked. Every reader of an object therefore uses
    /// the same verifier, or the format re-checks its own CRC on every read.
    pub fn with_verifier(mut self, verify: Verifier) -> Self {
        self.verify = Some(verify);
        self
    }

    /// The object's key.
    pub fn key(&self) -> &ObjectKey {
        &self.key
    }

    /// The object's length, once known.
    pub fn object_len(&self) -> Option<u64> {
        self.len.get().copied()
    }

    /// `len` bytes from `offset` (fewer at the object's end).
    pub async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, BlobError> {
        let key = BlockKey::new(self.key.clone(), offset, len);
        self.cache
            .read(key, self.class, self.priority, self.verify.clone())
            .await
    }

    /// The last `len` bytes. With the length known this is a ranged read, cached like any
    /// other; otherwise one suffix GET learns the length and caches the bytes at their offset.
    pub async fn read_suffix(&self, len: u32) -> Result<Bytes, BlobError> {
        if let Some(size) = self.object_len() {
            let start = size.saturating_sub(u64::from(len));
            return self.read_range(start, (size - start) as u32).await;
        }
        let got = self
            .cache
            .0
            .blob
            .get(&self.key, ByteRange::suffix(len)?, self.priority)
            .await?;
        let _ = self.len.set(got.object_len);
        let key = BlockKey::new(self.key.clone(), got.offset, got.bytes.len() as u32);
        if self.verify.as_ref().is_some_and(|v| !v(&got.bytes)) {
            self.cache
                .0
                .counters
                .refused
                .fetch_add(1, Ordering::Relaxed);
            return Err(BlobError::Integrity(format!(
                "suffix of {} failed verification",
                self.key
            )));
        }
        if !got.bytes.is_empty() {
            self.cache
                .admit(&key, key.hash64(), &got.bytes, self.class, Admit::Raw);
        }
        Ok(got.bytes)
    }

    /// `len` bytes from `offset`, as `decode` makes them: decoded once on a miss (after the
    /// verifier, if any) and kept decoded in RAM, so a hit skips checking and decompressing.
    /// NVMe keeps the raw bytes. `decode` checks what it decodes; its error is the read's.
    pub async fn read_decoded<D>(
        &self,
        db: u64,
        offset: u64,
        len: u32,
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + ?Sized,
    {
        if let Some(b) = self.decoded_hit(offset, len) {
            return Ok(b);
        }
        let key = BlockKey::new(self.key.clone(), offset, len);
        self.cache
            .read_decoded(
                db,
                key,
                self.class,
                self.priority,
                self.verify.clone(),
                decode,
            )
            .await
    }

    /// Several blocks of one coalesced range, each decoded and cached as its own entry under
    /// its own offset. Blocks in RAM (decoded) or on NVMe (raw) cost nothing; the rest are
    /// fetched by one GET spanning the first missing block to the last, which may include
    /// bytes between them, at most [`MAX_COALESCED_SPAN`]. `blocks` are `(offset, len)` in
    /// ascending, non-overlapping order. A block the decoder refuses fails the read and is not
    /// kept; the blocks before it in the same call stay cached.
    pub async fn read_blocks_decoded<D>(
        &self,
        db: u64,
        blocks: &[(u64, u32)],
        decode: &D,
    ) -> Result<Vec<Bytes>, BlobError>
    where
        D: Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + ?Sized,
    {
        let cache = &self.cache;
        let c = &cache.0.counters;
        let mut out: Vec<Option<Bytes>> = Vec::with_capacity(blocks.len());
        let mut missing = Vec::new();
        let ticket = cache.0.pages.begin(db);
        for (i, (offset, len)) in blocks.iter().enumerate() {
            if i > 0 && *offset < blocks[i - 1].0 + u64::from(blocks[i - 1].1) {
                return Err(BlobError::InvalidRange);
            }
            let key = BlockKey::new(self.key.clone(), *offset, *len);
            let dkey = key.decoded();
            let dhash = dkey.hash64();
            if let Some(b) = cache.0.ram.get(&dkey, dhash) {
                c.ram_hits.fetch_add(1, Ordering::Relaxed);
                out.push(Some(b));
            } else if let Some(raw) = cache.nvme_get(&key, key.hash64()) {
                c.nvme_hits.fetch_add(1, Ordering::Relaxed);
                let dec =
                    cache.decode_and_admit(&key, raw, Source::Nvme, self.class, &ticket, decode)?;
                out.push(Some(dec));
            } else {
                missing.push(i);
                out.push(None);
            }
        }
        if let (Some(&first), Some(&last)) = (missing.first(), missing.last()) {
            let start = blocks[first].0;
            let end = blocks[last].0 + u64::from(blocks[last].1);
            let span_len = u32::try_from(end - start)
                .ok()
                .filter(|l| *l <= MAX_COALESCED_SPAN)
                .ok_or(BlobError::InvalidRange)?;
            let span = BlockKey::new(self.key.clone(), start, span_len);
            let raw = cache
                .read_as(span, self.class, self.priority, None, Admit::Nothing)
                .await?;
            // The object ends before a block: 416, as a single read would report, and nothing
            // of this call admitted.
            if missing
                .iter()
                .any(|&i| (blocks[i].0 - start) as usize >= raw.len())
            {
                return Err(BlobError::RangeNotSatisfiable);
            }
            for i in missing {
                let (offset, len) = blocks[i];
                let from = (offset - start) as usize;
                let to = (from + len as usize).min(raw.len());
                let bytes = raw.slice(from..to);
                if self.verify.as_ref().is_some_and(|v| !v(&bytes)) {
                    c.refused.fetch_add(1, Ordering::Relaxed);
                    return Err(BlobError::Integrity(format!(
                        "{} at {offset} failed verification",
                        self.key
                    )));
                }
                let key = BlockKey::new(self.key.clone(), offset, len);
                let dec = cache.decode_and_admit(
                    &key,
                    bytes,
                    Source::Fetched,
                    self.class,
                    &ticket,
                    decode,
                )?;
                out[i] = Some(dec);
            }
        }
        Ok(out.into_iter().flatten().collect())
    }

    /// The decoded entry for `len` bytes at `offset`, decoding `sealed` (bytes the caller
    /// already holds, such as a section the manifest carries) into managed pages and keeping it
    /// as that entry only on a miss, as a decoded read would. A hit copies and decodes nothing.
    /// Nothing is fetched and nothing goes to NVMe.
    pub fn seed_decoded<D>(
        &self,
        db: u64,
        offset: u64,
        len: u32,
        sealed: &[u8],
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + ?Sized,
    {
        if let Some(b) = self.decoded_hit(offset, len) {
            return Ok(b);
        }
        let key = BlockKey::new(self.key.clone(), offset, len);
        let ticket = self.cache.0.pages.begin(db);
        let sealed = Bytes::copy_from_slice(sealed);
        self.cache
            .decode_and_admit(&key, sealed, Source::Seeded, self.class, &ticket, decode)
    }

    /// The decoded entry for `len` bytes at `offset`, if RAM holds it: one key, one lookup.
    fn decoded_hit(&self, offset: u64, len: u32) -> Option<Bytes> {
        let hash = decoded_hash(self.hash, offset, len);
        let b = self.cache.0.ram.get_decoded(&self.key, offset, len, hash)?;
        self.cache
            .0
            .counters
            .ram_hits
            .fetch_add(1, Ordering::Relaxed);
        Some(b)
    }

    /// Several ranges at once: each a cached read, the misses fetched in parallel.
    pub async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, BlobError> {
        join_all(ranges.iter().map(|(o, l)| self.read_range(*o, *l)))
            .await
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests;
