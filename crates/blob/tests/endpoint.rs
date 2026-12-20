//! The conformance suite and the client against real endpoints: S3 (RustFS locally through
//! `scripts/rustfs.sh`, or S3 itself) when `PSCALE_S3_ENDPOINT` names one, and GCS
//! (`scripts/gcs-emulator.py` through `scripts/gcs.sh`, or GCS itself) when `PSCALE_GCS_BUCKET` does. Each test
//! returns at once without its variable, so the gate never needs a network.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobSettings, ByteRange, GcsConfig, ObjectKey, Op, Priority, S3Config, StoreTransport,
    TokioTimer, conformance,
};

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

fn gcs_config() -> Option<GcsConfig> {
    let bucket = std::env::var("PSCALE_GCS_BUCKET").ok()?;
    let base_url = std::env::var("PSCALE_GCS_BASE_URL").ok();
    Some(GcsConfig {
        bucket,
        anonymous: base_url.is_some(),
        base_url,
        service_account_key: std::env::var("PSCALE_GCS_SERVICE_ACCOUNT_KEY").ok(),
        connect_timeout: Duration::from_secs(2),
    })
}

fn prefix(name: &str) -> String {
    format!("pscale-blob-test/{}/{name}", std::process::id())
}

#[test]
fn real_endpoint_passes_conformance_and_the_client_meters_it() {
    let Some(config) = config() else { return };
    exercise(|| config.connect().unwrap());
}

#[test]
fn gcs_endpoint_passes_conformance_and_the_client_meters_it() {
    let Some(config) = gcs_config() else { return };
    exercise(|| config.connect().unwrap());
}

/// The conformance cases, then a 1 MiB create, a ranged and a suffix GET and a delete through
/// the client, with the meter counting each request once.
fn exercise(connect: impl FnOnce() -> StoreTransport) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let transport = Arc::new(connect());
        for (name, outcome) in conformance::run(&*transport, &prefix("conformance")).await {
            assert_eq!(outcome, Ok(()), "{name}");
        }
        let blob = Blob::new(
            transport,
            Arc::new(TokioTimer::new()),
            BlobSettings::default(),
            1,
        );
        let key = ObjectKey::new(&format!("{}/sst", prefix("client"))).unwrap();
        let body = Bytes::from(
            (0..(1u32 << 20))
                .map(|i| (i % 251) as u8)
                .collect::<Vec<_>>(),
        );
        let tag = blob
            .put_if_absent(&key, body.clone(), Priority::Foreground)
            .await
            .unwrap();
        let got = blob
            .get(
                &key,
                ByteRange::span(32 << 10, 32 << 10).unwrap(),
                Priority::Foreground,
            )
            .await
            .unwrap();
        assert_eq!(
            (got.bytes, got.version),
            (body.slice(32 << 10..64 << 10), tag)
        );
        let tail = blob
            .get(&key, ByteRange::suffix(4096).unwrap(), Priority::Foreground)
            .await
            .unwrap();
        assert_eq!((tail.offset, tail.object_len), ((1 << 20) - 4096, 1 << 20));
        blob.delete(&key, Priority::Background).await.unwrap();
        let m = blob.meter();
        assert_eq!(
            (m.count(Op::Put), m.count(Op::Get), m.count(Op::Delete)),
            (1, 2, 1)
        );
    });
}
