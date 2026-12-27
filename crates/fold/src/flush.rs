//! Building the L0 SST of one frozen part: a pure function of its rows, so that every node that
//! applied the same log builds the same content (decision OQ-21).

use bytes::Bytes;
use pscale_bucket::Memtable;
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{
    EntryRef, Expect, Hashed, Keyring, Kind, Result, SstMeta, SstWriter, WriterOptions, check,
};

use crate::digest::Digest;

/// A built SST, not yet written anywhere.
#[derive(Clone, Debug)]
pub struct Built {
    /// Its directory.
    pub meta: SstMeta,
    /// The object.
    pub object: Bytes,
    /// The digest of its content.
    pub digest: [u8; 32],
    /// What it was made of.
    pub expect: Expect,
}

impl Built {
    /// Reads the object again and holds it against the rows it was made of (OQ-121).
    pub fn check(&self, zones: &impl ZoneExtractor, keys: &dyn Keyring) -> Result<()> {
        check(&self.object, &self.meta, self.expect, zones, keys)
    }
}

/// Writes every version in `table` into one SST named `id`. Fails as revoked if one of its
/// databases is.
pub fn flush<Z: ZoneExtractor>(
    table: &Memtable,
    id: u128,
    opts: &WriterOptions,
    zones: Z,
    keys: &dyn Keyring,
) -> Result<Built> {
    let digest = Digest::default();
    let out = Vec::with_capacity(table.bytes() / 2);
    let mut w = SstWriter::new(out, opts.clone(), zones, id, keys)?.with_digest(digest.sink());
    let mut expect = Expect::default();
    for (key, v) in table.iter() {
        let e = EntryRef {
            key,
            ts: v.ts.as_u64(),
            kind: if v.value.is_some() {
                Kind::Put
            } else {
                Kind::Delete
            },
            value: v.value.unwrap_or(&[]),
        };
        let h = Hashed::of(&e);
        expect.entries += h.sum;
        w.add_hashed(e, h)?;
    }
    let (meta, object) = w.finish()?;
    Ok(Built {
        meta,
        object: Bytes::from(object),
        digest: digest.finish(),
        expect,
    })
}
