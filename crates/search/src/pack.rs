//! Search packs (decision OQ-72): one object with the segments that one fold, or one merge,
//! wrote for any number of indexes.
//!
//! ```text
//! pack    := region*
//! region  := head paged?, each cut in blocks of BLOCK, which are sealed as an SST's sections are
//! head    := file*, each from a multiple of ALIGN, then copies of blocks of `paged`, then the table
//! paged   := file*, each from a multiple of ALIGN
//! table   := copies? (name: bytes, offset: varint, len: varint)*
//! copies  := n: varint, the number in `paged` of each: varint*
//! ```
//!
//! An open index has the head in memory. A small segment is all head. Of a large one the files that
//! a search reads only parts of follow it, and the table has them at their offset there plus one; it
//! has `copies` only then. The copies are of the blocks at both ends of each such file, which opening it reads.
//!
//! Nothing in a pack is in clear and nothing in it says where a region is: the bucket's
//! [`IndexSet`](crate::IndexSet) does. Blocks are not compressed, as Lucene's files are already,
//! so a block's place follows from its number.

mod region;

use std::sync::Arc;

use bytes::Bytes;
use pscale_blob::{Blob, BlobError, ObjectKey, Priority};
use pscale_crypto::Sha256;
use pscale_sst::codec::{Codec, Scratch};
use pscale_sst::crypt::{
    Cipher, Payload, Place, SEALED_TRAILER, SectionKind, open_checked_in_place, seal_section,
};
use pscale_sst::{Error, Keyring, Result};

use region::Layout;
pub use region::{Block, Contents, Region};

/// Plaintext bytes in every block of a region but its last.
pub const BLOCK: usize = 64 << 10;
/// Bytes a sealed block is longer than its plaintext: the codec byte and the seal.
pub const OVERHEAD: usize = 1 + SEALED_TRAILER;
/// Files start at multiples of this, so that a segment in memory from such an address has each
/// vector and column where its reader wants it.
pub const ALIGN: usize = 64;
/// The most files a segment has.
pub const MAX_FILES: usize = 4_096;
/// The longest file name.
pub const MAX_NAME: usize = 255;
/// The largest pack: what one PUT may carry.
pub const MAX_PACK: u64 = 5 << 30;

/// A pack's name: the bucket it was written for, whose children may still read it after a
/// split, and its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackRef {
    /// The bucket it was written for.
    pub bucket: u64,
    /// Its id.
    pub id: u128,
}

impl PackRef {
    /// The `n`-th pack of `bucket` written in `term` under a log record's random `base`. As
    /// unique as the base, and never an SST's id of the same record. Different bytes take
    /// another `n`: the key a pack is sealed under comes from its id.
    pub fn new(bucket: u64, base: u128, term: u64, n: u32) -> Self {
        let mut h = Sha256::new();
        h.update(b"search-pack");
        h.update(&base.to_be_bytes());
        h.update(&term.to_be_bytes());
        h.update(&n.to_be_bytes());
        let d = h.finish();
        let id = d[..16].iter().fold(0, |id, &b| id << 8 | u128::from(b));
        PackRef { bucket, id }
    }

    /// Its object. The id is a hash already: its first byte spreads.
    pub fn key(&self) -> ObjectKey {
        let PackRef { bucket, id } = self;
        ObjectKey::new(&format!("{:02x}/search/{bucket}/{id:032x}", id >> 120))
            .expect("a valid key")
    }
}

fn aligned(n: usize) -> usize {
    n.next_multiple_of(ALIGN)
}

/// The place that the seal of the block at `offset` binds.
fn place(pack: PackRef, db: u64, key_version: u32, offset: u64) -> Place {
    Place {
        sst_id: pack.id,
        db_id: db,
        key_version,
        kind: SectionKind::Search,
        offset,
    }
}

/// Opens the blocks of one database's segments in one pack.
pub struct Opener {
    pack: PackRef,
    db: u64,
    key_version: u32,
    cipher: Arc<dyn Cipher>,
}

impl Opener {
    /// Fails as revoked if the database's key is.
    pub fn new(pack: PackRef, db: u64, key_version: u32, keys: &dyn Keyring) -> Result<Self> {
        Ok(Opener {
            pack,
            db,
            key_version,
            cipher: keys.sst_cipher(db, key_version, pack.id)?,
        })
    }

    /// Decrypts `block` from its stored bytes `raw`, which hold plaintext afterwards, into
    /// `dst`, of [`Block::plain`] bytes. Whoever read `raw` has checked its CRC
    /// ([`pscale_sst::crypt::crc_ok`]): here a damaged block is as one that belongs elsewhere.
    pub fn open(&self, block: &Block, raw: &mut [u8], dst: &mut [u8]) -> Result<()> {
        if dst.len() != block.plain() {
            return Err(Error::Internal("a search block's buffers"));
        }
        dst.copy_from_slice(self.open_in_place(block, raw)?);
        Ok(())
    }

    /// [`Opener::open`] where the plaintext stays where `raw` starts.
    pub fn open_in_place<'r>(&self, block: &Block, raw: &'r mut [u8]) -> Result<&'r [u8]> {
        if raw.len() != block.len as usize {
            return Err(Error::Internal("a search block's buffers"));
        }
        let place = place(self.pack, self.db, self.key_version, block.offset);
        let n = open_checked_in_place(raw, &*self.cipher, &place)?;
        let p = Payload::of(&raw[..n], BLOCK)?;
        if p.codec != Codec::None || p.len != block.plain() {
            return Err(Error::Corrupt("search block"));
        }
        Ok(&raw[..p.len])
    }
}

/// A finished pack.
#[derive(Clone, Debug)]
pub struct Pack {
    /// Its name.
    pub name: PackRef,
    /// The object.
    pub object: Bytes,
}

impl Pack {
    /// Writes the object: one PUT. One that is there already is an earlier try of the same
    /// bytes, since different bytes take another name.
    pub async fn put(&self, blob: &Blob) -> std::result::Result<(), BlobError> {
        let key = self.name.key();
        let put = blob.put_if_absent(&key, self.object.clone(), Priority::Background);
        match put.await {
            Ok(_) | Err(BlobError::PreconditionFailed) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// The object's memory, for the next [`PackWriter`]: fresh memory costs more to touch than
    /// sealing into it does. None while something else still holds the object.
    pub fn into_buffer(self) -> Option<Vec<u8>> {
        self.object.is_unique().then(|| self.object.into())
    }
}

/// Where [`PackWriter::add`] put a segment, and under which key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The pack.
    pub pack: PackRef,
    /// The version of its database's key.
    pub key_version: u32,
    /// Where it is.
    pub region: Region,
}

/// Builds a pack in memory, a segment at a time.
pub struct PackWriter<'k> {
    name: PackRef,
    keys: &'k dyn Keyring,
    out: Vec<u8>,
    whole_max: u64,
    scratch: Scratch,
    /// The last database, its key version and cipher: a fold's indexes come by database.
    last: Option<(u64, u32, Arc<dyn Cipher>)>,
}

impl<'k> PackWriter<'k> {
    /// An empty pack, built in `buffer`. With the capacity [`PackWriter::estimate`] gives for
    /// all its segments, it does not grow.
    pub fn new(name: PackRef, keys: &'k dyn Keyring, mut buffer: Vec<u8>) -> Self {
        buffer.clear();
        PackWriter {
            name,
            keys,
            out: buffer,
            whole_max: u64::MAX,
            scratch: Scratch::default(),
            last: None,
        }
    }

    /// Has segments of more than `bytes` read a page at a time, but for those with a graph of vectors.
    /// Without this, none is.
    #[must_use]
    pub fn with_whole_max(mut self, bytes: u64) -> Self {
        self.whole_max = bytes;
        self
    }

    /// The most bytes that [`PackWriter::add`] grows the pack by for a segment of these files,
    /// by name and length.
    pub fn estimate<'f>(files: impl IntoIterator<Item = (&'f str, u64)>) -> u64 {
        let len = files.into_iter().fold(0u64, |n, (name, len)| {
            // In the table: the name's length and the file's place, of ten bytes at most each.
            let entry = name.len() as u64 + 30 + region::copies(name, len);
            let len = len.checked_next_multiple_of(ALIGN as u64);
            n.saturating_add(len.unwrap_or(u64::MAX))
                .saturating_add(entry)
        });
        len.saturating_add((len / BLOCK as u64 + 2) * OVERHEAD as u64)
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.out.len()
    }

    /// Whether nothing was added.
    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    /// Adds a segment of `db`: its files by name, in ascending order. On an error, as revoked if
    /// the database's key is, the pack is as it was.
    pub fn add(&mut self, db: u64, files: &[(&str, &[u8])]) -> Result<Placed> {
        let mut last: Option<&str> = None;
        for &(name, _) in files {
            if name.len() > MAX_NAME {
                return Err(Error::TooLarge("a search file's name"));
            }
            if last.is_some_and(|l| l >= name) {
                return Err(Error::OutOfOrder);
            }
            last = Some(name);
        }
        if files.is_empty() {
            return Err(Error::Internal("a search segment without files"));
        }
        if files.len() > MAX_FILES {
            return Err(Error::TooLarge("the files of a search segment"));
        }
        let bytes: u64 = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
        let pages = bytes > self.whole_max && region::may_page(files);
        let layout = Layout::new(self.out.len() as u64, files, pages);
        let region = layout.region;
        if region.offset + region.stored() > MAX_PACK {
            return Err(Error::TooLarge("a search pack"));
        }
        let (key_version, cipher) = self.cipher(db)?;
        let start = self.out.len();
        self.out.reserve(region.stored() as usize);
        let sealed = self.seal(&layout, db, key_version, &*cipher);
        if let Err(e) = sealed {
            self.out.truncate(start);
            return Err(e);
        }
        Ok(Placed {
            pack: self.name,
            key_version,
            region,
        })
    }

    fn cipher(&mut self, db: u64) -> Result<(u32, Arc<dyn Cipher>)> {
        if let Some((d, v, c)) = &self.last
            && *d == db
        {
            return Ok((*v, Arc::clone(c)));
        }
        let v = self.keys.current_version(db)?;
        let c = self.keys.sst_cipher(db, v, self.name.id)?;
        self.last = Some((db, v, Arc::clone(&c)));
        Ok((v, c))
    }

    fn seal(
        &mut self,
        layout: &Layout<'_>,
        db: u64,
        key_version: u32,
        cipher: &dyn Cipher,
    ) -> Result<()> {
        let mut runs = layout.runs();
        let mut run: &[u8] = &[];
        // Holds a block that spans runs; one inside a file is sealed from the file.
        let mut gathered = Gathered(Vec::with_capacity(BLOCK));
        for block in layout.region.blocks() {
            let mut want = block.plain();
            gathered.0.clear();
            let payload = loop {
                if run.len() >= want {
                    let (head, rest) = run.split_at(want);
                    run = rest;
                    if gathered.0.is_empty() {
                        break head;
                    }
                    gathered.0.extend_from_slice(head);
                    break &gathered.0[..];
                }
                gathered.0.extend_from_slice(run);
                want -= run.len();
                run = runs
                    .next()
                    .ok_or(Error::Internal("a search segment ends early"))?;
            };
            seal_section(
                &mut self.out,
                payload,
                Codec::None,
                &mut self.scratch,
                cipher,
                &place(self.name, db, key_version, block.offset),
                None,
            )?;
        }
        Ok(())
    }

    /// The pack, or none if nothing was added: then there is nothing to write.
    pub fn finish(self) -> Option<Pack> {
        (!self.out.is_empty()).then(|| Pack {
            name: self.name,
            object: Bytes::from(self.out),
        })
    }
}

/// Plaintext on the heap: it never outgrows the room it starts with, and is overwritten.
struct Gathered(Vec<u8>);

impl Drop for Gathered {
    fn drop(&mut self) {
        // Longer blocks may have been there before.
        self.0.resize(self.0.capacity(), 0);
        pscale_cache::wipe(&mut self.0);
    }
}
