//! Where manifests live: the seam between a bucket and its cell's metadata (decision OQ-58).
//! With an object store each manifest is one object replaced by `If-Match`; a cell without one
//! keeps them elsewhere (OQ-60). A version is opaque to all but the store that gave it.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use pscale_blob::{Blob, BlobError, ByteRange, ObjectKey, Priority, Version};
use pscale_crypto::sha256;

use crate::manifest::MAX_BYTES;

/// Why a store call failed: with nothing written.
#[derive(Clone, Debug)]
pub struct StoreError(pub Arc<dyn std::error::Error + Send + Sync>);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for StoreError {}

/// What a conditional write did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Swap {
    /// It took effect.
    Done(Version),
    /// The version there is another: nothing written.
    Refused,
    /// It may or may not have taken effect, and may still.
    Unknown,
}

/// Loads and conditionally replaces manifests, as bytes.
pub trait ManifestStore: Send + Sync {
    /// The bucket's manifest and its version, if it has one: at most one byte more than
    /// [`MAX_BYTES`] of an object that is larger.
    fn load(&self, bucket: u64) -> BoxFuture<'_, Result<Option<(Bytes, Version)>, StoreError>>;

    /// Replaces the version `expect` (none: no manifest yet) by `bytes`.
    fn swap(
        &self,
        bucket: u64,
        expect: Option<Version>,
        bytes: Bytes,
    ) -> BoxFuture<'_, Result<Swap, StoreError>>;
}

/// Manifests as objects.
#[derive(Clone)]
pub struct ObjectManifests(Blob);

impl ObjectManifests {
    /// Manifests in the cell's object store.
    pub fn new(blob: Blob) -> Self {
        Self(blob)
    }
}

/// The object of `bucket`'s manifest: derived, never listed. The leading hash spreads the
/// cell's buckets over the store's partitions.
pub fn manifest_key(bucket: u64) -> ObjectKey {
    let h = sha256(&bucket.to_be_bytes())[0];
    ObjectKey::new(&format!("{h:02x}/manifest/{bucket}")).expect("a valid key")
}

/// The object that says a node keeps `bucket` in this store. It is written before anything is
/// stored, and nothing reads it: that it can be written shows that the store is there.
pub fn claim_key(bucket: u64) -> ObjectKey {
    let h = sha256(&bucket.to_be_bytes())[0];
    ObjectKey::new(&format!("{h:02x}/claim/{bucket}")).expect("a valid key")
}

/// The object of the pack `id` of `bucket`: segments of its search indexes.
pub fn pack_key(bucket: u64, id: u128) -> ObjectKey {
    let key = format!("{:02x}/search/{bucket}/{id:032x}", id >> 120);
    ObjectKey::new(&key).expect("a valid key")
}

/// The object of SST `id` of `bucket`. The id is a hash already: its first byte spreads.
pub fn sst_key(bucket: u64, id: u128) -> ObjectKey {
    ObjectKey::new(&format!("{:02x}/sst/{bucket}/{id:032x}", id >> 120)).expect("a valid key")
}

fn failed(e: BlobError) -> StoreError {
    StoreError(Arc::new(e))
}

impl ManifestStore for ObjectManifests {
    fn load(&self, bucket: u64) -> BoxFuture<'_, Result<Option<(Bytes, Version)>, StoreError>> {
        Box::pin(async move {
            let key = manifest_key(bucket);
            // One byte past the most a manifest may be is enough to refuse it.
            let range = ByteRange::Span {
                offset: 0,
                len: MAX_BYTES as u32 + 1,
            };
            match self.0.get(&key, range, Priority::Foreground).await {
                Ok(got) => Ok(Some((got.bytes, got.version))),
                Err(BlobError::NotFound) => Ok(None),
                // An empty object: no manifest, but not the absence of one.
                Err(BlobError::RangeNotSatisfiable) => {
                    let head = self.0.head(&key, Priority::Foreground).await;
                    head.map(|h| Some((Bytes::new(), h.version)))
                        .map_err(failed)
                }
                Err(e) => Err(failed(e)),
            }
        })
    }

    fn swap(
        &self,
        bucket: u64,
        expect: Option<Version>,
        bytes: Bytes,
    ) -> BoxFuture<'_, Result<Swap, StoreError>> {
        Box::pin(async move {
            let (key, prio) = (manifest_key(bucket), Priority::Background);
            let put = match expect {
                None => self.0.put_if_absent(&key, bytes, prio).await,
                Some(version) => self.0.put_if_match(&key, bytes, version, prio).await,
            };
            match put {
                Ok(version) => Ok(Swap::Done(version)),
                Err(BlobError::PreconditionFailed) => Ok(Swap::Refused),
                Err(BlobError::Ambiguous) => Ok(Swap::Unknown),
                Err(e) => Err(failed(e)),
            }
        })
    }
}
