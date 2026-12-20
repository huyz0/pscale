//! S3 as a backend: the [`StoreTransport`] over `object_store`'s S3 client. `object_store` is
//! built with `aws-core` and `aws-lc-rs` only (OQ-42): SigV4 and TLS run in AWS-LC, and no MD5
//! or `ring` code is compiled.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use object_store::aws::{AmazonS3Builder, Checksum, S3ConditionalPut};
use object_store::{ClientOptions, RetryConfig};

use crate::BlobError;
use crate::store::StoreTransport;

/// Where the bucket is and how to sign for it. Secrets never reach a log: `Debug` redacts them.
#[derive(Clone, Default)]
pub struct S3Config {
    /// The bucket.
    pub bucket: String,
    /// The region, `us-east-1` for RustFS.
    pub region: String,
    /// A non-AWS endpoint such as RustFS's `http://127.0.0.1:9000`; `None` for AWS.
    pub endpoint: Option<String>,
    /// Allow plain HTTP, for a local emulator only.
    pub allow_http: bool,
    /// Static credentials; `None` uses the instance's role.
    pub access_key_id: Option<String>,
    /// The secret for `access_key_id`.
    pub secret_access_key: Option<String>,
    /// Connect timeout for a new connection.
    pub connect_timeout: Duration,
}

impl fmt::Debug for S3Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Config")
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("allow_http", &self.allow_http)
            .field(
                "access_key_id",
                &self.access_key_id.as_ref().map(|_| "<set>"),
            )
            .field(
                "secret_access_key",
                &self.secret_access_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl S3Config {
    /// The client for this configuration: no retries of its own, `If-Match` conditional PUTs,
    /// and a CRC64-NVME checksum on every PUT, which S3 verifies before it stores the object.
    pub fn connect(&self) -> Result<StoreTransport, BlobError> {
        if self.bucket.is_empty() {
            return Err(BlobError::Refused("no bucket configured".into()));
        }
        let mut b = AmazonS3Builder::new()
            .with_bucket_name(&self.bucket)
            .with_region(&self.region)
            .with_conditional_put(S3ConditionalPut::ETagMatch)
            .with_checksum_algorithm(Checksum::CRC64NVME)
            .with_retry(RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            })
            // One `ClientOptions` carries every client setting: `with_client_options` replaces any set
            // before it, `allow_http` included.
            .with_client_options(
                ClientOptions::new()
                    .with_connect_timeout(self.connect_timeout)
                    .with_allow_http(self.allow_http),
            );
        if let Some(endpoint) = &self.endpoint {
            b = b.with_endpoint(endpoint);
        }
        if let (Some(id), Some(secret)) = (&self.access_key_id, &self.secret_access_key) {
            b = b.with_access_key_id(id).with_secret_access_key(secret);
        }
        let store = b.build().map_err(|e| BlobError::Refused(e.to_string()))?;
        Ok(StoreTransport::new(Arc::new(store)))
    }
}
