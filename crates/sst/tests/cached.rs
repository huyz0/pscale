//! The reader over `pscale-cache` (AC-32): answers equal the uncached reader's, request counts
//! hold and hits make none, plaintext lives in managed pages, and revocation, exhausted pages
//! and damaged bytes surface as the reader's errors.

mod common;

use bytes::Bytes;
use common::*;
use pscale_blob::{Blob, BlobError, BlobSettings, MemStore, ObjectKey, Op, VirtualTime, block_on};
use pscale_cache::{
    Cache, CacheClass, CacheSettings, CachedObject, MemDevice, NvmeSettings, PageLock,
    PageSettings, PageSink,
};
use pscale_sst::codec::Codec;
use pscale_sst::index::Handle;
use pscale_sst::merge;
use pscale_sst::reader::{self, Lookup};
use pscale_sst::scan::{DEFAULT_GAP, Scan, ScanSpec};
use pscale_sst::source::{Out, Sections};
use pscale_sst::{Error, KeyRange, Kind, Sst, SstMeta, WriterOptions};
use std::sync::Arc;

const NAME: &str = "c1/b1/sst/0001";

struct Rig {
    time: VirtualTime,
    store: MemStore,
    cache: Cache,
    obj: CachedObject,
}

impl Rig {
    fn new(bytes: &Bytes, pages: PageSettings) -> Rig {
        let time = VirtualTime::new();
        let store = MemStore::new(Arc::new(time.clone()), 3);
        store.poke(&ObjectKey::new(NAME).unwrap(), bytes.clone());
        let blob = Blob::new(
            Arc::new(store.clone()),
            Arc::new(time.clone()),
            BlobSettings::default(),
            9,
        );
        let settings = CacheSettings {
            ram_data_bytes: pages.arena_bytes / 2,
            ram_meta_bytes: pages.arena_bytes / 2,
            ram_shards: 1,
            nvme: NvmeSettings {
                region_bytes: 1 << 20,
                flush_bytes: 64 << 10,
            },
            warm_share: 0.5,
            pages,
        };
        let dev = MemDevice::new(32 << 20);
        let cache = Cache::new(blob, Some(Arc::new(dev)), &settings).unwrap();
        let obj = cache.object(ObjectKey::new(NAME).unwrap(), None, CacheClass::Data);
        Rig {
            time,
            store,
            cache,
            obj,
        }
    }

    fn roomy(bytes: &Bytes) -> Rig {
        Rig::new(
            bytes,
            PageSettings {
                arena_bytes: 16 << 20,
                overflow_bytes: 16 << 20,
                span_bytes: 0,
                lock: PageLock::AllowUnlocked,
            },
        )
    }

    fn gets(&self) -> u64 {
        self.store.served(Op::Get)
    }

    fn get(&self, m: &SstMeta, k: &[u8], ts: u64) -> pscale_sst::Result<Lookup> {
        block_on(&self.time, Sst::new(m, keys()).get(&self.obj, k, ts))
    }
}

fn rows(n: u32, value: usize) -> Vec<Row> {
    (0..n)
        .map(|i| {
            let v = vec![(i % 251) as u8; value];
            (key(DB, format!("k{i:06}").as_bytes()), 5, Kind::Put, v)
        })
        .collect()
}

fn opts(codec: Codec) -> WriterOptions {
    WriterOptions {
        codec,
        ..WriterOptions::default()
    }
}

fn large_opts() -> WriterOptions {
    WriterOptions {
        index_partition: 300,
        filter_keys: 16,
        ..WriterOptions::default()
    }
}

/// AC-32: point reads through the cache answer as the uncached reader does, small and large
/// databases, every codec; a cold read costs its two (small) or three (large) GETs; a warm one
/// none; and the decoded pages are in the cache's managed pages.
#[test]
fn cached_point_reads_match_uncached_and_hits_cost_nothing() {
    for (opts, n, cold) in [
        (opts(Codec::Lz4), 3000, 2),
        (opts(Codec::Zstd), 3000, 2),
        (opts(Codec::None), 3000, 2),
        (large_opts(), 40_000, 3),
    ] {
        let (m, bytes) = build(&rows(n, 40), &[], opts);
        assert_eq!(m.row(DB).unwrap().is_small(), cold == 2);
        let r = Rig::roomy(&bytes);
        let opened = block_on(&r.time, reader::open(&r.obj, keys(), SST_ID)).unwrap();
        assert_eq!(opened.sst_id, m.sst_id);
        let plain = mem(&bytes);
        let k = key(DB, b"k001234");
        let before = r.gets();
        let got = r.get(&m, &k, 9).unwrap();
        assert_eq!(r.gets() - before, cold, "a cold read's GETs");
        let want = pollster::block_on(Sst::new(&m, keys()).get(&plain, &k, 9)).unwrap();
        assert_eq!(got, want);
        assert!(matches!(got, Lookup::Found { ts: 5, .. }));
        let warm = r.gets();
        assert_eq!(r.get(&m, &k, 9).unwrap(), want);
        assert_eq!(r.gets(), warm, "a warm read makes no request");
        assert!(r.cache.stats().page_bytes > 0, "pages hold the plaintext");
        for i in (0..3000).step_by(97).chain([2999, 5000]) {
            let k = key(DB, format!("k{i:06}").as_bytes());
            assert_eq!(
                r.get(&m, &k, 9).unwrap(),
                pollster::block_on(Sst::new(&m, keys()).get(&plain, &k, 9)).unwrap()
            );
        }
        assert_eq!(r.get(&m, &key(DB, b"k000001"), 4).unwrap(), Lookup::Absent);
    }
}

/// AC-32: a full scan through the cache yields the uncached scan's versions.
#[test]
fn cached_scans_match_uncached() {
    let (m, bytes) = build(&rows(4000, 30), &[], opts(Codec::Lz4));
    let r = Rig::roomy(&bytes);
    let sst = Sst::new(&m, keys());
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let run = |src_cached: bool| {
        let mut out = Vec::new();
        if src_cached {
            block_on(&r.time, async {
                let mut s = Scan::plan(&sst, &r.obj, &spec).await.unwrap();
                while let Some(blocks) = s.next_round(&sst, &r.obj).await.unwrap() {
                    for b in &blocks {
                        merge::block_versions(b, &mut out).unwrap();
                    }
                }
            });
        } else {
            let plain = mem(&bytes);
            pollster::block_on(async {
                let mut s = Scan::plan(&sst, &plain, &spec).await.unwrap();
                while let Some(blocks) = s.next_round(&sst, &plain).await.unwrap() {
                    for b in &blocks {
                        merge::block_versions(b, &mut out).unwrap();
                    }
                }
            });
        }
        out
    };
    let cached = run(true);
    assert_eq!(cached.len(), 4000);
    assert_eq!(cached, run(false));
    let gets = r.gets();
    assert_eq!(run(true), cached);
    assert_eq!(r.gets(), gets, "a second scan is all hits");
}

/// A round of which some blocks are in the cache, in whatever order they are asked for: each page
/// is its own block's, one GET fetches the rest, and none is made once all are there.
#[test]
fn a_round_with_some_blocks_cached_reads_the_others() {
    let (m, bytes) = build(&rows(4000, 200), &[], opts(Codec::None));
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let sst = Sst::new(&m, keys());
    let plain = mem(&bytes);
    let scan = pollster::block_on(Scan::plan(&sst, &plain, &spec)).unwrap();
    let reads = scan.reads();
    let blocks = reads.iter().flat_map(|r| {
        let handle = |b: &(u32, u32, _)| (r.offset + u64::from(b.0), b.1);
        r.blocks.iter().map(handle)
    });
    let handles: Vec<Handle> = blocks.map(|(offset, len)| Handle { offset, len }).collect();
    assert!(handles.len() >= 12, "{} blocks", handles.len());
    let r = Rig::roomy(&bytes);
    // Each page is its handle's offset.
    let decode = |h: Handle, _: &[u8], out: &mut dyn Out| {
        out.page(8, 0)?
            .page
            .copy_from_slice(&h.offset.to_le_bytes());
        Ok(())
    };
    let ask = |of: &[Handle]| {
        let before = r.gets();
        let pages = block_on(&r.time, r.obj.pages(DB, of, &decode)).unwrap();
        for (h, page) in of.iter().zip(&pages) {
            assert_eq!(page[..], h.offset.to_le_bytes());
        }
        assert_eq!(pages.len(), of.len());
        r.gets() - before
    };
    assert_eq!(ask(&[handles[7], handles[3]]), 1);
    let mut mixed: Vec<Handle> = handles[1..10].iter().rev().copied().collect();
    mixed.push(handles[7]);
    assert_eq!(ask(&mixed), 1);
    assert_eq!(ask(&mixed), 0);
    assert_eq!(ask(&[]), 0);
}

/// Blocks at hand between two that are not split no read: the gap they leave may be longer than
/// one that a read would skip.
#[test]
fn blocks_at_hand_do_not_split_a_read() {
    let (m, bytes) = build(&rows(4000, 700), &[], opts(Codec::None));
    let plain = mem(&bytes);
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let scan = pollster::block_on(Scan::plan(&Sst::new(&m, keys()), &plain, &spec)).unwrap();
    let reads = scan.reads();
    let blocks = &reads[0].blocks;
    let at = |b: &(u32, u32, _)| Handle {
        offset: reads[0].offset + u64::from(b.0),
        len: b.1,
    };
    let handles: Vec<Handle> = blocks.iter().map(at).collect();
    let (first, last) = (handles[0], handles[handles.len() - 1]);
    assert!(last.offset - first.offset - u64::from(first.len) > DEFAULT_GAP);
    let r = Rig::roomy(&bytes);
    let decode = |h: Handle, _: &[u8], out: &mut dyn Out| {
        let page = out.page(8, 0)?.page;
        page.copy_from_slice(&h.offset.to_le_bytes());
        Ok(())
    };
    let ask = |of: &[Handle]| {
        let before = r.gets();
        let pages = block_on(&r.time, r.obj.pages(DB, of, &decode)).unwrap();
        let offsets = of.iter().map(|h| h.offset.to_le_bytes());
        assert!(pages.iter().map(|p| &p[..]).eq(offsets));
        r.gets() - before
    };
    ask(&handles[1..handles.len() - 1]);
    assert_eq!(ask(&handles), 1);
    assert_eq!(ask(&handles), 0);
}

/// A key's only version is newer than the snapshot, and no key follows it: the section says so,
/// and its filter is not fetched to be told the same.
#[test]
fn a_key_past_every_partition_costs_no_read() {
    let (m, bytes) = build(&rows(40_000, 40), &[], large_opts());
    assert!(!m.row(DB).unwrap().is_small());
    let r = Rig::roomy(&bytes);
    let last = key(DB, b"k039999");
    assert_eq!(r.get(&m, &last, 4).unwrap(), Lookup::Absent);
    assert_eq!(r.gets(), 0);
    assert!(matches!(r.get(&m, &last, 5), Ok(Lookup::Found { .. })));
}

/// AC-32: `Cache::revoke` drops the database's pages and the next read decodes again from
/// NVMe; once its key is revoked too, a read is `Revoked` and keeps nothing.
#[test]
fn revoking_a_database_drops_its_pages_and_its_key_stops_every_read() {
    let keys = TestKeys::with_seed(7);
    let (m, bytes) = build_with(&keys, SST_ID, &rows(2000, 40), &[], opts(Codec::Lz4));
    let r = Rig::roomy(&bytes);
    let k = key(DB, b"k000777");
    let get = |k: &[u8]| block_on(&r.time, Sst::new(&m, &keys).get(&r.obj, k, 9));
    // A row in hand holds the page it lies in; one detached does not.
    let row = get(&k).unwrap();
    let want = row.clone().detached();
    assert_eq!(row, want);
    r.cache.revoke(DB);
    assert_eq!(r.cache.stats().page_bytes, 32 << 10, "the row's");
    drop(row);
    assert_eq!(r.cache.stats().page_bytes, 0, "zeroed once it is dropped");
    assert_eq!(get(&k).unwrap(), want);
    let report = r.cache.revoke(DB);
    assert!(report.unlinked_entries >= 2, "region and block pages");
    assert_eq!(r.cache.stats().page_bytes, 0, "freed (and zeroed) at once");
    let gets = r.gets();
    assert_eq!(get(&k).unwrap(), want, "decoded again");
    assert_eq!(r.gets(), gets, "from the sealed bytes on NVMe");

    r.cache.revoke(DB);
    keys.revoke(DB);
    assert!(matches!(get(&k), Err(Error::Revoked(DB))));
    assert!(matches!(get(&key(DB, b"k000001")), Err(Error::Revoked(DB))));
    assert_eq!(
        r.cache.stats().page_bytes,
        0,
        "a failed decode keeps nothing"
    );
    keys.grant(DB);
    assert_eq!(get(&k).unwrap(), want, "readable once the key is back");
}

/// AC-117: zstd misses decode on one context the cache keeps in a managed workspace between
/// them, and revoking the database drops (and zeroes) it with the database's pages.
#[test]
fn zstd_misses_share_a_kept_workspace_that_revocation_drops() {
    let (m, bytes) = build(&rows(6000, 40), &[], opts(Codec::Zstd));
    let r = Rig::roomy(&bytes);
    let plain = mem(&bytes);
    let check = |i: u32| {
        let k = key(DB, format!("k{i:06}").as_bytes());
        let want = pollster::block_on(Sst::new(&m, keys()).get(&plain, &k, 9)).unwrap();
        assert_eq!(r.get(&m, &k, 9).unwrap(), want);
    };
    assert_eq!(r.cache.stats().kept_workspaces, 0);
    let misses = r.cache.stats().misses;
    for i in (0..6000).step_by(397) {
        check(i);
    }
    let s = r.cache.stats();
    assert!(s.misses - misses >= 4, "several blocks missed");
    assert_eq!(
        s.kept_workspaces, 1,
        "one decode at a time: one workspace, reused"
    );
    r.cache.revoke(DB);
    let s = r.cache.stats();
    assert_eq!(
        (s.kept_workspaces, s.page_bytes),
        (0, 0),
        "dropped with the database's pages"
    );
    check(5);
    assert_eq!(r.cache.stats().kept_workspaces, 1, "set up afresh");
}

/// AC-32: with no managed pages left a read fails as `PagesExhausted`, a refusal of the moment,
/// not of the bytes: the sealed bytes stay on NVMe, and once pages are free the read succeeds
/// from them with no GET.
#[test]
fn exhausted_pages_refuse_the_read_without_condemning_the_bytes() {
    let (m, bytes) = build(&rows(2000, 40), &[], opts(Codec::None));
    let arena = 256 << 10;
    let r = Rig::new(
        &bytes,
        PageSettings {
            arena_bytes: arena,
            overflow_bytes: 0,
            span_bytes: 0,
            lock: PageLock::AllowUnlocked,
        },
    );
    let k = key(DB, b"k000100");
    let want = r.get(&m, &k, 9).unwrap().detached();
    r.cache.revoke(DB);
    assert_eq!(r.cache.stats().page_bytes, 0);
    // Another database's block takes every page, and its reader holds it.
    let fill = |_: Bytes, out: &mut PageSink<'_>| out.alloc(arena).map(|_| ());
    let held = block_on(&r.time, r.obj.read_decoded(99, 0, 64, &fill)).unwrap();
    let gets = r.gets();
    match r.get(&m, &k, 9).unwrap_err() {
        Error::Read(b) => assert!(matches!(
            b.downcast_ref::<BlobError>(),
            Some(BlobError::PagesExhausted)
        )),
        e => panic!("{e}"),
    }
    assert_eq!(r.cache.stats().refused, 0, "the bytes are not blamed");
    drop(held);
    r.cache.revoke(99);
    assert_eq!(r.get(&m, &k, 9).unwrap(), want, "pages are free again");
    assert_eq!(r.gets(), gets, "from the sealed bytes still on NVMe");
}

/// AC-32: damaged bytes are the reader's own error (checksum), and a damaged block is not kept.
#[test]
fn damaged_bytes_report_the_readers_error() {
    let (m, bytes) = build(&rows(2000, 40), &[], opts(Codec::Lz4));
    let k = key(DB, b"k000500");
    let plain = mem(&bytes);
    let sst = Sst::new(&m, keys());
    let mut bad = bytes.to_vec();
    assert!(m.row(DB).unwrap().is_small());
    let region = m.row(DB).unwrap().region();
    let at = region.offset as usize + 10;
    bad[at] ^= 1;
    let bad = Bytes::from(bad);
    let r = Rig::roomy(&bad);
    let e = r.get(&m, &k, 9);
    assert!(matches!(e, Err(Error::Checksum)), "{e:?}");
    assert!(r.cache.stats().refused >= 1);
    assert_eq!(r.cache.stats().page_bytes, 0, "nothing was kept");
    let gets = r.gets();
    assert!(matches!(r.get(&m, &k, 9), Err(Error::Checksum)));
    assert_eq!(
        r.gets(),
        gets + 1,
        "fetched again: the damaged bytes were not kept on NVMe"
    );
    assert!(pollster::block_on(sst.get(&plain, &k, 9)).is_ok());
}

/// AC-32: a large database's prefix filters and, without the manifest's copy of its section, the
/// section itself are read through the cache as through `Uncached`.
#[test]
fn a_large_database_without_its_manifest_extras_reads_through_the_cache() {
    let opts = WriterOptions {
        prefix_lens: vec![12],
        ..large_opts()
    };
    let (mut m, bytes) = build(&rows(40_000, 40), &[], opts);
    let i = m.dbs.iter().position(|r| r.db_id == DB).unwrap();
    assert!(!m.dbs[i].is_small());
    m.dbs[i].large = None;
    let r = Rig::roomy(&bytes);
    let plain = mem(&bytes);
    let sst = Sst::new(&m, keys());
    for rest in [&b"k0012"[..], b"k0399", b"x0000"] {
        let p = key(DB, rest);
        let cached = block_on(&r.time, sst.may_contain_prefix(&r.obj, &p)).unwrap();
        let want = pollster::block_on(sst.may_contain_prefix(&plain, &p)).unwrap();
        assert_eq!(cached, want, "{rest:?}");
        assert!(cached || rest[0] != b'k', "{rest:?}: no false negative");
    }
    let k = key(DB, b"k012345");
    let before = r.gets();
    let got = r.get(&m, &k, 9).unwrap();
    assert!(matches!(got, Lookup::Found { ts: 5, .. }));
    assert_eq!(got, pollster::block_on(sst.get(&plain, &k, 9)).unwrap());
    assert!(r.gets() > before);
}
