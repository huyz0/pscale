//! The real store: an [`object_store`] client as a [`Transport`]. `object_store` is built with
//! `aws-core` and `aws-lc-rs` only (OQ-42): SigV4 and TLS run in AWS-LC, and no MD5 or `ring`
//! code is compiled. Its own retries are off; [`crate::Blob`] retries, so every attempt is
//! budgeted and metered once.

use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use object_store::aws::{AmazonS3Builder, Checksum, S3ConditionalPut};
use object_store::path::Path;
use object_store::{
    ClientOptions, GetOptions, GetRange, ObjectStore, ObjectStoreExt, PutMode, PutOptions,
    PutPayload, RetryConfig, RetryError, UpdateVersion,
};

use crate::transport::Attempt;
use crate::{BlobError, ByteRange, ETag, Got, Head, ListPage, ObjectKey, PutCondition, Transport};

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
            .with_allow_http(self.allow_http)
            .with_conditional_put(S3ConditionalPut::ETagMatch)
            .with_checksum_algorithm(Checksum::CRC64NVME)
            .with_retry(RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            })
            .with_client_options(ClientOptions::new().with_connect_timeout(self.connect_timeout));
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

/// Any [`ObjectStore`] as a [`Transport`]: S3 in production, `object_store`'s in-memory store
/// in tests of this adapter.
#[derive(Clone, Debug)]
pub struct StoreTransport {
    store: Arc<dyn ObjectStore>,
}

impl StoreTransport {
    /// Wrap `store`. Its own retries should be off.
    pub fn new(store: Arc<dyn ObjectStore>) -> Self {
        Self { store }
    }
}

fn path(key: &ObjectKey) -> Result<Path, BlobError> {
    Path::parse(key.as_str()).map_err(|_| BlobError::InvalidKey(key.to_string()))
}

/// The HTTP status of the response that failed, when there was one.
fn status(err: &object_store::Error) -> Option<u16> {
    let mut source: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(e) = source {
        if let Some(retry) = e.downcast_ref::<RetryError>() {
            return retry.status().map(|s| s.as_u16());
        }
        source = e.source();
    }
    None
}

/// What an S3 status means. 429 and S3's `400 RequestTimeout` (the client sent its body too
/// slowly) are retried as AWS's SDKs retry them; `text` is the error with S3's code in it.
pub(crate) fn by_status(code: u16, text: &str) -> BlobError {
    match code {
        304 | 412 => BlobError::PreconditionFailed,
        404 => BlobError::NotFound,
        409 => BlobError::Conflict,
        416 => BlobError::RangeNotSatisfiable,
        429 | 503 => BlobError::SlowDown,
        400 if text.contains("RequestTimeout") => BlobError::Timeout,
        500..=599 => BlobError::Server(code),
        _ => BlobError::Refused(format!("{code}: {text}")),
    }
}

/// S3's answer, by status first: `object_store` folds 409 and 412 together for conditional
/// PUTs, and pscale must tell a lost race (412) from a collision to retry (409).
pub(crate) fn map_error(err: &object_store::Error) -> BlobError {
    use object_store::Error as E;
    if let Some(code) = status(err) {
        return by_status(code, &err.to_string());
    }
    match err {
        E::NotFound { .. } => BlobError::NotFound,
        E::AlreadyExists { .. } | E::Precondition { .. } | E::NotModified { .. } => {
            BlobError::PreconditionFailed
        }
        // The local stores' range check: no response, the same meaning as S3's 416.
        E::Generic { source, .. } if source.to_string().contains("Wanted range starting at") => {
            BlobError::RangeNotSatisfiable
        }
        E::Generic { .. } => BlobError::Network(err.to_string()),
        other => BlobError::Refused(other.to_string()),
    }
}

fn etag(tag: Option<String>) -> Result<ETag, BlobError> {
    tag.map(|t| ETag::new(&t))
        .ok_or_else(|| BlobError::Refused("the store returned no ETag".into()))
}

impl Transport for StoreTransport {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        let store = self.store.clone();
        let path = path(key);
        Box::pin(async move {
            let range = match range {
                ByteRange::Full => None,
                ByteRange::Span { offset, len } => {
                    Some(GetRange::Bounded(offset..offset + u64::from(len)))
                }
                ByteRange::Suffix(len) => Some(GetRange::Suffix(u64::from(len))),
            };
            let options = GetOptions {
                range,
                ..GetOptions::default()
            };
            let got = store
                .get_opts(&path?, options)
                .await
                .map_err(|e| map_error(&e))?;
            let (offset, object_len, tag) =
                (got.range.start, got.meta.size, got.meta.e_tag.clone());
            let bytes = got.bytes().await.map_err(|e| map_error(&e))?;
            Ok(Got {
                bytes,
                offset,
                object_len,
                etag: etag(tag)?,
            })
        })
    }

    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        let store = self.store.clone();
        let path = path(key);
        Box::pin(async move {
            let meta = store.head(&path?).await.map_err(|e| map_error(&e))?;
            Ok(Head {
                len: meta.size,
                etag: etag(meta.e_tag)?,
            })
        })
    }

    fn put(&self, key: &ObjectKey, body: Bytes, condition: PutCondition) -> Attempt<ETag> {
        let store = self.store.clone();
        let path = path(key);
        Box::pin(async move {
            let mode = match condition {
                PutCondition::None => PutMode::Overwrite,
                PutCondition::IfAbsent => PutMode::Create,
                PutCondition::IfMatch(tag) => PutMode::Update(UpdateVersion {
                    e_tag: Some(tag.0.to_string()),
                    version: None,
                }),
            };
            let options = PutOptions {
                mode,
                ..PutOptions::default()
            };
            let put = store
                .put_opts(&path?, PutPayload::from(body), options)
                .await
                .map_err(|e| map_error(&e))?;
            etag(put.e_tag)
        })
    }

    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        let store = self.store.clone();
        let path = path(key);
        Box::pin(async move {
            match store.delete(&path?).await {
                Ok(()) => Ok(()),
                Err(e) => match map_error(&e) {
                    BlobError::NotFound => Ok(()),
                    other => Err(other),
                },
            }
        })
    }

    /// At most one page, so one attempt is one request: the stream fetches its next page only
    /// when read past the first. A full page reports `truncated`, which may cost one empty LIST.
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        use futures_util::StreamExt;
        let store = self.store.clone();
        let prefix = Path::parse(prefix.trim_end_matches('/'))
            .map_err(|_| BlobError::InvalidKey(prefix.into()));
        let after = after.map(path).transpose();
        Box::pin(async move {
            let (prefix, after) = (prefix?, after?);
            let stream = match &after {
                Some(after) => store.list_with_offset(Some(&prefix), after),
                // LIST: inside the one LIST call site's transport.
                None => store.list(Some(&prefix)),
            };
            let mut stream = stream.take(crate::mem::LIST_PAGE);
            let mut keys = Vec::new();
            while let Some(meta) = stream.next().await {
                let meta = meta.map_err(|e| map_error(&e))?;
                keys.push(ObjectKey::new(meta.location.as_ref())?);
            }
            keys.sort();
            let truncated = keys.len() == crate::mem::LIST_PAGE;
            Ok(ListPage { keys, truncated })
        })
    }
}

#[cfg(test)]
mod tests;
