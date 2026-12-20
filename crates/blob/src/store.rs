//! Any [`object_store`] client as a [`Transport`]: the one adapter S3 and GCS share. Its own
//! retries are off; [`crate::Blob`] retries, so every attempt is budgeted and metered once.
//! Statuses map to [`BlobError`] here, the same for both backends, and a compare-and-swap names
//! each backend's own version: S3's ETag, GCS's generation.

use std::error::Error as StdError;
use std::sync::Arc;

use bytes::Bytes;
use object_store::path::Path;
use object_store::{
    GetOptions, GetRange, ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload, RetryError,
    UpdateVersion,
};

use crate::transport::Attempt;
use crate::{
    BlobError, ByteRange, Got, Head, ListPage, ObjectKey, PutCondition, Transport, Version,
};

/// How a backend names an object's version, which is what a compare-and-swap names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versioning {
    /// The ETag (S3, and `object_store`'s in-memory store).
    ETag,
    /// The generation (GCS): `ifGenerationMatch` takes it, not the ETag.
    Generation,
}

/// Any [`ObjectStore`] as a [`Transport`]: S3 or GCS in production, `object_store`'s in-memory
/// store in tests of this adapter.
#[derive(Clone, Debug)]
pub struct StoreTransport {
    store: Arc<dyn ObjectStore>,
    versioning: Versioning,
}

impl StoreTransport {
    /// Wrap `store`, whose versions are ETags. Its own retries should be off.
    pub fn new(store: Arc<dyn ObjectStore>) -> Self {
        Self::with_versioning(store, Versioning::ETag)
    }

    /// Wrap `store`, whose versions are named as `versioning` says.
    pub fn with_versioning(store: Arc<dyn ObjectStore>, versioning: Versioning) -> Self {
        Self { store, versioning }
    }

    fn version(
        &self,
        e_tag: Option<String>,
        version: Option<String>,
    ) -> Result<Version, BlobError> {
        let token = match self.versioning {
            Versioning::ETag => e_tag,
            Versioning::Generation => version,
        };
        token
            .map(|t| Version::new(&t))
            .ok_or_else(|| BlobError::Refused("the store returned no version".into()))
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

/// What a status means, on S3 and GCS alike. 429 (GCS's rate limit) and S3's
/// `400 RequestTimeout` (the client sent its body too slowly) are retried as both vendors'
/// SDKs retry them, and so is 408 (GCS's request timeout); `text` is the error with the code.
pub(crate) fn by_status(code: u16, text: &str) -> BlobError {
    match code {
        304 | 412 => BlobError::PreconditionFailed,
        404 => BlobError::NotFound,
        409 => BlobError::Conflict,
        416 => BlobError::RangeNotSatisfiable,
        429 | 503 => BlobError::SlowDown,
        408 => BlobError::Timeout,
        400 if text.contains("RequestTimeout") => BlobError::Timeout,
        500..=599 => BlobError::Server(code),
        _ => BlobError::Refused(format!("{code}: {text}")),
    }
}

/// A PUT's error under the transport contract: S3 answers a compare-and-swap (`cas`) on a
/// missing object with 404, GCS with 412, and the contract is 412 for both.
pub(crate) fn put_error(err: BlobError, cas: bool) -> BlobError {
    match err {
        BlobError::NotFound if cas => BlobError::PreconditionFailed,
        other => other,
    }
}

/// The store's answer, by status first: `object_store` folds 409 and 412 together for conditional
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

impl Transport for StoreTransport {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        let this = self.clone();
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
            let (offset, object_len) = (got.range.start, got.meta.size);
            let version = this.version(got.meta.e_tag.clone(), got.meta.version.clone())?;
            let bytes = got.bytes().await.map_err(|e| map_error(&e))?;
            Ok(Got {
                bytes,
                offset,
                object_len,
                version,
            })
        })
    }

    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        let this = self.clone();
        let path = path(key);
        Box::pin(async move {
            let meta = this.store.head(&path?).await.map_err(|e| map_error(&e))?;
            Ok(Head {
                len: meta.size,
                version: this.version(meta.e_tag, meta.version)?,
            })
        })
    }

    fn put(&self, key: &ObjectKey, body: Bytes, condition: PutCondition) -> Attempt<Version> {
        let this = self.clone();
        let path = path(key);
        Box::pin(async move {
            let cas = matches!(condition, PutCondition::IfMatch(_));
            let mode = match condition {
                PutCondition::None => PutMode::Overwrite,
                PutCondition::IfAbsent => PutMode::Create,
                PutCondition::IfMatch(v) => PutMode::Update(match this.versioning {
                    Versioning::ETag => UpdateVersion {
                        e_tag: Some(v.0.to_string()),
                        version: None,
                    },
                    Versioning::Generation => UpdateVersion {
                        e_tag: None,
                        version: Some(v.0.to_string()),
                    },
                }),
            };
            let options = PutOptions {
                mode,
                ..PutOptions::default()
            };
            let put = match this
                .store
                .put_opts(&path?, PutPayload::from(body), options)
                .await
            {
                Ok(put) => put,
                Err(e) => return Err(put_error(map_error(&e), cas)),
            };
            this.version(put.e_tag, put.version)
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
