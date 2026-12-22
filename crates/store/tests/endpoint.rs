//! AC-138: a store whose files are in a real object store: S3 (RustFS through
//! `scripts/rustfs.sh`, or S3 itself) when `PSCALE_S3_ENDPOINT` names one, GCS
//! (`scripts/gcs-emulator.py` through `scripts/gcs.sh`, or GCS itself) when `PSCALE_GCS_BUCKET`
//! does. Each test returns at once without its variable, so the gate never needs a network.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::collections::BTreeMap;
use std::env::var;
use std::ops::Bound::{Excluded, Included};
use std::sync::Arc;
use std::time::Duration;

use cell::{Cell, small};
use common::{begin, key, run};
use pscale_blob::{GcsConfig, Op, S3Config, Transport};
use pscale_sim::Entropy;
use pscale_store::{Chunk, Store};
use pscale_txn::{Isolation::ReadCommitted, Layout};

const TIMEOUT: Duration = Duration::from_secs(2);
const ROWS: u64 = 400;

#[test]
fn a_store_over_s3_survives_its_process() {
    let Ok(endpoint) = var("PSCALE_S3_ENDPOINT") else {
        return;
    };
    let config = S3Config {
        bucket: var("PSCALE_S3_BUCKET").unwrap_or_else(|_| "pscale".into()),
        region: var("PSCALE_S3_REGION").unwrap_or_else(|_| "us-east-1".into()),
        allow_http: endpoint.starts_with("http://"),
        endpoint: Some(endpoint),
        access_key_id: var("PSCALE_S3_ACCESS_KEY").ok(),
        secret_access_key: var("PSCALE_S3_SECRET_KEY").ok(),
        connect_timeout: TIMEOUT,
    };
    exercise(|| Arc::new(config.connect().unwrap()));
}

#[test]
fn a_store_over_gcs_survives_its_process() {
    let Ok(bucket) = var("PSCALE_GCS_BUCKET") else {
        return;
    };
    let base_url = var("PSCALE_GCS_BASE_URL").ok();
    let config = GcsConfig {
        bucket,
        anonymous: base_url.is_some(),
        base_url,
        service_account_key: var("PSCALE_GCS_SERVICE_ACCOUNT_KEY").ok(),
        connect_timeout: TIMEOUT,
    };
    exercise(|| Arc::new(config.connect().unwrap()));
}

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

async fn all(s: &Store) -> Model {
    let t = begin(s, ReadCommitted);
    let (view, mut chunk, mut rows) = (t.view().unwrap(), Chunk::new(), Model::new());
    loop {
        let range = (Included(&key("")[..]), Excluded(&key("~")[..]));
        t.scan(view, range.0, range.1, &mut chunk).await.unwrap();
        rows.extend((0..chunk.len()).map(|i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec())));
        if !chunk.more() {
            return rows;
        }
    }
}

/// Writes, folds and compacts over several processes, each reading every row; then a last one
/// reads single rows, and deletes the files that were replaced.
fn exercise(connect: impl FnOnce() -> Arc<dyn Transport>) {
    run(async {
        let mut cell = Cell::default();
        cell.endpoint = Some(connect());
        // Its objects are named by its bucket: another run's do not meet these.
        cell.layout = Layout::one(std::process::id().into());
        let (mut rng, mut model) = (Entropy::new(11), Model::new());
        let mut requests = [0; 4];
        for _ in 0..3 {
            let s = cell.open(small());
            assert!(all(&s).await == model, "the last process's rows");
            for _ in 0..4 {
                let t = begin(&s, ReadCommitted);
                for _ in 0..100 {
                    let k = key(&format!("{:04}", rng.below(ROWS)));
                    if rng.chance(0.2) {
                        t.write(&k, None).unwrap();
                        model.remove(&k);
                    } else {
                        let v = rng.next_u64().to_string().repeat(4).into_bytes();
                        t.write(&k, Some(&v)).unwrap();
                        model.insert(k, v);
                    }
                }
                t.commit().await.unwrap();
                cell.clock.jump(Duration::from_secs(16 * 60));
                s.maintain().await.unwrap();
                assert_eq!(s.memory_bytes().unwrap(), 0, "every row is in files");
                assert!(all(&s).await == model, "after a fold");
            }
            let t = begin(&s, ReadCommitted);
            let view = t.view().unwrap();
            for i in 0..ROWS {
                let k = key(&format!("{i:04}"));
                let got = t.read(view, &k, |v| v.map(<[u8]>::to_vec)).await.unwrap();
                assert_eq!(got.as_ref(), model.get(&k));
            }
            // No snapshot is as old as the files that later ones replaced.
            drop(t);
            cell.clock.jump(Duration::from_secs(2 * 3600));
            s.maintain().await.unwrap();
            assert!(all(&s).await == model, "after the old files went");
            let meter = cell.blob.as_ref().unwrap().meter();
            for (n, op) in [Op::Get, Op::Put, Op::Delete, Op::List].iter().enumerate() {
                requests[n] += meter.count(*op);
            }
        }
        assert!(requests[..3].iter().all(|n| *n > 0), "{requests:?}");
        assert_eq!(requests[3], 0, "no LIST");
    });
}
