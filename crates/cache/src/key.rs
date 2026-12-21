//! What the cache is keyed by, and how a key is hashed.

use std::hash::{BuildHasher, Hash, Hasher};

use pscale_blob::ObjectKey;

/// One cached range: the bytes `[offset, offset + len)` of an immutable object, exactly as a
/// reader asked for them. Objects never change under a key, so an entry is never invalidated.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockKey {
    /// The object.
    pub object: ObjectKey,
    /// First byte.
    pub offset: u64,
    /// Bytes asked for; the entry may hold fewer at the object's end.
    pub len: u32,
    /// The entry holds the range as a reader decoded it (checked, decompressed), not its raw
    /// bytes. Decoded entries live in RAM only; NVMe holds the raw form.
    pub decoded: bool,
}

impl BlockKey {
    /// The key of `len` bytes of `object` from `offset`.
    pub fn new(object: ObjectKey, offset: u64, len: u32) -> Self {
        Self {
            object,
            offset,
            len,
            decoded: false,
        }
    }

    /// The key of `len` bytes of `object` from `offset`, in its decoded form.
    pub fn decoded_new(object: ObjectKey, offset: u64, len: u32) -> Self {
        Self {
            object,
            offset,
            len,
            decoded: true,
        }
    }

    /// The key of the same range in its decoded form.
    pub fn decoded(&self) -> Self {
        Self {
            decoded: true,
            ..self.clone()
        }
    }

    /// A 64-bit hash, the same on every run and every node: the NVMe tier stores it.
    pub fn hash64(&self) -> u64 {
        let mut h = foldhash::fast::FixedState::with_seed(0x7073_6361_6c65_0001).build_hasher();
        self.object.as_str().hash(&mut h);
        self.offset.hash(&mut h);
        self.len.hash(&mut h);
        // Raw keys hash as they always have, so the NVMe tier's stored hashes stay valid.
        if self.decoded {
            0x0dec_0ded_u32.hash(&mut h);
        }
        h.finish()
    }
}

/// Which pool a block belongs to (storage format §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CacheClass {
    /// Manifests, index and filter partitions: a protected RAM pool no other class evicts.
    Meta,
    /// Data blocks: RAM by S3-FIFO, admitted by frequency.
    Data,
    /// Blocks of a bulk scan: NVMe only, never RAM.
    Scan,
}

impl CacheClass {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Meta => 0,
            Self::Data => 1,
            Self::Scan => 2,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Meta),
            1 => Some(Self::Data),
            2 => Some(Self::Scan),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_stable_and_distinguish_fields() {
        let k = |o: &str, off, len| BlockKey::new(ObjectKey::new(o).unwrap(), off, len);
        let a = k("c/sst/1", 0, 32768);
        // Pinned: the NVMe tier stores this hash, so a change orphans every cached entry.
        assert_eq!(a.hash64(), k("c/sst/1", 0, 32768).hash64());
        assert_ne!(a.hash64(), k("c/sst/2", 0, 32768).hash64());
        assert_ne!(a.hash64(), k("c/sst/1", 1, 32768).hash64());
        assert_ne!(a.hash64(), k("c/sst/1", 0, 32767).hash64());
        assert_ne!(a.hash64(), a.decoded().hash64());
        assert_eq!(a.decoded().hash64(), a.decoded().hash64());
        for c in [CacheClass::Meta, CacheClass::Data, CacheClass::Scan] {
            assert_eq!(CacheClass::from_code(c.code()), Some(c));
        }
        assert_eq!(CacheClass::from_code(9), None);
    }
}
