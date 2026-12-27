//! The SST objects a folder writes and reads.

use bytes::Bytes;
use futures_util::future::try_join_all;
use pscale_blob::{Blob, BlobError, ByteRange, ObjectKey, Priority};
use pscale_bucket::store::{pack_key, sst_key};
use pscale_sst::RangeRead;

use crate::compact::{Output, Outputs};
use crate::error::FoldError;
use crate::record::sst_id;
use crate::tenure::Tenure;

/// An object of a bucket that its manifest may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Named {
    Sst(u128),
    /// Segments of search indexes.
    Pack(u128),
}

impl Named {
    pub(crate) fn key(self, bucket: u64) -> ObjectKey {
        match self {
            Named::Sst(id) => sst_key(bucket, id),
            Named::Pack(id) => pack_key(bucket, id),
        }
    }
}

/// PUTs an object no other writer's id can name. One that is there already is an earlier try of the
/// same bytes.
pub(crate) async fn put(
    blob: &Blob,
    tenure: &Tenure,
    bucket: u64,
    name: Named,
    object: Bytes,
) -> Result<(), FoldError> {
    tenure.check()?;
    let key = name.key(bucket);
    let put = blob.put_if_absent(&key, object, Priority::Background);
    match put.await {
        Ok(_) | Err(BlobError::PreconditionFailed) => tenure.check(),
        Err(e) => Err(e.into()),
    }
}

/// A compaction's outputs: each PUT as soon as it is finished.
pub(crate) struct Files<'a> {
    pub(crate) blob: &'a Blob,
    pub(crate) tenure: &'a Tenure,
    pub(crate) bucket: u64,
    pub(crate) base: u128,
    pub(crate) next: u32,
    pub(crate) most: u32,
}

impl Outputs for Files<'_> {
    type W = Vec<u8>;

    fn next(&mut self) -> pscale_sst::Result<(u128, Vec<u8>)> {
        if self.next == self.most {
            return Err(pscale_sst::Error::TooLarge(
                "a compaction with more outputs than its record says",
            ));
        }
        let id = sst_id(self.base, self.tenure.fence().term, self.next);
        self.next += 1;
        Ok((id, Vec::new()))
    }

    async fn store(&mut self, mut out: Output<Vec<u8>>) -> pscale_sst::Result<Output<Vec<u8>>> {
        let object = Bytes::from(std::mem::take(&mut out.sink));
        let name = Named::Sst(out.meta.sst_id);
        put(self.blob, self.tenure, self.bucket, name, object)
            .await
            .map_err(|e| pscale_sst::Error::Read(Box::new(e)))?;
        Ok(out)
    }
}

/// An SST read past the cache: a compaction reads each block once.
pub(crate) struct Object {
    pub(crate) blob: Blob,
    pub(crate) key: ObjectKey,
}

impl RangeRead for Object {
    type Error = BlobError;

    async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, BlobError> {
        let range = ByteRange::Span { offset, len };
        let got = self.blob.get(&self.key, range, Priority::Background).await;
        Ok(got?.bytes)
    }

    async fn read_suffix(&self, len: u32) -> Result<Bytes, BlobError> {
        let range = ByteRange::Suffix(len);
        let got = self.blob.get(&self.key, range, Priority::Background).await;
        Ok(got?.bytes)
    }

    async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, BlobError> {
        try_join_all(ranges.iter().map(|&(o, n)| self.read_range(o, n))).await
    }
}
