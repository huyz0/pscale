//! GCS as a backend: the [`StoreTransport`] over `object_store`'s GCS client, with generation
//! preconditions for conditional writes (`ifGenerationMatch=0` to create, `=<generation>` to
//! replace). Built with `gcp-base` and `aws-lc-rs` only (OQ-42): the service account's RS256
//! token signing and TLS run in AWS-LC.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use object_store::gcp::GoogleCloudStorageBuilder;
use object_store::{ClientOptions, RetryConfig};

use crate::BlobError;
use crate::store::{StoreTransport, Versioning};

/// Where the bucket is and how to authenticate. The service account key never reaches a log:
/// `Debug` redacts it.
#[derive(Clone, Default)]
pub struct GcsConfig {
    /// The bucket.
    pub bucket: String,
    /// A non-Google endpoint such as an emulator's `http://127.0.0.1:4443`; `None` for GCS.
    pub base_url: Option<String>,
    /// A service account key (JSON); `None` uses the instance's service account.
    pub service_account_key: Option<String>,
    /// Send unauthenticated requests: for a local emulator only.
    pub anonymous: bool,
    /// Connect timeout for a new connection.
    pub connect_timeout: Duration,
}

impl fmt::Debug for GcsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GcsConfig")
            .field("bucket", &self.bucket)
            .field("base_url", &self.base_url)
            .field(
                "service_account_key",
                &self.service_account_key.as_ref().map(|_| "<redacted>"),
            )
            .field("anonymous", &self.anonymous)
            .finish()
    }
}

impl GcsConfig {
    /// The client for this configuration: no retries of its own, and generation preconditions
    /// for conditional PUTs. GCS checks each upload's MD5 and CRC32C itself; no client checksum
    /// header is sent (OQ-47).
    pub fn connect(&self) -> Result<StoreTransport, BlobError> {
        if self.bucket.is_empty() {
            return Err(BlobError::Refused("no bucket configured".into()));
        }
        let mut options = ClientOptions::new().with_connect_timeout(self.connect_timeout);
        if self
            .base_url
            .as_deref()
            .is_some_and(|u| u.starts_with("http://"))
        {
            options = options.with_allow_http(true);
        }
        let mut b = GoogleCloudStorageBuilder::new()
            .with_bucket_name(&self.bucket)
            .with_skip_signature(self.anonymous)
            // One DELETE per object (XML API), as `Blob::delete` meters it: never the JSON batch.
            .with_disable_bulk_delete(true)
            .with_retry(RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            })
            .with_client_options(options);
        if let Some(url) = &self.base_url {
            b = b.with_base_url(url);
        }
        if let Some(key) = &self.service_account_key {
            b = b.with_service_account_key(key);
        }
        let store = b.build().map_err(|e| BlobError::Refused(e.to_string()))?;
        Ok(StoreTransport::with_versioning(
            Arc::new(store),
            Versioning::Generation,
        ))
    }
}
