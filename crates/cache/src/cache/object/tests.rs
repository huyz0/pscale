use std::sync::atomic::AtomicUsize;

use pscale_blob::block_on;

use super::*;
use crate::cache::tests::{BLOCK, block, expect, obj, rig, rig_on};

/// A stand-in for the SST reader's decode: refuses an empty range, then "decompresses" by
/// keeping every other byte, and counts its calls.
fn halver(calls: &AtomicUsize) -> impl Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + '_ {
    move |raw: Bytes, out: &mut PageSink<'_>| {
        calls.fetch_add(1, Ordering::Relaxed);
        if raw.is_empty() {
            return Err(BlobError::Integrity("empty".into()));
        }
        let page = out.alloc(raw.len().div_ceil(2))?;
        for (o, b) in page.iter_mut().zip(raw.iter().step_by(2)) {
            *o = *b;
        }
        Ok(())
    }
}

/// The database every block of these tests belongs to.
pub(crate) const DB: u64 = 42;

fn halved(i: u64) -> Vec<u8> {
    expect(i).into_iter().step_by(2).collect()
}

#[test]
fn a_decoded_read_decodes_once_keeps_ram_decoded_and_nvme_raw() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = halver(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let off = 2 * u64::from(BLOCK);
    let read = || block_on(&r.time, o.read_decoded(DB, off, BLOCK, &decode)).unwrap();
    assert_eq!(&read()[..], &halved(2)[..]);
    assert_eq!(&read()[..], &halved(2)[..]);
    assert_eq!(calls.load(Ordering::Relaxed), 1, "a hit skips decoding");
    assert_eq!(r.gets(), 1);
    // RAM holds the decoded form only: half a block, charged by the whole managed pages it
    // takes, plus its key and overhead.
    let pages = (BLOCK as usize / 2).div_ceil(crate::PAGE) * crate::PAGE;
    let charge = pages + obj().as_str().len() + crate::ENTRY_OVERHEAD;
    assert_eq!(r.cache.stats().page_bytes, pages as u64);
    assert_eq!(r.cache.ram_bytes().0, charge);
    // The raw block is on NVMe: a restart serves it with no GET, decoding it once more.
    r.cache.shutdown();
    let after = rig_on(r.dev.clone(), Some(r.store.clone()), r.time.clone());
    let o = after.cache.object(obj(), None, CacheClass::Data);
    let before = after.gets();
    let got = block_on(&after.time, o.read_decoded(DB, off, BLOCK, &decode)).unwrap();
    assert_eq!(&got[..], &halved(2)[..]);
    assert_eq!((after.gets(), calls.load(Ordering::Relaxed)), (before, 2));
    // The raw read of the same range is a different entry: an NVMe hit, the raw bytes.
    assert_eq!(&after.read(&o, 2)[..], &expect(2)[..]);
    assert_eq!(after.gets(), before);
}

#[test]
fn a_decode_error_is_the_reads_and_nothing_decoded_is_kept() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let refuse = |_: Bytes, _: &mut PageSink<'_>| -> Result<(), BlobError> {
        Err(BlobError::Integrity("crc".into()))
    };
    let out = block_on(&r.time, o.read_decoded(DB, 0, BLOCK, &refuse));
    assert_eq!(out, Err(BlobError::Integrity("crc".into())));
    assert_eq!(r.cache.ram_bytes().0, 0);
    assert!(
        !r.cache.resident(&block(0)),
        "refused bytes never reach NVMe"
    );
    let blocks = [(0, BLOCK), (u64::from(BLOCK), BLOCK)];
    let out = block_on(&r.time, o.read_blocks_decoded(DB, &blocks, &refuse));
    assert!(out.is_err());
    assert!(!r.cache.resident(&block(0)) && !r.cache.resident(&block(1)));
}

#[test]
fn an_nvme_entry_the_decoder_refuses_is_dropped_and_fetched_again() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let plan = [(obj(), 0, BLOCK)];
    block_on(&r.time, r.cache.warm(&plan, CacheClass::Data, 1, None));
    assert!(r.cache.resident(&block(0)));
    let refuse = |_: Bytes, _: &mut PageSink<'_>| -> Result<(), BlobError> {
        Err(BlobError::Integrity("crc".into()))
    };
    assert!(block_on(&r.time, o.read_decoded(DB, 0, BLOCK, &refuse)).is_err());
    assert!(!r.cache.resident(&block(0)), "the refused entry is dropped");
    let calls = AtomicUsize::new(0);
    let gets = r.gets();
    let got = block_on(&r.time, o.read_decoded(DB, 0, BLOCK, &halver(&calls))).unwrap();
    assert_eq!(&got[..], &halved(0)[..]);
    assert_eq!(r.gets(), gets + 1, "fetched again");
    // The same for a block of a coalesced read.
    block_on(
        &r.time,
        r.cache.warm(
            &[(obj(), u64::from(BLOCK), BLOCK)],
            CacheClass::Data,
            1,
            None,
        ),
    );
    let blocks = [(u64::from(BLOCK), BLOCK)];
    assert!(block_on(&r.time, o.read_blocks_decoded(DB, &blocks, &refuse)).is_err());
    assert!(!r.cache.resident(&block(1)));
}

#[test]
fn a_coalesced_read_past_the_end_or_too_long_is_refused_before_admitting() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = halver(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let end = 1u64 << 20;
    let past = [(end - u64::from(BLOCK), BLOCK), (end, BLOCK)];
    assert_eq!(
        block_on(&r.time, o.read_blocks_decoded(DB, &past, &decode)),
        Err(BlobError::RangeNotSatisfiable)
    );
    assert!(
        !r.cache
            .resident(&BlockKey::new(obj(), end - u64::from(BLOCK), BLOCK))
    );
    let gets = r.gets();
    let long = [(0, BLOCK), (u64::from(crate::MAX_COALESCED_SPAN), BLOCK)];
    assert_eq!(
        block_on(&r.time, o.read_blocks_decoded(DB, &long, &decode)),
        Err(BlobError::InvalidRange)
    );
    assert_eq!(r.gets(), gets, "refused before any request");
}

#[test]
fn raw_and_decoded_readers_never_share_a_fetch() {
    let r = rig();
    r.store.set_faults(pscale_blob::Faults {
        latency: std::time::Duration::from_millis(30),
        ..pscale_blob::Faults::NONE
    });
    let calls = AtomicUsize::new(0);
    let decode = halver(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let (raw, dec) = block_on(
        &r.time,
        futures_util::future::join(
            o.read_range(0, BLOCK),
            o.read_decoded(DB, 0, BLOCK, &decode),
        ),
    );
    assert_eq!(&raw.unwrap()[..], &expect(0)[..]);
    assert_eq!(&dec.unwrap()[..], &halved(0)[..]);
    assert_eq!(r.cache.stats().joined, 0);
}

#[test]
fn a_coalesced_range_is_one_get_and_each_block_its_own_entry() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = halver(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let b = u64::from(BLOCK);
    // Block 1 is already decoded in RAM; block 2 raw on NVMe only (warmed).
    block_on(&r.time, o.read_decoded(DB, b, BLOCK, &decode)).unwrap();
    let plan = [(obj(), 2 * b, BLOCK)];
    block_on(&r.time, r.cache.warm(&plan, CacheClass::Data, 1, None));
    let gets = r.gets();
    let blocks: Vec<_> = (0..6).map(|i| (i * b, BLOCK)).collect();
    let got = block_on(&r.time, o.read_blocks_decoded(DB, &blocks, &decode)).unwrap();
    for (i, g) in got.iter().enumerate() {
        assert_eq!(&g[..], &halved(i as u64)[..], "block {i}");
    }
    assert_eq!(r.gets() - gets, 1, "one GET for blocks 0 and 3..6");
    // Each fetched block's raw bytes went to NVMe under its own key, not the span's.
    assert!((0..6).all(|i| r.cache.resident(&block(i))));
    assert!(!r.cache.resident(&BlockKey::new(obj(), 0, 6 * BLOCK)));
    // Every block is now its own decoded entry: single reads make no request.
    let gets = r.gets();
    for i in 0..6 {
        let one = block_on(&r.time, o.read_decoded(DB, i * b, BLOCK, &decode)).unwrap();
        assert_eq!(&one[..], &halved(i)[..]);
    }
    assert_eq!(r.gets(), gets);
    // All resident: no request at all.
    block_on(&r.time, o.read_blocks_decoded(DB, &blocks, &decode)).unwrap();
    assert_eq!(r.gets(), gets);
    // Overlapping blocks are refused before any request.
    let bad = [(0, BLOCK), (b - 1, BLOCK)];
    assert_eq!(
        block_on(&r.time, o.read_blocks_decoded(DB, &bad, &decode)),
        Err(BlobError::InvalidRange)
    );
}

#[test]
fn a_coalesced_block_failing_its_verifier_is_refused() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = halver(&calls);
    let refuse: Verifier = Arc::new(|_: &[u8]| false);
    let o = r
        .cache
        .object(obj(), None, CacheClass::Data)
        .with_verifier(refuse);
    let b = u64::from(BLOCK);
    let out = block_on(
        &r.time,
        o.read_blocks_decoded(DB, &[(0, BLOCK), (b, BLOCK)], &decode),
    );
    assert!(matches!(out, Err(BlobError::Integrity(_))), "{out:?}");
    assert!(!r.cache.resident(&block(0)));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn the_nvme_tier_works_on_a_direct_device_across_a_restart() {
    use crate::cache::tests::settings;
    use pscale_blob::{Blob, BlobSettings, MemStore, Op, VirtualTime};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.dev");
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    store.poke(&obj(), Bytes::from(expect(0).repeat(8)));
    let open = || {
        let dev = crate::FileDevice::open_direct(&path, (16 * 64) << 10).unwrap();
        let blob = Blob::new(
            Arc::new(store.clone()),
            Arc::new(time.clone()),
            BlobSettings::default(),
            9,
        );
        Cache::new(blob, Some(Arc::new(dev)), &settings()).unwrap()
    };
    let calls = AtomicUsize::new(0);
    let cache = open();
    let o = cache.object(obj(), None, CacheClass::Data);
    for i in 0..4 {
        block_on(
            &time,
            o.read_decoded(DB, i * u64::from(BLOCK), BLOCK, &halver(&calls)),
        )
        .unwrap();
    }
    cache.shutdown();
    drop(cache);
    let gets = store.served(Op::Get);
    let cache = open();
    let o = cache.object(obj(), None, CacheClass::Data);
    for i in 0..4 {
        let got = block_on(
            &time,
            o.read_decoded(DB, i * u64::from(BLOCK), BLOCK, &halver(&calls)),
        );
        assert_eq!(&got.unwrap()[..], &halved(0)[..]);
    }
    assert_eq!(
        store.served(Op::Get),
        gets,
        "every block came back from the direct device"
    );
    assert_eq!(cache.stats().nvme_hits, 4);
}

#[test]
fn a_decoder_learns_each_blocks_offset_whether_fetched_from_nvme_or_seeded() {
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let b = u64::from(BLOCK);
    let at = |raw: Bytes, out: &mut PageSink<'_>| -> Result<(), BlobError> {
        let offset = out.offset();
        out.alloc(8)?.copy_from_slice(&offset.to_le_bytes());
        drop(raw);
        Ok(())
    };
    let got = block_on(
        &r.time,
        o.read_blocks_decoded(DB, &[(b, BLOCK), (3 * b, BLOCK)], &at),
    )
    .unwrap();
    assert_eq!(&got[0][..], &b.to_le_bytes()[..]);
    assert_eq!(&got[1][..], &(3 * b).to_le_bytes()[..]);
    let one = block_on(&r.time, o.read_decoded(DB, 5 * b, BLOCK, &at)).unwrap();
    assert_eq!(&one[..], &(5 * b).to_le_bytes()[..]);
    let seeded = o
        .seed_decoded(DB, 7 * b, BLOCK, Bytes::from_static(b"x"), &at)
        .unwrap();
    assert_eq!(&seeded[..], &(7 * b).to_le_bytes()[..]);
}
