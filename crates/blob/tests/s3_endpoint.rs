//! The conformance suite and the client against a real S3 endpoint: RustFS locally
//! (`scripts/rustfs.sh`), or S3 itself. Runs only when `PSCALE_S3_ENDPOINT` names one, so the
//! gate never needs a network; `scripts/rustfs.sh` runs it and VERIFIED.md records the result.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobSettings, ByteRange, ObjectKey, Op, Priority, S3Config, TokioTimer, conformance,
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

fn prefix(name: &str) -> String {
    format!("pscale-blob-test/{}/{name}", std::process::id())
}

#[test]
fn real_endpoint_passes_conformance_and_the_client_meters_it() {
    let Some(config) = config() else { return };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let transport = Arc::new(config.connect().unwrap());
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
