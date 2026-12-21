//! Decoded reads: the cache keeps a block in RAM in the form its reader decoded it (checked,
//! decrypted, decompressed), in managed pages, and on NVMe raw, so a warm read skips the
//! reader's checks, decryption and decompression, and plaintext never touches the heap or disk.

use std::sync::atomic::Ordering;

use bytes::Bytes;
use pscale_blob::{BlobError, Priority};

use super::{Admit, Cache, Verifier, lock};
use crate::pages::{PageSink, Ticket};
use crate::{BlockKey, CacheClass};

/// Where the raw bytes of a decoded block came from, which says where they go next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// The NVMe tier: dropped from it if the decoder refuses them.
    Nvme,
    /// A GET: admitted to NVMe once decoded.
    Fetched,
    /// The caller, who held them already: kept decoded in RAM only.
    Seeded,
}

impl Cache {
    /// The block for `key`, of database `db`, in the form `decode` makes of it: a RAM hit on
    /// the decoded entry, or the raw block (NVMe or one shared GET) decoded once into managed
    /// pages and kept in RAM decoded. The raw form goes to NVMe only, so RAM never holds both.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn read_decoded<D>(
        &self,
        db: u64,
        key: BlockKey,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + ?Sized,
    {
        let dkey = key.decoded();
        let dhash = dkey.hash64();
        if let Some(b) = self.0.ram.get(&dkey, dhash) {
            self.0.counters.ram_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(b);
        }
        let ticket = self.0.pages.begin(db);
        let hash = key.hash64();
        let (raw, source) = match self.nvme_get(&key, hash) {
            Some(raw) => {
                self.0.counters.nvme_hits.fetch_add(1, Ordering::Relaxed);
                (raw, Source::Nvme)
            }
            None => {
                let raw = self
                    .read_as(key.clone(), class, priority, verify, Admit::Nothing)
                    .await?;
                (raw, Source::Fetched)
            }
        };
        self.decode_and_admit(&key, raw, source, class, &ticket, decode)
    }

    /// Decode `raw`, the bytes of `key`, into managed pages and keep it in RAM, unless the
    /// database was revoked since `ticket` began: then the pages are zeroed and the read is
    /// `Revoked`. Only bytes the decoder accepts are kept: a fetched block goes to NVMe after
    /// decoding, and an NVMe entry the decoder refuses is dropped, so the next read fetches it
    /// again rather than failing on the same bytes for ever.
    pub(super) fn decode_and_admit<D>(
        &self,
        key: &BlockKey,
        raw: Bytes,
        source: Source,
        class: CacheClass,
        ticket: &Ticket,
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + ?Sized,
    {
        let hash = key.hash64();
        let mut sink = PageSink::new(&self.0.pages, ticket).at(key.offset);
        if let Err(e) = decode(raw.clone(), &mut sink) {
            // Only the decoder's own verdict condemns the bytes: running out of pages or a
            // revocation says nothing about them.
            let about_the_bytes = !matches!(
                e,
                BlobError::PagesExhausted | BlobError::Refused(_) | BlobError::Revoked
            );
            if about_the_bytes {
                self.0.counters.refused.fetch_add(1, Ordering::Relaxed);
            }
            if source == Source::Nvme
                && about_the_bytes
                && let Some(n) = &self.0.nvme
            {
                lock(n).reject(hash);
            }
            return Err(e);
        }
        let out = sink.finish()?;
        let dkey = key.decoded();
        let dhash = dkey.hash64();
        let pages = &self.0.pages;
        if !self
            .0
            .ram
            .insert_owned(dkey, dhash, out.clone(), class, ticket.db(), || {
                pages.valid(ticket)
            })
        {
            self.0.counters.revoked.fetch_add(1, Ordering::Relaxed);
            return Err(BlobError::Revoked);
        }
        if source == Source::Fetched {
            self.admit(key, hash, &raw, class, Admit::NvmeOnly);
        }
        Ok(out)
    }
}
