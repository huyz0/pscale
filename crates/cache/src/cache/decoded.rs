//! Decoded reads: the cache keeps a block in RAM in the form its reader decoded it (checked,
//! decompressed) and on NVMe raw, so a warm read skips the reader's checks and decompression.

use std::sync::atomic::Ordering;

use bytes::Bytes;
use pscale_blob::{BlobError, Priority};

use super::{Admit, Cache, Verifier, lock};
use crate::{BlockKey, CacheClass};

impl Cache {
    /// The block for `key` in the form `decode` makes of it: a RAM hit on the decoded entry,
    /// or the raw block (NVMe or one shared GET) decoded once and kept in RAM decoded. The raw
    /// form goes to NVMe only, so RAM never holds both.
    pub(super) async fn read_decoded<D>(
        &self,
        key: BlockKey,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes) -> Result<Bytes, BlobError> + ?Sized,
    {
        let dkey = key.decoded();
        let dhash = dkey.hash64();
        if let Some(b) = self.0.ram.get(&dkey, dhash) {
            self.0.counters.ram_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(b);
        }
        let hash = key.hash64();
        let (raw, fetched) = match self.nvme_get(&key, hash) {
            Some(raw) => {
                self.0.counters.nvme_hits.fetch_add(1, Ordering::Relaxed);
                (raw, false)
            }
            None => {
                let raw = self
                    .read_as(key.clone(), class, priority, verify, Admit::Nothing)
                    .await?;
                (raw, true)
            }
        };
        let out = self.decode_and_admit(&key, hash, raw, fetched, class, decode)?;
        self.0.ram.insert(dkey, dhash, out.clone(), class);
        Ok(out)
    }

    /// Decode `raw`, the bytes of `key`. Only bytes the decoder accepts are kept: a fetched
    /// block goes to NVMe after decoding, and an NVMe entry the decoder refuses is dropped, so
    /// the next read fetches it again rather than failing on the same bytes for ever.
    pub(super) fn decode_and_admit<D>(
        &self,
        key: &BlockKey,
        hash: u64,
        raw: Bytes,
        fetched: bool,
        class: CacheClass,
        decode: &D,
    ) -> Result<Bytes, BlobError>
    where
        D: Fn(Bytes) -> Result<Bytes, BlobError> + ?Sized,
    {
        match decode(raw.clone()) {
            Ok(out) => {
                if fetched {
                    self.admit(key, hash, &raw, class, Admit::NvmeOnly);
                }
                Ok(out)
            }
            Err(e) => {
                self.0.counters.refused.fetch_add(1, Ordering::Relaxed);
                if !fetched && let Some(n) = &self.0.nvme {
                    lock(n).reject(hash);
                }
                Err(e)
            }
        }
    }
}
