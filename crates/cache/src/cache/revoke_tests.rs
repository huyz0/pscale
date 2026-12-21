//! Revocation: what `Cache::revoke` removes, what it leaves to readers, and decodes racing it.

use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use pscale_blob::block_on;

use super::*;
use crate::PageSink;
use crate::cache::tests::{BLOCK, expect, obj, rig};

const A: u64 = 1;
const B: u64 = 2;

fn copier(calls: &AtomicUsize) -> impl Fn(Bytes, &mut PageSink<'_>) -> Result<(), BlobError> + '_ {
    move |raw: Bytes, out: &mut PageSink<'_>| {
        calls.fetch_add(1, Ordering::Relaxed);
        out.alloc(raw.len())?.copy_from_slice(&raw);
        Ok(())
    }
}

#[test]
fn revoke_drops_only_that_databases_entries_and_the_next_read_decodes_again() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = copier(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let b = u64::from(BLOCK);
    block_on(&r.time, o.read_decoded(A, 0, BLOCK, &decode)).unwrap();
    block_on(&r.time, o.read_decoded(B, b, BLOCK, &decode)).unwrap();
    assert_eq!(r.cache.stats().page_bytes, 2 * u64::from(BLOCK));

    let report = r.cache.revoke(A);
    assert_eq!(report.db, A);
    assert_eq!(report.unlinked_entries, 1);
    assert_eq!(report.unlinked_bytes, u64::from(BLOCK));
    assert_eq!(report.pinned, 0, "no reader held the page");
    assert_eq!(
        r.cache.stats().page_bytes,
        u64::from(BLOCK),
        "A's page was freed (and zeroed) before revoke returned"
    );

    let gets = r.gets();
    block_on(&r.time, o.read_decoded(B, b, BLOCK, &decode)).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2, "B is still a decoded hit");
    let again = block_on(&r.time, o.read_decoded(A, 0, BLOCK, &decode)).unwrap();
    assert_eq!(&again[..], &expect(0)[..]);
    assert_eq!(calls.load(Ordering::Relaxed), 3, "A decodes again");
    assert_eq!(r.gets(), gets, "from its sealed bytes on NVMe, with no GET");
    assert_eq!(r.cache.revoke(A).unlinked_entries, 1, "and is cached again");
}

#[test]
fn a_page_a_reader_holds_survives_revoke_until_the_reader_drops_it() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let held = block_on(&r.time, o.read_decoded(A, 0, BLOCK, &copier(&calls))).unwrap();
    let report = r.cache.revoke(A);
    assert_eq!((report.unlinked_entries, report.pinned), (1, 1));
    assert_eq!(&held[..], &expect(0)[..], "the reader's copy is intact");
    let left = block_on(
        &r.time,
        r.cache.wait_unpinned(&report, Duration::from_millis(5)),
    );
    assert_eq!(left, 1, "the budget ran out with the page still held");
    assert!(r.cache.stats().page_bytes > 0);
    drop(held);
    assert_eq!(
        r.cache.stats().page_bytes,
        0,
        "the last holder zeroed and freed it"
    );
    let left = block_on(&r.time, r.cache.wait_unpinned(&report, Duration::ZERO));
    assert_eq!(left, 0);
}

#[test]
fn a_decode_that_a_revoke_overtakes_keeps_nothing_and_is_revoked() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let cache = r.cache.clone();
    // The revoke lands between the fetch and the insert: inside the decoder.
    let racing = |raw: Bytes, out: &mut PageSink<'_>| -> Result<(), BlobError> {
        calls.fetch_add(1, Ordering::Relaxed);
        cache.revoke(A);
        out.alloc(raw.len())?.copy_from_slice(&raw);
        Ok(())
    };
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let out = block_on(&r.time, o.read_decoded(A, 0, BLOCK, &racing));
    assert_eq!(out, Err(BlobError::Revoked));
    let s = r.cache.stats();
    assert_eq!(s.revoked, 1);
    assert_eq!(s.page_bytes, 0, "its decoded pages were zeroed and freed");
    assert_eq!(r.cache.ram_bytes().0, 0, "nothing in RAM");
    assert!(
        !r.cache.resident(&super::tests::block(0)),
        "nothing on NVMe"
    );
    assert_eq!(r.gets(), 1, "Revoked makes no further request");

    // Another database's decode is not affected by A's revocation.
    let other = |raw: Bytes, out: &mut PageSink<'_>| -> Result<(), BlobError> {
        cache.revoke(A);
        out.alloc(raw.len())?.copy_from_slice(&raw);
        Ok(())
    };
    assert!(block_on(&r.time, o.read_decoded(B, 0, BLOCK, &other)).is_ok());
}

#[test]
fn a_revoke_during_the_fetch_also_wins() {
    let r = rig();
    r.store.set_faults(pscale_blob::Faults {
        latency: Duration::from_millis(10),
        ..pscale_blob::Faults::NONE
    });
    let calls = AtomicUsize::new(0);
    let decode = copier(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let blocks = [(0, BLOCK), (u64::from(BLOCK), BLOCK)];
    let cache = r.cache.clone();
    let revoke_soon = async {
        cache.blob().timer().sleep(Duration::from_millis(1)).await;
        cache.revoke(A)
    };
    let (out, report) = block_on(
        &r.time,
        futures_util::future::join(o.read_blocks_decoded(A, &blocks, &decode), revoke_soon),
    );
    assert_eq!(out, Err(BlobError::Revoked));
    assert_eq!(report.unlinked_entries, 0);
    assert_eq!(r.cache.stats().page_bytes, 0);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "decoded, then refused at the insert"
    );
}

#[test]
fn a_seeded_entry_is_a_decoded_hit_and_revocable() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let decode = copier(&calls);
    let o = r.cache.object(obj(), None, CacheClass::Meta);
    let sealed = Bytes::from(expect(3));
    let at = 3 * u64::from(BLOCK);
    let seeded = o.seed_decoded(A, at, BLOCK, &sealed, &decode).unwrap();
    assert_eq!(&seeded[..], &expect(3)[..]);
    let again = o.seed_decoded(A, at, BLOCK, &sealed, &decode).unwrap();
    assert_eq!(&again[..], &expect(3)[..]);
    assert_eq!(r.cache.stats().ram_hits, 1, "seeding again is a hit");
    let got = block_on(&r.time, o.read_decoded(A, at, BLOCK, &decode)).unwrap();
    assert_eq!(&got[..], &expect(3)[..]);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "the read hit the seeded entry"
    );
    assert_eq!(r.gets(), 0);
    assert!(
        !r.cache.resident(&super::tests::block(3)),
        "seeds never go to NVMe"
    );
    assert_eq!(r.cache.revoke(A).unlinked_entries, 1);
}

#[test]
fn running_out_of_pages_on_an_nvme_hit_keeps_the_nvme_entry() {
    let r = rig();
    let calls = AtomicUsize::new(0);
    let o = r.cache.object(obj(), None, CacheClass::Data);
    block_on(&r.time, o.read_range(0, BLOCK)).unwrap();
    r.cache.shutdown();
    let after = super::tests::rig_on(r.dev.clone(), Some(r.store.clone()), r.time.clone());
    let o = after.cache.object(obj(), None, CacheClass::Data);
    let starved = |_: Bytes, _: &mut PageSink<'_>| -> Result<(), BlobError> {
        Err(BlobError::PagesExhausted)
    };
    let out = block_on(&after.time, o.read_decoded(A, 0, BLOCK, &starved));
    assert_eq!(out, Err(BlobError::PagesExhausted));
    assert!(
        after.cache.resident(&super::tests::block(0)),
        "the sealed bytes stay on NVMe"
    );
    assert_eq!(
        after.cache.stats().refused,
        0,
        "memory pressure is not a bad block"
    );
    let gets = after.gets();
    block_on(&after.time, o.read_decoded(A, 0, BLOCK, &copier(&calls))).unwrap();
    assert_eq!(
        after.gets(),
        gets,
        "the retry decodes from NVMe with no GET"
    );
}

#[test]
fn an_arena_smaller_than_the_ram_pools_is_refused() {
    let r = rig();
    let mut settings = super::tests::settings();
    settings.pages.arena_bytes = settings.ram_data_bytes + settings.ram_meta_bytes - 1;
    let refused = Cache::new(r.cache.blob().clone(), None, &settings);
    assert!(matches!(
        refused.err(),
        Some(crate::CacheError::ArenaTooSmall { .. })
    ));
}

/// A decoder's workspace kept by the cache goes with a revocation of its database, and with the
/// cache itself: it holds a handle on the pages, so without that the arena would outlive it.
#[test]
fn kept_workspaces_go_with_a_revocation_and_with_the_cache() {
    static KIND: crate::KeptKind = crate::KeptKind::new();
    let r = rig();
    let o = r.cache.object(obj(), None, CacheClass::Data);
    let keeper = |raw: Bytes, out: &mut PageSink<'_>| {
        let (page, _, w) = out.alloc_with_kept(raw.len(), &KIND, 2 * crate::PAGE)?;
        page.copy_from_slice(&raw);
        *w.ready = true;
        Ok(())
    };
    block_on(&r.time, o.read_decoded(A, 0, BLOCK, &keeper)).unwrap();
    assert_eq!(r.cache.stats().kept_workspaces, 1);
    r.cache.revoke(A);
    assert_eq!(r.cache.stats().kept_workspaces, 0);
    block_on(&r.time, o.read_decoded(A, 0, BLOCK, &keeper)).unwrap();
    let alive = r.cache.0.pages.watch();
    drop(o);
    drop(r);
    assert!(!alive(), "the pages went with the cache");
}
