//! The range-read boundary: the reader asks for byte ranges of one immutable object and never
//! sees S3, the cache or a file. `pscale-cache`'s object handle implements [`RangeRead`]; tests
//! use [`MemObject`] and count requests with [`Counting`].

use bytes::Bytes;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

/// Reads byte ranges of one immutable object.
pub trait RangeRead: Sync {
    /// What a failed read returns.
    type Error: std::error::Error + Send + Sync + 'static;

    /// `len` bytes at `offset`.
    fn read_range(
        &self,
        offset: u64,
        len: u32,
    ) -> impl Future<Output = Result<Bytes, Self::Error>> + Send;

    /// The last `len` bytes, or the whole object if it is shorter.
    fn read_suffix(&self, len: u32) -> impl Future<Output = Result<Bytes, Self::Error>> + Send;

    /// Several ranges in one round. Required, so an implementation decides how they run: a
    /// real one issues them in parallel, since a scan's round is one round trip only then.
    fn read_ranges(
        &self,
        ranges: &[(u64, u32)],
    ) -> impl Future<Output = Result<Vec<Bytes>, Self::Error>> + Send;
}

/// A read past the end of an in-memory object.
#[derive(Debug)]
pub struct OutOfBounds;

impl std::fmt::Display for OutOfBounds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("range past the end of the object")
    }
}

impl std::error::Error for OutOfBounds {}

/// An object held in memory.
#[derive(Clone, Debug)]
pub struct MemObject(pub Bytes);

impl RangeRead for MemObject {
    type Error = OutOfBounds;

    async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, OutOfBounds> {
        let start = usize::try_from(offset).map_err(|_| OutOfBounds)?;
        let end = start
            .checked_add(len as usize)
            .filter(|&e| e <= self.0.len())
            .ok_or(OutOfBounds)?;
        Ok(self.0.slice(start..end))
    }

    async fn read_suffix(&self, len: u32) -> Result<Bytes, OutOfBounds> {
        let n = self.0.len().min(len as usize);
        Ok(self.0.slice(self.0.len() - n..))
    }

    async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, OutOfBounds> {
        let mut out = Vec::with_capacity(ranges.len());
        for &(o, l) in ranges {
            out.push(self.read_range(o, l).await?);
        }
        Ok(out)
    }
}

/// Counts what a reader asks of `R`: calls (each one a round trip), ranges and bytes.
#[derive(Debug, Default)]
pub struct Counting<R> {
    inner: R,
    rounds: AtomicU64,
    ranges: AtomicU64,
    bytes: AtomicU64,
    largest: AtomicU64,
    widest: AtomicU64,
}

/// A snapshot of [`Counting`]'s counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Calls, each one sequential round.
    pub rounds: u64,
    /// Ranges requested.
    pub ranges: u64,
    /// Bytes requested.
    pub bytes: u64,
    /// The largest single range, in bytes.
    pub largest: u64,
    /// The most ranges in one call.
    pub widest: u64,
}

impl<R> Counting<R> {
    /// Wraps `inner` with zeroed counters.
    pub fn new(inner: R) -> Self {
        Counting {
            inner,
            rounds: AtomicU64::new(0),
            ranges: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            largest: AtomicU64::new(0),
            widest: AtomicU64::new(0),
        }
    }

    /// The counters so far.
    pub fn counts(&self) -> Counts {
        Counts {
            rounds: self.rounds.load(Ordering::Relaxed),
            ranges: self.ranges.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            largest: self.largest.load(Ordering::Relaxed),
            widest: self.widest.load(Ordering::Relaxed),
        }
    }

    /// Zeroes the counters.
    pub fn reset(&self) {
        for c in [
            &self.rounds,
            &self.ranges,
            &self.bytes,
            &self.largest,
            &self.widest,
        ] {
            c.store(0, Ordering::Relaxed);
        }
    }

    fn note(&self, lens: impl Iterator<Item = u64>) {
        self.rounds.fetch_add(1, Ordering::Relaxed);
        let mut n = 0;
        for l in lens {
            n += 1;
            self.bytes.fetch_add(l, Ordering::Relaxed);
            self.largest.fetch_max(l, Ordering::Relaxed);
        }
        self.ranges.fetch_add(n, Ordering::Relaxed);
        self.widest.fetch_max(n, Ordering::Relaxed);
    }
}

impl<R: RangeRead> RangeRead for Counting<R> {
    type Error = R::Error;

    async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, R::Error> {
        self.note(std::iter::once(u64::from(len)));
        self.inner.read_range(offset, len).await
    }

    async fn read_suffix(&self, len: u32) -> Result<Bytes, R::Error> {
        self.note(std::iter::once(u64::from(len)));
        self.inner.read_suffix(len).await
    }

    async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, R::Error> {
        self.note(ranges.iter().map(|r| u64::from(r.1)));
        let mut out = Vec::with_capacity(ranges.len());
        for &(o, l) in ranges {
            out.push(self.inner.read_range(o, l).await?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_objects_serve_ranges_and_suffixes_and_counting_counts() {
        let obj = Counting::new(MemObject(Bytes::from_static(b"0123456789")));
        pollster::block_on(async {
            assert_eq!(obj.read_range(2, 3).await.unwrap(), &b"234"[..]);
            assert!(obj.read_range(8, 3).await.is_err());
            assert!(obj.read_range(u64::MAX, 1).await.is_err());
            assert_eq!(obj.read_suffix(4).await.unwrap(), &b"6789"[..]);
            assert_eq!(obj.read_suffix(40).await.unwrap().len(), 10);
            let v = obj.read_ranges(&[(0, 1), (9, 1)]).await.unwrap();
            assert_eq!(v, vec![Bytes::from_static(b"0"), Bytes::from_static(b"9")]);
            let plain = MemObject(Bytes::from_static(b"ab"));
            assert_eq!(plain.read_ranges(&[(1, 1)]).await.unwrap()[0], &b"b"[..]);
        });
        let c = obj.counts();
        assert_eq!(
            (c.rounds, c.ranges, c.bytes, c.largest, c.widest),
            (6, 7, 53, 40, 2)
        );
        obj.reset();
        assert_eq!(obj.counts(), Counts::default());
        assert!(OutOfBounds.to_string().contains("past the end"));
    }
}
