//! Reading segments back: each whole, into locked memory.

use futures_util::stream::{self, StreamExt};
use pscale_blob::{BlobError, Priority};
use pscale_cache::{Cache, CacheClass, CachedObject};
use pscale_sst::crypt::crc_ok;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;

use crate::directory::PackDirectory;
use crate::memory::{Kept, Room};
use crate::pack::{BLOCK, Block, OVERHEAD, Opener, Placed};
use crate::{Error, Keyring, Result};

/// The most bytes one GET asks for, and one entry on NVMe holds.
pub const READ: usize = 8 << 20;
/// The GETs of one open that are under way at once. Their bytes are still sealed, and on the
/// heap: 128 MiB at most.
pub const READS: usize = 16;

/// What an error of the cache is to whoever reads for `db`.
fn read_error(db: u64, e: BlobError) -> Error {
    match e {
        BlobError::Revoked => Error::Revoked(db),
        e => Error::Read(Box::new(e)),
    }
}

/// Whether `raw` is the `len` bytes asked for, and each of its blocks as it was written. The last may
/// be a short one.
fn intact(raw: &[u8], len: u32) -> bool {
    raw.len() == len as usize && raw.chunks(BLOCK + OVERHEAD).all(crc_ok)
}

/// Ready when it is polled again, at once.
async fn pending_once() {
    let mut was = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut was, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// The segments of one [`open`], and what decrypting into them takes.
struct Opening {
    spans: Vec<Kept>,
    openers: Vec<Opener>,
    /// Where a block is decrypted that has a neighbour already there.
    scratch: Kept,
}

impl Opening {
    /// Decrypts blocks that follow one another, stored in `raw`.
    fn fill(&mut self, segment: usize, blocks: &[Block], mut raw: &[u8]) -> Result<()> {
        let plain = self.spans[segment].span.bytes_mut();
        let opener = &self.openers[segment];
        for (i, block) in blocks.iter().enumerate() {
            let sealed = raw.split_off(..block.len as usize);
            let sealed = sealed.ok_or(Error::Corrupt("a search pack ends early"))?;
            let at = block.at as usize;
            // Decrypted where it belongs if only what the next block writes lies past it.
            let in_place = i + 1 < blocks.len() && at + sealed.len() <= plain.len();
            if in_place {
                let buf = &mut plain[at..][..sealed.len()];
                buf.copy_from_slice(sealed);
                opener.open_in_place(block, buf)?;
            } else {
                let buf = &mut self.scratch.span.bytes_mut()[..sealed.len()];
                buf.copy_from_slice(sealed);
                opener.open(block, buf, &mut plain[at..][..block.plain()])?;
            }
        }
        Ok(())
    }
}

/// One GET, or one entry on NVMe.
struct Read {
    segment: usize,
    object: CachedObject,
    blocks: Vec<Block>,
    offset: u64,
    len: u32,
}

impl Read {
    /// Those of the segment at `at`.
    fn of(segment: usize, at: &Placed, cache: &Cache) -> Vec<Read> {
        let object = cache
            .object(at.pack.key(), None, CacheClass::Data)
            .with_priority(Priority::Foreground);
        let blocks: Vec<Block> = at.region.blocks().collect();
        let reads = blocks.chunks(READ / (BLOCK + OVERHEAD)).map(|blocks| {
            let len = blocks.iter().map(|b| b.len).sum();
            let verify = Arc::new(move |raw: &[u8]| intact(raw, len));
            Read {
                segment,
                object: object.clone().with_verifier(verify),
                blocks: blocks.to_vec(),
                offset: blocks[0].offset,
                len,
            }
        });
        reads.collect()
    }
}

/// Reads segments of `room`'s database, in one round: every GET at once, up to [`READS`], none for
/// what is on NVMe. All of them, in the given order, or an error and none.
///
/// The memory is taken before anything is read, for the bytes under way too; if it does not fit,
/// the error is [`BlobError::PagesExhausted`] and there is no request.
pub async fn open(
    cache: &Cache,
    keys: &dyn Keyring,
    room: &Room,
    segments: &[Placed],
) -> Result<Vec<PackDirectory>> {
    let db = room.db();
    let failed = |e| read_error(db, e);
    let mut spans = Vec::with_capacity(segments.len());
    let mut openers = Vec::with_capacity(segments.len());
    let mut reads = Vec::new();
    for (i, at) in segments.iter().enumerate() {
        at.region.check()?;
        let opener = Opener::new(at.pack, db, at.key_version, keys)?;
        openers.push(opener);
        let len = usize::try_from(at.region.len);
        let len = len.map_err(|_| Error::TooLarge("a search segment"))?;
        spans.push(room.span(len).map_err(failed)?);
        reads.extend(Read::of(i, at, cache));
    }
    let sealed: u64 = segments.iter().map(|at| at.region.stored()).sum();
    let under_way = usize::try_from(sealed).map_or(READ * READS, |n| n.min(READ * READS));
    let _under_way = room.memory().hold(under_way).map_err(failed)?;

    let mut opening = Opening {
        spans,
        openers,
        scratch: room.span(BLOCK + OVERHEAD).map_err(failed)?,
    };

    // What is on NVMe comes one after another through the same memory, the rest at once.
    let mut missing = Vec::new();
    let mut buf = Vec::new();
    for read in reads {
        room.check().map_err(failed)?;
        match read.object.find_past_ram(read.offset, read.len, &mut buf) {
            Some(raw) => opening.fill(read.segment, &read.blocks, raw)?,
            None => missing.push(read),
        }
        // Others on this thread have their turn, some milliseconds apart.
        pending_once().await;
    }
    drop(buf);
    let mut arriving = stream::iter(missing)
        .map(|read| async move {
            let raw = read.object.read_past_ram(read.offset, read.len).await;
            (read, raw)
        })
        .buffer_unordered(READS);
    while let Some((read, raw)) = arriving.next().await {
        let raw = raw.map_err(failed)?;
        room.check().map_err(failed)?;
        opening.fill(read.segment, &read.blocks, &raw)?;
    }

    let mut opened = Vec::with_capacity(segments.len());
    for (span, at) in opening.spans.into_iter().zip(segments) {
        let files = at.region.files(span.as_ref())?;
        opened.push(PackDirectory::read_only(room.clone(), span, files));
    }
    // What was decrypted before a revocation is not handed out after it.
    room.check().map_err(failed)?;
    Ok(opened)
}
