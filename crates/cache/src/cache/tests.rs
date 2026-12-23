use std::time::Duration;

use pscale_blob::{BlobSettings, Faults, MemStore, Op, VirtualTime, block_on};

use futures_util::future::join_all;

use super::*;
use crate::MemDevice;

pub(super) const BLOCK: u32 = 4096;
const REGION: u64 = 64 << 10;

pub(super) struct Rig {
    pub(super) time: VirtualTime,
    pub(super) store: MemStore,
    pub(super) dev: MemDevice,
    pub(super) cache: Cache,
}

pub(super) fn settings() -> CacheSettings {
    CacheSettings {
        ram_data_bytes: 8 * (BLOCK as usize + obj().as_str().len() + crate::ENTRY_OVERHEAD),
        ram_meta_bytes: 4 * (BLOCK as usize + obj().as_str().len() + crate::ENTRY_OVERHEAD),
        ram_shards: 1,
        nvme: NvmeSettings {
            region_bytes: REGION,
            flush_bytes: 16 << 10,
        },
        warm_share: 0.5,
        pages: crate::PageSettings {
            arena_bytes: 1 << 20,
            overflow_bytes: 1 << 20,
            span_bytes: 0,
            lock: crate::PageLock::Required,
        },
    }
}

pub(super) fn obj() -> ObjectKey {
    ObjectKey::new("c1/b1/sst/0001").unwrap()
}

pub(super) fn rig_on(dev: MemDevice, store: Option<MemStore>, time: VirtualTime) -> Rig {
    let store = store.unwrap_or_else(|| {
        let s = MemStore::new(Arc::new(time.clone()), 3);
        s.poke(
            &obj(),
            Bytes::from(
                (0..(1u32 << 20))
                    .map(|i| (i % 253) as u8)
                    .collect::<Vec<_>>(),
            ),
        );
        s
    });
    let blob = Blob::new(
        Arc::new(store.clone()),
        Arc::new(time.clone()),
        BlobSettings::default(),
        9,
    );
    let cache =
        Cache::new(blob, Some(Arc::new(dev.clone())), &settings()).expect("a 1 MiB arena locks");
    Rig {
        time,
        store,
        dev,
        cache,
    }
}

pub(super) fn rig() -> Rig {
    rig_on(
        MemDevice::new(16 * REGION as usize),
        None,
        VirtualTime::new(),
    )
}

pub(super) fn expect(i: u64) -> Vec<u8> {
    (i * u64::from(BLOCK)..(i + 1) * u64::from(BLOCK))
        .map(|b| (b % 253) as u8)
        .collect()
}

impl Rig {
    pub(super) fn read(&self, o: &CachedObject, i: u64) -> Bytes {
        block_on(&self.time, o.read_range(i * u64::from(BLOCK), BLOCK)).unwrap()
    }
    pub(super) fn gets(&self) -> u64 {
        self.store.served(Op::Get)
    }
}

#[test]
fn a_miss_is_one_get_and_hits_are_none() {
    let r = rig();
    let o = r.cache.object(obj(), Some(1 << 20), CacheClass::Data);
    assert_eq!(&r.read(&o, 3)[..], &expect(3)[..]);
    assert_eq!(r.gets(), 1);
    assert_eq!(&r.read(&o, 3)[..], &expect(3)[..]);
    assert_eq!(r.gets(), 1, "RAM hit");
    // Block 5, read once, leaves RAM (8 blocks) when 40 others pass; it is still on NVMe.
    // Block 3 was read twice, so S3-FIFO keeps it in RAM.
    r.read(&o, 5);
    for i in 10..50 {
        r.read(&o, i);
    }
    let before = r.gets();
    assert_eq!(&r.read(&o, 5)[..], &expect(5)[..]);
    assert_eq!(&r.read(&o, 3)[..], &expect(3)[..]);
    assert_eq!(r.gets(), before, "an NVMe hit and a RAM hit");
    let s = r.cache.stats();
    assert_eq!((s.ram_hits, s.nvme_hits, s.misses), (2, 1, 42));
    assert!(s.nvme_admitting);
}

#[test]
fn concurrent_misses_of_one_block_share_one_get() {
    let r = rig();
    r.store.set_faults(Faults {
        latency: Duration::from_millis(30),
        ..Faults::NONE
    });
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let all = block_on(&r.time, join_all((0..16).map(|_| o.read_range(0, BLOCK))));
    assert!(
        all.iter()
            .all(|b| b.as_ref().is_ok_and(|b| b[..] == expect(0)[..]))
    );
    assert_eq!(r.gets(), 1);
    assert_eq!(r.cache.stats().joined, 15);
}

#[test]
fn a_restart_keeps_every_sealed_block() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Scan);
    for i in 0..30 {
        r.read(&o, i);
    }
    r.cache.shutdown();
    let after = rig_on(r.dev.clone(), Some(r.store.clone()), r.time.clone());
    let o = after.cache.object(obj(), None, CacheClass::Data);
    let before = after.gets();
    for i in 0..30 {
        assert_eq!(&after.read(&o, i)[..], &expect(i)[..]);
    }
    assert_eq!(after.gets(), before, "no GET after the restart");
    assert_eq!(after.cache.stats().nvme_hits, 30);
}

#[test]
fn a_restart_without_a_seal_loses_only_the_open_region() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Scan);
    for i in 0..30 {
        r.read(&o, i);
    }
    let after = rig_on(r.dev.clone(), Some(r.store.clone()), r.time.clone());
    let o = after.cache.object(obj(), None, CacheClass::Scan);
    let before = after.gets();
    for i in 0..30 {
        after.read(&o, i);
    }
    // 15 blocks per region: the first sealed one survives; the open one is refetched.
    assert_eq!(after.gets() - before, 15);
}

#[test]
fn a_corrupt_block_is_refetched_never_served() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Scan);
    for i in 0..20 {
        r.read(&o, i);
    }
    let region = (0..16u64)
        .find(|reg| {
            let mut probe = [0u8; 4];
            r.dev.read_at(&mut probe, reg * REGION).is_ok() && probe == 0x5053_4345u32.to_le_bytes()
        })
        .expect("a region holds entries");
    // Damage the first entry's body: block 0, the first one written.
    r.dev.flip_bit(region * REGION + 100, 2);
    let before = r.gets();
    assert_eq!(&r.read(&o, 0)[..], &expect(0)[..]);
    assert_eq!(r.gets(), before + 1);
    assert_eq!(r.cache.stats().nvme.corrupt, 1);
}

#[test]
fn a_device_write_error_stops_admission_and_reads_go_on() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    r.read(&o, 0);
    r.dev.fail_writes(true);
    for i in 1..40 {
        assert_eq!(&r.read(&o, i)[..], &expect(i)[..]);
    }
    let s = r.cache.stats();
    assert!(!s.nvme_admitting);
    assert_eq!(s.nvme.write_errors, 1);
}

#[test]
fn a_refused_block_is_an_error_and_is_not_cached() {
    let r = rig();
    let o = r
        .cache
        .object(obj(), None, CacheClass::Data)
        .with_verifier(Arc::new(|b: &[u8]| b[0] != 0));
    let out = block_on(&r.time, o.read_range(0, BLOCK));
    assert!(matches!(out, Err(BlobError::Integrity(_))));
    assert!(!r.cache.resident(&BlockKey::new(obj(), 0, BLOCK)));
    assert_eq!(r.cache.stats().refused, 1);
    assert!(block_on(&r.time, o.read_range(u64::from(BLOCK), BLOCK)).is_ok());
}

#[test]
fn suffixes_ranges_and_errors() {
    let r = rig();
    let o = r
        .cache
        .object(obj(), None, CacheClass::Meta)
        .with_priority(Priority::Background);
    let tail = block_on(&r.time, o.read_suffix(64)).unwrap();
    assert_eq!(tail.len(), 64);
    assert_eq!(o.object_len(), Some(1 << 20));
    // Now the length is known: the same suffix is a cached range read.
    let before = r.gets();
    assert_eq!(block_on(&r.time, o.read_suffix(64)).unwrap(), tail);
    assert_eq!(r.gets(), before);
    let parts = block_on(&r.time, o.read_ranges(&[(0, 16), (4096, 16)])).unwrap();
    assert_eq!(parts[1][..], expect(1)[..16]);
    assert_eq!(o.key(), &obj());
    let missing = r
        .cache
        .object(ObjectKey::new("c1/none").unwrap(), None, CacheClass::Data);
    assert_eq!(
        block_on(&r.time, missing.read_range(0, 1)),
        Err(BlobError::NotFound)
    );
    assert_eq!(
        block_on(&r.time, missing.read_suffix(4)),
        Err(BlobError::NotFound)
    );
    assert_eq!(
        block_on(&r.time, missing.read_range(0, 0)),
        Err(BlobError::InvalidRange)
    );
    let refusing = r
        .cache
        .object(obj(), None, CacheClass::Data)
        .with_verifier(Arc::new(|_: &[u8]| false));
    assert!(matches!(
        block_on(&r.time, refusing.read_suffix(8)),
        Err(BlobError::Integrity(_))
    ));
    assert_eq!(r.cache.blob().meter().count(Op::Get), r.gets());
}

#[test]
fn a_range_larger_than_a_region_is_served_uncached() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let big = block_on(&r.time, o.read_range(0, REGION as u32)).unwrap();
    assert_eq!(big.len(), REGION as usize);
    assert_eq!(r.cache.stats().nvme.too_large, 1);
    block_on(&r.time, o.read_range(0, REGION as u32)).unwrap();
    assert_eq!(r.gets(), 2);
}

#[test]
fn warming_fetches_only_what_is_missing_and_stops_at_its_cap() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    for i in 0..5 {
        r.read(&o, i);
    }
    let before = r.gets();
    let plan: Vec<_> = (0..20)
        .map(|i| (obj(), i * u64::from(BLOCK), BLOCK))
        .collect();
    let report = block_on(&r.time, r.cache.warm(&plan, CacheClass::Data, 4, None));
    assert_eq!(
        (
            report.resident,
            report.fetched,
            report.capped,
            report.failed
        ),
        (5, 15, 0, 0)
    );
    assert_eq!(r.gets() - before, 15);
    let gets = r.gets();
    for i in 0..20 {
        r.read(&o, i);
    }
    assert_eq!(r.gets(), gets, "every warmed range reads with no request");
    // The cap: half of a 16-region tier is 512 KiB, 128 blocks; a 400-block plan stops there.
    let plan: Vec<_> = (100..500)
        .map(|i| (obj(), i * u64::from(BLOCK), BLOCK))
        .collect();
    let report = block_on(&r.time, r.cache.warm(&plan, CacheClass::Data, 8, None));
    assert_eq!((report.fetched, report.capped), (128, 272));
    assert_eq!(report.bytes, 128 * u64::from(BLOCK));
}

#[test]
fn a_ram_only_cache_works_and_warms_up_to_its_ram() {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    store.poke(&obj(), Bytes::from(vec![1u8; 1 << 20]));
    let blob = Blob::new(
        Arc::new(store.clone()),
        Arc::new(time.clone()),
        BlobSettings::default(),
        9,
    );
    let cache = Cache::new(blob, None, &settings()).expect("a 1 MiB arena locks");
    let o = cache.object(obj(), Some(1 << 20), CacheClass::Data);
    block_on(&time, o.read_range(0, BLOCK)).unwrap();
    block_on(&time, o.read_range(0, BLOCK)).unwrap();
    assert_eq!(store.served(Op::Get), 1);
    cache.shutdown();
    assert!(!cache.stats().nvme_admitting);
    let plan: Vec<_> = (0..100)
        .map(|i| (obj(), i * u64::from(BLOCK), BLOCK))
        .collect();
    let report = block_on(&time, cache.warm(&plan, CacheClass::Data, 2, None));
    assert!(report.fetched < 10, "half the RAM pool: {report:?}");
    assert!(cache.ram_bytes().0 <= settings().ram_data_bytes);
}

#[test]
fn defaults_classes_and_failed_warms() {
    let d = CacheSettings::default();
    assert_eq!((d.ram_shards, d.warm_share), (64, 0.5));
    let r = rig();
    let o = r
        .cache
        .object(obj(), None, CacheClass::Data)
        .with_class(CacheClass::Meta);
    r.read(&o, 1);
    assert_eq!(
        r.cache.ram_bytes().1,
        BLOCK as usize + obj().as_str().len() + crate::ENTRY_OVERHEAD,
        "cached as metadata"
    );
    let plan = [(ObjectKey::new("c1/none").unwrap(), 0, BLOCK)];
    let report = block_on(&r.time, r.cache.warm(&plan, CacheClass::Data, 1, None));
    assert_eq!((report.fetched, report.failed), (0, 1));
}

pub(super) fn block(i: u64) -> BlockKey {
    BlockKey::new(obj(), i * u64::from(BLOCK), BLOCK)
}

fn pending(r: &Rig) -> usize {
    lock(&r.cache.0.inflight).len()
}

#[test]
fn a_fetch_every_reader_dropped_leaves_nothing_behind() {
    let r = rig();
    r.store.set_faults(Faults {
        latency: Duration::from_millis(30),
        ..Faults::NONE
    });
    let read = r
        .cache
        .read(block(0), CacheClass::Data, Priority::Foreground, None);
    assert!(read.now_or_never().is_none(), "the GET is still in flight");
    assert_eq!(pending(&r), 0, "a cancelled reader's fetch is gone");
    let got = block_on(
        &r.time,
        r.cache
            .read(block(0), CacheClass::Data, Priority::Foreground, None),
    );
    assert_eq!(&got.unwrap()[..], &expect(0)[..]);
    assert_eq!(pending(&r), 0);
    assert_eq!(r.cache.stats().joined, 0, "the next reader started afresh");
}

#[test]
fn a_query_never_joins_a_warming_fetch_but_warming_joins_a_query() {
    let r = rig();
    r.store.set_faults(Faults {
        latency: Duration::from_millis(30),
        ..Faults::NONE
    });
    let read = |i, p| r.cache.read(block(i), CacheClass::Data, p, None);
    let (bg, fg) = block_on(
        &r.time,
        futures_util::future::join(read(0, Priority::Background), read(0, Priority::Foreground)),
    );
    assert!(bg.is_ok() && fg.is_ok());
    assert_eq!((r.gets(), r.cache.stats().joined), (2, 0));
    let (fg, bg) = block_on(
        &r.time,
        futures_util::future::join(read(1, Priority::Foreground), read(1, Priority::Background)),
    );
    assert!(bg.is_ok() && fg.is_ok());
    assert_eq!((r.gets(), r.cache.stats().joined), (3, 1));
    assert_eq!(pending(&r), 0);
}

#[test]
fn a_joiner_runs_its_own_verifier_and_warming_runs_one_too() {
    let r = rig();
    r.store.set_faults(Faults {
        latency: Duration::from_millis(30),
        ..Faults::NONE
    });
    let refuse: Verifier = Arc::new(|_: &[u8]| false);
    let (first, joiner) = block_on(
        &r.time,
        futures_util::future::join(
            r.cache
                .read(block(0), CacheClass::Data, Priority::Foreground, None),
            r.cache.read(
                block(0),
                CacheClass::Data,
                Priority::Foreground,
                Some(refuse.clone()),
            ),
        ),
    );
    assert!(first.is_ok());
    assert!(matches!(joiner, Err(BlobError::Integrity(_))), "{joiner:?}");
    let plan = [(obj(), 8 * u64::from(BLOCK), BLOCK)];
    let report = block_on(
        &r.time,
        r.cache.warm(&plan, CacheClass::Data, 1, Some(refuse)),
    );
    assert_eq!((report.fetched, report.failed), (0, 1));
    assert!(
        !r.cache.resident(&block(8)),
        "a refused block is not admitted"
    );
}
