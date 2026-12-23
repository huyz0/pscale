//! Reads of the NVMe tier, and those that leave nothing in RAM.

use std::ops::Range;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use pscale_blob::BlobError;

use super::{Admit, Cache, CachedObject, lock};
use crate::BlockKey;
use crate::nvme::{Found, Nvme};

impl Cache {
    pub(super) fn nvme_get(&self, key: &BlockKey, hash: u64) -> Option<Bytes> {
        let mut buf = Vec::new();
        let body = self.nvme_read(key, hash, &mut buf)?;
        Some(Bytes::from(buf).slice(body))
    }

    /// The block from NVMe in `buf`, at the range given.
    fn nvme_read(&self, key: &BlockKey, hash: u64, buf: &mut Vec<u8>) -> Option<Range<usize>> {
        let nvme = self.0.nvme.as_ref()?;
        let found = lock(nvme).lookup(hash, key)?;
        match found {
            Found::Buffered(body) => {
                *buf = body.into();
                Some(0..buf.len())
            }
            Found::Device {
                at,
                len,
                region,
                off,
            } => {
                let dev = lock(nvme).device();
                let out = Nvme::read(&*dev, at, len, key, buf);
                if out.is_none() {
                    lock(nvme).corrupt(hash, region, off);
                }
                out
            }
        }
    }
}

impl CachedObject {
    /// `len` bytes from `offset` if they are on NVMe, read into `buf`: a caller that goes through
    /// many large ranges uses the same memory for each.
    pub fn find_past_ram<'b>(
        &self,
        offset: u64,
        len: u32,
        buf: &'b mut Vec<u8>,
    ) -> Option<&'b [u8]> {
        let key = BlockKey::new(self.key.clone(), offset, len);
        let found = self.cache.nvme_read(&key, key.hash64(), buf)?;
        let hits = &self.cache.0.counters.nvme_hits;
        hits.fetch_add(1, Ordering::Relaxed);
        Some(&buf[found])
    }

    /// `len` bytes from `offset`, for a caller that keeps what it makes of them itself: found on
    /// NVMe or fetched, admitted there once the verifier has seen them, and never kept in RAM.
    pub async fn read_past_ram(&self, offset: u64, len: u32) -> Result<Bytes, BlobError> {
        let key = BlockKey::new(self.key.clone(), offset, len);
        let (class, priority) = (self.class, self.priority);
        let verify = self.verify.clone();
        self.cache
            .read_as(key, class, priority, verify, Admit::NvmeOnly)
            .await
    }
}

#[cfg(test)]
mod tests {
    use pscale_blob::block_on;

    use crate::CacheClass;
    use crate::cache::tests::{BLOCK, expect, obj, rig};

    #[test]
    fn a_range_past_ram_is_kept_on_nvme_only() {
        let r = rig();
        let o = r.cache.object(obj(), Some(1 << 20), CacheClass::Data);
        let at = 3 * u64::from(BLOCK);
        let mut buf = vec![7; 10_000];
        assert!(o.find_past_ram(at, BLOCK, &mut buf).is_none());
        let read = block_on(&r.time, o.read_past_ram(at, BLOCK)).unwrap();
        assert_eq!((&read[..], r.gets()), (&expect(3)[..], 1));

        // Found both while the device's write is pending and once it is done, in memory that
        // held something else.
        for block in 0..3 {
            let mut hits = r.cache.stats().nvme_hits;
            for _ in 0..2 {
                let found = o.find_past_ram(at, BLOCK, &mut buf);
                assert_eq!(found, Some(&expect(3)[..]));
                hits += 1;
                assert_eq!(r.cache.stats().nvme_hits, hits);
            }
            for i in 0..8 {
                let at = (10 + 8 * block + i) * u64::from(BLOCK);
                block_on(&r.time, o.read_past_ram(at, BLOCK)).unwrap();
            }
        }
        assert_eq!(r.gets(), 25);
        // Nothing of it was in RAM.
        let hits = r.cache.stats().nvme_hits;
        r.read(&o, 3);
        assert_eq!(
            (r.cache.stats().nvme_hits, r.cache.stats().ram_hits),
            (hits + 1, 0)
        );
    }
}
