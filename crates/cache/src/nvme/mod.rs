//! The NVMe tier: a log of fixed-size regions on a [`BlockDevice`].
//!
//! Entries are appended to the open region through a write buffer flushed in large writes. A
//! full region is sealed with an index of its entries and a trailer, so reopening the device
//! reads only trailers and indexes. The oldest sealed region is reclaimed whole when a new one
//! is needed. Every read checks the entry's CRCs and key; a mismatch is a miss. A failed write
//! stops admission for good: the tier keeps serving what it holds.

mod format;

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use hashbrown::HashTable;

use crate::{BlockDevice, BlockKey, CacheClass};
use format::{IndexItem, TRAILER, Trailer};

/// Layout of the NVMe tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NvmeSettings {
    /// Bytes per region; the device holds `size / region_bytes` regions, at least two.
    pub region_bytes: u64,
    /// Buffered bytes that trigger a write to the device.
    pub flush_bytes: usize,
}

impl Default for NvmeSettings {
    fn default() -> Self {
        Self {
            region_bytes: 64 << 20,
            flush_bytes: 1 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loc {
    hash: u64,
    region: u32,
    off: u32,
    len: u32,
}

struct Open {
    id: u32,
    seq: u64,
    end: usize,
    flushed: usize,
    buf: Vec<u8>,
    items: Vec<IndexItem>,
}

/// Counters of the NVMe tier.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NvmeStats {
    /// Entries admitted.
    pub admitted: u64,
    /// Entries refused because they do not fit a region.
    pub too_large: u64,
    /// Reads that failed verification and were dropped.
    pub corrupt: u64,
    /// Regions reclaimed to make room.
    pub reclaimed: u64,
    /// Device writes that failed; the first one stops admission.
    pub write_errors: u64,
    /// Sealed regions found when the device was opened.
    pub recovered_regions: u64,
}

/// Where a lookup found an entry.
pub(crate) enum Found {
    /// Still in the write buffer: the verified body, copied out once.
    Buffered(Bytes),
    /// On the device: read `len` bytes at `at`, then verify.
    Device {
        at: u64,
        len: u32,
        region: u32,
        off: u32,
    },
}

/// The NVMe tier's state; the cache keeps it behind a lock and reads the device outside it.
pub(crate) struct Nvme {
    dev: Arc<dyn BlockDevice>,
    region_bytes: u64,
    flush_bytes: usize,
    sealed: VecDeque<(u32, Vec<IndexItem>)>,
    free: Vec<u32>,
    table: HashTable<Loc>,
    open: Option<Open>,
    next_seq: u64,
    disabled: bool,
    pub(crate) stats: NvmeStats,
}

impl Nvme {
    /// Open the tier on `dev`, recovering every sealed region.
    pub(crate) fn open(dev: Arc<dyn BlockDevice>, settings: &NvmeSettings) -> Self {
        let region_bytes = settings.region_bytes.max(4096);
        let regions = u32::try_from(dev.size() / region_bytes).unwrap_or(u32::MAX);
        let mut found = Vec::new();
        let mut free = Vec::new();
        for id in 0..regions {
            match Self::recover(&*dev, region_bytes, id) {
                Some((t, items)) => found.push((t.seq, id, items)),
                None => free.push(id),
            }
        }
        found.sort_by_key(|(seq, _, _)| *seq);
        free.reverse();
        let mut nvme = Self {
            dev,
            region_bytes,
            flush_bytes: settings.flush_bytes,
            sealed: VecDeque::new(),
            free,
            table: HashTable::new(),
            open: None,
            next_seq: found.last().map_or(1, |(seq, _, _)| seq + 1),
            disabled: regions < 2,
            stats: NvmeStats {
                recovered_regions: found.len() as u64,
                ..NvmeStats::default()
            },
        };
        for (_, id, items) in found {
            for i in &items {
                nvme.index(Loc {
                    hash: i.hash,
                    region: id,
                    off: i.off,
                    len: i.len,
                });
            }
            nvme.sealed.push_back((id, items));
        }
        nvme
    }

    fn recover(
        dev: &dyn BlockDevice,
        region_bytes: u64,
        id: u32,
    ) -> Option<(Trailer, Vec<IndexItem>)> {
        let base = u64::from(id) * region_bytes;
        let mut tb = [0u8; TRAILER];
        dev.read_at(&mut tb, base + region_bytes - TRAILER as u64)
            .ok()?;
        let t = format::decode_trailer(&tb)?;
        let index_len = t.count as usize * format::INDEX_ITEM;
        if t.entries_end as u64 + index_len as u64 + TRAILER as u64 > region_bytes {
            return None;
        }
        let mut index = vec![0u8; index_len];
        dev.read_at(&mut index, base + u64::from(t.entries_end))
            .ok()?;
        format::trailer_crc_ok(&tb, &index).then(|| (t, format::decode_index(&index)))
    }

    fn index(&mut self, loc: Loc) {
        match self.table.find_entry(loc.hash, |l| l.hash == loc.hash) {
            Ok(mut e) => *e.get_mut() = loc,
            Err(_) => {
                self.table.insert_unique(loc.hash, loc, |l| l.hash);
            }
        }
    }

    fn unindex(&mut self, hash: u64, region: u32, off: u32) {
        if let Ok(e) = self.table.find_entry(hash, |l| {
            l.hash == hash && l.region == region && l.off == off
        }) {
            e.remove();
        }
    }

    pub(crate) fn contains(&self, hash: u64) -> bool {
        self.table.find(hash, |l| l.hash == hash).is_some()
    }

    /// Where the entry for `key` (whose hash is `hash`) lives. A buffered entry is verified
    /// and its body copied here, under the caller's lock; one that fails is not found.
    pub(crate) fn lookup(&self, hash: u64, key: &BlockKey) -> Option<Found> {
        let loc = *self.table.find(hash, |l| l.hash == hash)?;
        if let Some(open) = &self.open
            && open.id == loc.region
            && loc.off as usize >= open.flushed
        {
            let start = loc.off as usize - open.flushed;
            let entry = &open.buf[start..start + loc.len as usize];
            return format::decode_entry(entry, key)
                .map(|body| Found::Buffered(Bytes::copy_from_slice(body)));
        }
        let at = u64::from(loc.region) * self.region_bytes + u64::from(loc.off);
        Some(Found::Device {
            at,
            len: loc.len,
            region: loc.region,
            off: loc.off,
        })
    }

    /// Read an entry into `buf`, outside the lock, and verify it: its body is at the range given.
    pub(crate) fn read(
        dev: &dyn BlockDevice,
        at: u64,
        len: u32,
        key: &BlockKey,
        buf: &mut Vec<u8>,
    ) -> Option<Range<usize>> {
        buf.resize(len as usize, 0);
        dev.read_at(buf, at).ok()?;
        let body = format::decode_entry(buf, key)?;
        let start = body.as_ptr() as usize - buf.as_ptr() as usize;
        Some(start..start + body.len())
    }

    pub(crate) fn device(&self) -> Arc<dyn BlockDevice> {
        self.dev.clone()
    }

    /// Drop an entry that failed verification, unless it has been replaced since.
    pub(crate) fn corrupt(&mut self, hash: u64, region: u32, off: u32) {
        self.stats.corrupt += 1;
        self.unindex(hash, region, off);
    }

    /// Drop the entry for `hash` because its bytes failed a reader's own check: the next read
    /// fetches it again. Only the in-memory index forgets it: a sealed region's on-disk index
    /// still lists it, so after a restart it is refused once more and fetched again, one GET.
    pub(crate) fn reject(&mut self, hash: u64) {
        if let Ok(e) = self.table.find_entry(hash, |l| l.hash == hash) {
            self.stats.corrupt += 1;
            e.remove();
        }
    }

    /// Append an entry; does nothing when admission has stopped or the entry is present.
    pub(crate) fn insert(&mut self, key: &BlockKey, hash: u64, class: CacheClass, body: &[u8]) {
        // The entry format has no decoded flag: NVMe holds raw ranges only.
        debug_assert!(!key.decoded, "a decoded entry reached NVMe");
        if self.disabled || self.contains(hash) {
            return;
        }
        let len = format::entry_len(key, body.len());
        if (len + format::INDEX_ITEM + TRAILER) as u64 > self.region_bytes {
            self.stats.too_large += 1;
            return;
        }
        let fits = |o: &Open| {
            (o.end + len + (o.items.len() + 1) * format::INDEX_ITEM + TRAILER) as u64
                <= self.region_bytes
        };
        if !self.open.as_ref().is_some_and(fits) {
            self.seal();
            if !self.start_region() {
                return;
            }
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let off = open.end as u32;
        format::encode_entry(&mut open.buf, key, class, body);
        open.end += len;
        open.items.push(IndexItem {
            hash,
            off,
            len: len as u32,
        });
        let (region, flush) = (open.id, open.buf.len() >= self.flush_bytes);
        self.index(Loc {
            hash,
            region,
            off,
            len: len as u32,
        });
        self.stats.admitted += 1;
        if flush {
            self.flush();
        }
    }

    fn start_region(&mut self) -> bool {
        let id = match self.free.pop() {
            Some(id) => id,
            None => {
                let Some((id, items)) = self.sealed.pop_front() else {
                    return false;
                };
                for i in items {
                    self.unindex(i.hash, id, i.off);
                }
                self.stats.reclaimed += 1;
                id
            }
        };
        // Clear the old trailer first, so a crash mid-region never revives the old index.
        let trailer_at = u64::from(id) * self.region_bytes + self.region_bytes - TRAILER as u64;
        if self.dev.write_at(&[0u8; TRAILER], trailer_at).is_err() {
            self.free.push(id);
            self.fail();
            return false;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.open = Some(Open {
            id,
            seq,
            end: 0,
            flushed: 0,
            buf: Vec::with_capacity(self.flush_bytes),
            items: Vec::new(),
        });
        true
    }

    fn flush(&mut self) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.buf.is_empty() {
            return;
        }
        let at = u64::from(open.id) * self.region_bytes + open.flushed as u64;
        if self.dev.write_at(&open.buf, at).is_err() {
            self.fail();
            return;
        }
        open.flushed += open.buf.len();
        open.buf.clear();
    }

    /// Seal the open region, if it holds anything: flush, write its index and trailer.
    pub(crate) fn seal(&mut self) {
        self.flush();
        let Some(open) = self.open.take() else { return };
        if open.items.is_empty() {
            self.free.push(open.id);
            return;
        }
        let base = u64::from(open.id) * self.region_bytes;
        let mut index = Vec::with_capacity(open.items.len() * format::INDEX_ITEM);
        format::encode_index(&mut index, &open.items);
        let trailer = format::encode_trailer(
            Trailer {
                seq: open.seq,
                entries_end: open.end as u32,
                count: open.items.len() as u32,
            },
            &index,
        );
        let wrote = self.dev.write_at(&index, base + open.end as u64).is_ok()
            && self
                .dev
                .write_at(&trailer, base + self.region_bytes - TRAILER as u64)
                .is_ok()
            && self.dev.sync().is_ok();
        if wrote {
            self.sealed.push_back((open.id, open.items));
        } else {
            self.open = Some(open);
            self.fail();
        }
    }

    /// A write failed: stop admitting, and forget the open region, whose bytes may be lost.
    fn fail(&mut self) {
        self.stats.write_errors += 1;
        self.disabled = true;
        if let Some(open) = self.open.take() {
            for i in &open.items {
                self.unindex(i.hash, open.id, i.off);
            }
            self.free.push(open.id);
        }
    }

    /// Whether admission has stopped after a write error.
    pub(crate) fn disabled(&self) -> bool {
        self.disabled
    }

    /// Bytes the tier can hold.
    pub(crate) fn capacity(&self) -> u64 {
        self.dev.size() / self.region_bytes * self.region_bytes
    }
}

#[cfg(test)]
mod tests;
