//! One request, one attempt: the seam between the client's policy (metering, budgets, retries,
//! hedging) and whatever answers it, the real S3 or the in-process fake.

use bytes::Bytes;
use futures_util::future::BoxFuture;

use crate::{BlobError, ByteRange, Got, Head, ListPage, ObjectKey, PutCondition};

/// The result of one attempt.
pub type Attempt<T> = BoxFuture<'static, Result<T, BlobError>>;

/// A single attempt at each object-store call. No retries, no metering, no budget: those are
/// [`crate::Blob`]'s, so they behave the same over every transport.
pub trait Transport: Send + Sync + 'static {
    /// GET `range` of `key`.
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got>;
    /// HEAD `key`.
    fn head(&self, key: &ObjectKey) -> Attempt<Head>;
    /// PUT `body` at `key` under `condition`, returning the new version.
    fn put(&self, key: &ObjectKey, body: Bytes, condition: PutCondition)
    -> Attempt<crate::Version>;
    /// DELETE `key`; deleting a missing key succeeds, as on S3.
    fn delete(&self, key: &ObjectKey) -> Attempt<()>;
    /// One page of at most 1,000 keys under `prefix`, strictly after `after` when given.
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage>;
}
