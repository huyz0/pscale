//! AC-32 against a real object store: an SST written to S3 (RustFS locally through
//! `scripts/rustfs.sh`, or S3 itself) when `PSCALE_S3_ENDPOINT` names one, then opened and read
//! through `pscale-cache`'s managed pages, with GETs counted by the metered client. Returns at
//! once without the variable, so the gate never needs a network.

mod common;

use common::*;
use pscale_blob::{Blob, BlobSettings, ObjectKey, Op, Priority, S3Config, TokioTimer};
use pscale_cache::{Cache, CacheClass, CacheSettings, MemDevice, PageLock, PageSettings};
use pscale_sst::codec::Codec;
use pscale_sst::merge;
use pscale_sst::reader::{self, Lookup};
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::{Error, KeyRange, Kind, Sections, Sst, WriterOptions};
use std::sync::Arc;
use std::time::Duration;

fn config() -> Option<S3Config> {
    let endpoint = std::env::var("PSCALE_S3_ENDPOINT").ok()?;
    Some(S3Config {
        bucket: std::env::var("PSCALE_S3_BUCKET").unwrap_or_else(|_| "pscale".into()),
        region: std::env::var("PSCALE_S3_REGION").unwrap_or_else(|_| "us-east-1".into()),
        allow_http: endpoint.starts_with("http://"),
        endpoint: Some(endpoint),
        access_key_id: std::env::var("PSCALE_S3_ACCESS_KEY").ok(),
        secret_access_key: std::env::var("PSCALE_S3_SECRET_KEY").ok(),
        connect_timeout: Duration::from_secs(2),
    })
}

async fn scan<S: Sections>(sst: &Sst<'_>, src: &S) -> Vec<merge::Version> {
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let mut s = Scan::plan(sst, src, &spec).await.unwrap();
    let mut out = Vec::new();
    while let Some(blocks) = s.next_round(sst, src).await.unwrap() {
        for b in &blocks {
            merge::block_versions(b, &mut out).unwrap();
        }
    }
    out
}

fn rows(n: u32) -> Vec<Row> {
    (0..n)
        .map(|i| {
            let v = vec![(i % 251) as u8; 60];
            (key(DB, format!("k{i:06}").as_bytes()), 5, Kind::Put, v)
        })
        .collect()
}

#[test]
fn an_sst_on_a_real_endpoint_reads_through_managed_pages() {
    let Some(config) = config() else { return };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let keys = TestKeys::with_seed(11);
    let small = WriterOptions {
        codec: Codec::Lz4,
        ..WriterOptions::default()
    };
    let large = WriterOptions {
        index_partition: 300,
        filter_keys: 16,
        ..WriterOptions::default()
    };
    for (name, opts, n, cold) in [("small", small, 3000, 2), ("large", large, 40_000, 3)] {
        let (m, bytes) = build_with(&keys, SST_ID, &rows(n), &[], opts);
        assert_eq!(m.row(DB).unwrap().is_small(), cold == 2);
        rt.block_on(async {
            let blob = Blob::new(
                Arc::new(config.connect().unwrap()),
                Arc::new(TokioTimer::new()),
                BlobSettings::default(),
                1,
            );
            let name =
                ObjectKey::new(&format!("pscale-sst-test/{}/{name}", std::process::id())).unwrap();
            blob.put_if_absent(&name, bytes.clone(), Priority::Foreground)
                .await
                .unwrap();
            let settings = CacheSettings {
                ram_data_bytes: 8 << 20,
                ram_meta_bytes: 8 << 20,
                ram_shards: 4,
                pages: PageSettings {
                    arena_bytes: 16 << 20,
                    overflow_bytes: 16 << 20,
                    span_bytes: 0,
                    lock: PageLock::AllowUnlocked,
                },
                ..CacheSettings::default()
            };
            let new_cache = || {
                let dev = MemDevice::new(64 << 20);
                Cache::new(blob.clone(), Some(Arc::new(dev)), &settings).unwrap()
            };
            let plain = mem(&bytes);
            let sst = Sst::new(&m, &keys);

            // A cold full scan: the uncached scan's versions, one GET per range it reads.
            let cache = new_cache();
            let obj = cache.object(name.clone(), Some(bytes.len() as u64), CacheClass::Data);
            let counted = object(&bytes);
            let want = scan(&sst, &counted).await;
            let versions = scan(&sst, &obj).await;
            assert_eq!(versions, want, "{name}: scan");
            assert_eq!(versions.len(), n as usize);
            assert_eq!(
                blob.meter().count(Op::Get),
                counted.0.counts().ranges,
                "{name}: scan GETs"
            );

            // Point reads on a fresh cache, from the open on.
            let base = blob.meter().count(Op::Get);
            let gets = || blob.meter().count(Op::Get) - base;
            let cache = new_cache();
            let obj = cache.object(name.clone(), None, CacheClass::Data);
            let opened = reader::open(&obj, &keys, SST_ID).await.unwrap();
            assert_eq!(gets(), 1, "{name}: open is one suffix GET");
            assert_eq!(opened.object_len, bytes.len() as u64);
            let k = key(DB, b"k001234");
            let got = sst.get(&obj, &k, 9).await.unwrap();
            assert_eq!(gets(), 1 + cold, "{name}: a cold point read");
            assert_eq!(got, sst.get(&plain, &k, 9).await.unwrap());
            assert!(matches!(got, Lookup::Found { ts: 5, .. }));
            assert_eq!(sst.get(&obj, &k, 9).await.unwrap(), got);
            assert_eq!(gets(), 1 + cold, "{name}: a warm read makes no request");
            for i in (0..n).step_by(331) {
                let k = key(DB, format!("k{i:06}").as_bytes());
                assert_eq!(
                    sst.get(&obj, &k, 9).await.unwrap(),
                    sst.get(&plain, &k, 9).await.unwrap()
                );
            }

            assert!(cache.revoke(DB).unlinked_entries > 0);
            assert_eq!(cache.stats().page_bytes, 0);
            keys.revoke(DB);
            assert!(matches!(
                sst.get(&obj, &k, 9).await,
                Err(Error::Revoked(DB))
            ));
            keys.grant(DB);
            assert_eq!(sst.get(&obj, &k, 9).await.unwrap(), got);

            blob.delete(&name, Priority::Background).await.unwrap();
        });
    }
}
