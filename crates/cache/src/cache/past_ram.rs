//! Reads of the NVMe tier, and those that leave nothing in RAM.

use std::ops::Range;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use pscale_blob::BlobError;

use super::{Admit, Cache, CachedObject, MAX_COALESCED_SPAN, lock};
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

    /// Puts `bytes`, which are the object's from `offset`, on NVMe, where a read past RAM of that range
    /// finds them: for whoever wrote the object. The verifier is not asked.
    pub fn admit_past_ram(&self, offset: u64, bytes: &Bytes) {
        let Ok(len) = u32::try_from(bytes.len()) else {
            return;
        };
        let key = BlockKey::new(self.key.clone(), offset, len);
        let hash = key.hash64();
        self.cache
            .admit(&key, hash, bytes, self.class, Admit::NvmeOnly);
    }

    /// [`CachedObject::read_past_ram`] of each of `blocks`, given as `(offset, len)`, which follow
    /// one another. One GET fetches those that are not on NVMe, and what lies between them. Each
    /// has an error of its own, so that a damaged one leaves the others be.
    pub async fn read_blocks_past_ram(
        &self,
        blocks: &[(u64, u32)],
    ) -> Vec<Result<Bytes, BlobError>> {
        let cache = &self.cache;
        let counters = &cache.0.counters;
        let key = |(offset, len)| BlockKey::new(self.key.clone(), offset, len);
        let find = |block: &(u64, u32)| {
            let key = key(*block);
            let found = cache.nvme_get(&key, key.hash64())?;
            counters.nvme_hits.fetch_add(1, Ordering::Relaxed);
            Some(Ok(found))
        };
        let mut out: Vec<_> = blocks.iter().map(find).collect();
        let first = out.iter().position(Option::is_none);
        let last = out.iter().rposition(Option::is_none);
        if let (Some(first), Some(last)) = (first, last) {
            let start = blocks[first].0;
            let whole = (blocks[last].0 + u64::from(blocks[last].1)).checked_sub(start);
            let whole = whole.and_then(|len| u32::try_from(len).ok());
            let whole = whole.filter(|len| *len <= MAX_COALESCED_SPAN);
            // Those that the GET brings once more are not kept beside it.
            let mut again = vec![false; blocks.len()];
            for i in first..=last {
                again[i] = out[i].take().is_some();
            }
            let raw = match whole {
                Some(len) => {
                    let (class, priority) = (self.class, self.priority);
                    let read =
                        cache.read_as(key((start, len)), class, priority, None, Admit::Nothing);
                    read.await
                }
                None => Err(BlobError::InvalidRange),
            };
            let take = |block: (u64, u32), again: bool| {
                let key = key(block);
                let raw = raw.clone()?;
                let from = block.0.checked_sub(start).map(|from| from as usize);
                let part = from.map(|from| from..from + block.1 as usize);
                let part = part.filter(|part| part.end <= raw.len());
                let bytes = raw.slice(part.ok_or(BlobError::RangeNotSatisfiable)?);
                if self.verify.as_ref().is_some_and(|v| !v(&bytes)) {
                    if let Some(found) = cache.nvme_get(&key, key.hash64()).filter(|_| again) {
                        return Ok(found);
                    }
                    counters.refused.fetch_add(1, Ordering::Relaxed);
                    let what = format!("{} at {} failed verification", self.key, block.0);
                    return Err(BlobError::Integrity(what));
                }
                if !again {
                    cache.admit(&key, key.hash64(), &bytes, self.class, Admit::NvmeOnly);
                }
                Ok(bytes)
            };
            for ((out, block), again) in out.iter_mut().zip(blocks).zip(again) {
                out.get_or_insert_with(|| take(*block, again));
            }
        }
        out.into_iter().flatten().collect()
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

    #[test]
    fn what_is_admitted_past_ram_needs_no_get() {
        let r = rig();
        let o = r.cache.object(obj(), Some(1 << 20), CacheClass::Data);
        let at = |i: u64| i * u64::from(BLOCK);
        for i in [3, 4] {
            o.admit_past_ram(at(i), &expect(i).into());
        }
        assert_eq!(r.cache.ram_bytes(), (0, 0));
        let blocks = [(at(3), BLOCK), (at(4), BLOCK)];
        let read = block_on(&r.time, o.read_blocks_past_ram(&blocks));
        let read: Vec<_> = read.into_iter().map(Result::unwrap).collect();
        assert_eq!(read, [expect(3), expect(4)]);
        let read = block_on(&r.time, o.read_past_ram(at(3), BLOCK)).unwrap();
        assert_eq!((&read[..], r.gets()), (&expect(3)[..], 0));
    }

    #[test]
    fn blocks_past_ram_share_a_get_and_no_error() {
        let r = rig();
        let o = r.cache.object(obj(), Some(1 << 20), CacheClass::Data);
        let block = |i: u64| (i * u64::from(BLOCK), BLOCK);
        let read = |o: &crate::CachedObject, of: &[(u64, u32)]| {
            let read = block_on(&r.time, o.read_blocks_past_ram(of));
            read.into_iter().map(Result::ok).collect::<Vec<_>>()
        };
        let right = |i| Some(bytes::Bytes::from(expect(i)));
        assert!(read(&o, &[]).is_empty());
        assert_eq!(read(&o, &[block(4)]), [right(4)]);
        assert_eq!(r.gets(), 1);
        // The one that is there lies between two that are not.
        let of = [2, 3, 4, 5].map(block);
        let hits = r.cache.stats().nvme_hits;
        assert_eq!(read(&o, &of), [2, 3, 4, 5].map(right));
        assert_eq!((r.gets(), r.cache.stats().nvme_hits), (2, hits + 1));
        assert_eq!(read(&o, &of), [2, 3, 4, 5].map(right));
        assert_eq!((r.gets(), r.cache.stats().nvme_hits), (2, hits + 5));
        assert_eq!(r.cache.ram_bytes(), (0, 0));

        // One that is refused is not kept; its neighbours are.
        let bad = expect(7);
        let choosy = o
            .clone()
            .with_verifier(std::sync::Arc::new(move |b: &[u8]| b != &bad[..]));
        let of = [6, 7, 8].map(block);
        assert_eq!(read(&choosy, &of), [right(6), None, right(8)]);
        assert_eq!(read(&choosy, &of), [right(6), None, right(8)]);
        assert_eq!(r.gets(), 4);
        // One that was right on NVMe is, whatever the store has now.
        assert_eq!(read(&o, &[block(21)]), [right(21)]);
        let bad = expect(21);
        let verify = std::sync::Arc::new(move |b: &[u8]| b != &bad[..]);
        let of = [20, 21, 22].map(block);
        let changed = o.clone().with_verifier(verify);
        assert_eq!(read(&changed, &of), [20, 21, 22].map(right));
        assert_eq!(r.gets(), 6);
        // What ends past the object, and more than one GET may fetch.
        let past = [((1 << 20) - 10, 20)];
        assert_eq!(read(&o, &past), [None]);
        let far = [block(0), (1 << 40, BLOCK)];
        assert_eq!(read(&o, &far), [None, None]);
        assert_eq!(read(&o, &[block(10), block(9)]), [None, None]);
    }
}
