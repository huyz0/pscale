//! Keys, ranges, conditions and results: the vocabulary every transport shares.

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;

use crate::BlobError;

/// The key of one object. Cheap to clone; never empty, at most 1,024 bytes, no leading `/`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectKey(Arc<str>);

/// S3's own limit on a key's length in bytes.
pub const MAX_KEY_LEN: usize = 1024;

impl ObjectKey {
    /// Whether `other` is the same key: at once where one is a clone of the other.
    #[inline]
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self == other
    }

    /// A key, refused when it is empty, longer than [`MAX_KEY_LEN`], starts with `/` or holds a
    /// `//` or `..` segment that would name a different object under a path-normalising store.
    pub fn new(key: &str) -> Result<Self, BlobError> {
        let bad = key.is_empty()
            || key.len() > MAX_KEY_LEN
            || key.starts_with('/')
            || key.ends_with('/')
            || key.contains("//")
            || key.split('/').any(|seg| seg == "." || seg == "..");
        if bad {
            return Err(BlobError::InvalidKey(key.to_owned()));
        }
        Ok(Self(Arc::from(key)))
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which bytes of an object a GET asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteRange {
    /// The whole object.
    Full,
    /// `len` bytes from `offset`, clamped at the object's end as S3 does; `len` is never 0.
    Span {
        /// First byte.
        offset: u64,
        /// Bytes asked for.
        len: u32,
    },
    /// The last `len` bytes, or the whole object when it is shorter; `len` is never 0.
    Suffix(u32),
}

impl ByteRange {
    /// `len` bytes from `offset`; a zero length is refused, because S3 has no empty range.
    pub fn span(offset: u64, len: u32) -> Result<Self, BlobError> {
        if len == 0 || offset.checked_add(u64::from(len)).is_none() {
            return Err(BlobError::InvalidRange);
        }
        Ok(Self::Span { offset, len })
    }

    /// The last `len` bytes; a zero length is refused.
    pub fn suffix(len: u32) -> Result<Self, BlobError> {
        if len == 0 {
            return Err(BlobError::InvalidRange);
        }
        Ok(Self::Suffix(len))
    }

    /// The absolute byte span this range selects from an object of `size` bytes, as S3 resolves
    /// it, or `RangeNotSatisfiable` when a span starts at or past the end.
    pub fn resolve(self, size: u64) -> Result<(u64, u64), BlobError> {
        match self {
            Self::Full => Ok((0, size)),
            Self::Span { offset, len } => {
                if offset >= size {
                    return Err(BlobError::RangeNotSatisfiable);
                }
                Ok((offset, size.min(offset + u64::from(len))))
            }
            Self::Suffix(len) => Ok((size.saturating_sub(u64::from(len)), size)),
        }
    }
}

/// An object's version, as its backend names it: S3's ETag, GCS's generation. Opaque: compared
/// only for equality, and handed back to the same backend as a compare-and-swap condition.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub Arc<str>);

impl Version {
    /// A version from the backend's text.
    pub fn new(tag: &str) -> Self {
        Self(Arc::from(tag))
    }
}

/// The condition a PUT carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PutCondition {
    /// Overwrite whatever is there.
    None,
    /// Create only (S3 `If-None-Match: *`, GCS `ifGenerationMatch=0`); a present object fails
    /// with `PreconditionFailed`.
    IfAbsent,
    /// Replace only that version (S3 `If-Match: <etag>`, GCS `ifGenerationMatch=<generation>`);
    /// another version, or no object at all, fails with `PreconditionFailed`. S3 answers 404
    /// for a missing object and GCS 412; every transport reports both as `PreconditionFailed`.
    IfMatch(Version),
}

/// What a GET returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Got {
    /// The bytes of the range asked for.
    pub bytes: Bytes,
    /// The absolute offset of `bytes[0]` in the object.
    pub offset: u64,
    /// The whole object's length.
    pub object_len: u64,
    /// The version read.
    pub version: Version,
}

/// What a HEAD returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// The object's length.
    pub len: u64,
    /// Its current version.
    pub version: Version,
}

/// One page of a LIST.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListPage {
    /// Keys in order, at most 1,000.
    pub keys: Vec<ObjectKey>,
    /// Whether keys after the last one remain.
    pub truncated: bool,
}

/// The kind of a request, for metering and budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Op {
    /// GET, ranged or whole.
    Get,
    /// PUT, conditional or not.
    Put,
    /// HEAD.
    Head,
    /// DELETE.
    Delete,
    /// LIST, priced like a PUT.
    List,
}

impl Op {
    /// Every kind, in meter order.
    pub const ALL: [Op; 5] = [Op::Get, Op::Put, Op::Head, Op::Delete, Op::List];

    /// Index into per-kind arrays.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Whether S3 prices this kind as a PUT (class A): PUT and LIST. GET and HEAD are class B;
    /// DELETE is free.
    pub const fn priced_as_put(self) -> bool {
        matches!(self, Op::Put | Op::List)
    }
}

/// Who a request serves, which decides how the budget treats it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// A user is waiting: a query's cache miss, a commit's fold. Paced, never starved by
    /// background work.
    Foreground,
    /// Warming, prefetch, compaction, GC: runs only while the budget keeps a reserve for
    /// foreground work.
    Background,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_validated() {
        assert!(ObjectKey::new("c1/b7/sst/00ab").is_ok());
        for bad in ["", "/a", "a/", "a//b", "a/../b", "a/./b", &"k".repeat(1025)] {
            assert!(
                matches!(ObjectKey::new(bad), Err(BlobError::InvalidKey(_))),
                "{bad}"
            );
        }
        let k = ObjectKey::new(&"k".repeat(1024)).unwrap();
        assert_eq!(k.as_str().len(), 1024);
        let k = ObjectKey::new("x/y").unwrap();
        assert_eq!(format!("{k} {k:?}"), "x/y \"x/y\"");
    }

    #[test]
    fn ranges_resolve_as_s3_does() {
        assert_eq!(ByteRange::Full.resolve(10).unwrap(), (0, 10));
        assert_eq!(ByteRange::span(2, 3).unwrap().resolve(10).unwrap(), (2, 5));
        assert_eq!(ByteRange::span(8, 5).unwrap().resolve(10).unwrap(), (8, 10));
        assert_eq!(
            ByteRange::span(10, 1).unwrap().resolve(10),
            Err(BlobError::RangeNotSatisfiable)
        );
        assert_eq!(ByteRange::suffix(4).unwrap().resolve(10).unwrap(), (6, 10));
        assert_eq!(ByteRange::suffix(40).unwrap().resolve(10).unwrap(), (0, 10));
        assert_eq!(ByteRange::span(0, 0), Err(BlobError::InvalidRange));
        assert_eq!(ByteRange::span(u64::MAX, 2), Err(BlobError::InvalidRange));
        assert_eq!(ByteRange::suffix(0), Err(BlobError::InvalidRange));
    }

    #[test]
    fn ops_are_priced_by_class() {
        let class_a: Vec<_> = Op::ALL.iter().filter(|o| o.priced_as_put()).collect();
        assert_eq!(class_a, [&Op::Put, &Op::List]);
        assert_eq!(Op::List.index(), 4);
    }
}
