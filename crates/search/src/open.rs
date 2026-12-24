//! Reading segments back into locked memory: each whole, or its head.

use bytes::Bytes;
use futures_util::FutureExt;
use futures_util::stream::{self, StreamExt};
use pscale_blob::{BlobError, Priority};
use pscale_cache::{Cache, CacheClass, CachedObject};
use pscale_sst::crypt::crc_ok;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;

use crate::directory::PackDirectory;
use crate::memory::{Kept, Room};
use crate::pack::{BLOCK, Block, OVERHEAD, Opener, Pack, Placed};
use crate::paged::Pages;
use crate::{Error, Keyring, Result};

/// The most bytes one GET asks for, and one entry on NVMe holds.
pub const READ: usize = 8 << 20;
/// The GETs of one open that are under way at once. Their bytes are still sealed, and on the
/// heap: 128 MiB at most.
pub const READS: usize = 16;

/// What an error of the cache is to whoever reads for `db`.
pub(crate) fn read_error(db: u64, e: BlobError) -> Error {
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

/// One GET: of a head, or of a whole segment without pages, one entry on NVMe too. What follows a head
/// has an entry for each block, as searches read it.
struct Read {
    by_block: bool,
    segment: usize,
    object: CachedObject,
    blocks: Vec<Block>,
    offset: u64,
    len: u32,
}

impl Read {
    /// Those of the segment at `at`, or of its head.
    fn of(segment: usize, at: &Placed, cache: &Cache, only_head: bool) -> Vec<Read> {
        let object = cache
            .object(at.pack.key(), None, CacheClass::Data)
            .with_priority(Priority::Foreground);
        let blocks: Vec<Block> = at.region.blocks().collect();
        // A read has a short block only at its end.
        let (head, paged) = blocks.split_at(at.region.head());
        let paged = if only_head { &[] } else { paged };
        let parts = [(head, false), (paged, true)].into_iter();
        let reads = parts.flat_map(|(part, by_block)| {
            let reads = part.chunks(READ / (BLOCK + OVERHEAD));
            reads.map(move |blocks| (blocks, by_block))
        });
        let reads = reads.map(|(blocks, by_block)| {
            let len = blocks.iter().map(|b| b.len).sum();
            let entry = if by_block { None } else { Some(len) };
            let verify = Arc::new(move |raw: &[u8]| {
                let len = entry.unwrap_or(raw.len() as u32);
                intact(raw, len)
            });
            Read {
                by_block,
                segment,
                object: object.clone().with_verifier(verify),
                blocks: blocks.to_vec(),
                offset: blocks[0].offset,
                len,
            }
        });
        reads.collect()
    }

    /// What it reads, from the store if need be, in parts with the blocks of each.
    async fn get(&self) -> std::result::Result<Vec<(&[Block], Bytes)>, BlobError> {
        if !self.by_block {
            let raw = self.object.read_past_ram(self.offset, self.len).await?;
            return Ok(vec![(&self.blocks, raw)]);
        }
        let ranges: Vec<_> = self.blocks.iter().map(|b| (b.offset, b.len)).collect();
        let raw = self.object.read_blocks_past_ram(&ranges).await;
        let parts = self.blocks.chunks(1).zip(raw);
        parts.map(|(block, raw)| Ok((block, raw?))).collect()
    }
}

/// Has on NVMe what `pack`, which this node wrote with the segments at `placed`, will be read for: opening
/// them makes no request then, as long as it stays there.
pub fn keep(cache: &Cache, pack: &Pack, placed: &[Placed]) {
    for (i, at) in placed.iter().enumerate() {
        for read in Read::of(i, at, cache, false) {
            let whole = [(read.offset, read.len)];
            let each = read.blocks.iter().map(|b| (b.offset, b.len));
            let entries = whole.into_iter().filter(|_| !read.by_block);
            for (offset, len) in entries.chain(each.filter(|_| read.by_block)) {
                let from = offset as usize;
                let bytes = pack.object.slice(from..from + len as usize);
                read.object.admit_past_ram(offset, &bytes);
            }
        }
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
    open_as(cache, keys, room, None, segments).await
}

/// As [`open`], but of a segment that has pages its head only: searches fetch the rest into
/// `pages`.
pub async fn open_paged(
    cache: &Cache,
    keys: &dyn Keyring,
    pages: &Pages,
    segments: &[Placed],
) -> Result<Vec<PackDirectory>> {
    open_as(cache, keys, pages.room(), Some(pages), segments).await
}

async fn open_as(
    cache: &Cache,
    keys: &dyn Keyring,
    room: &Room,
    pages: Option<&Pages>,
    segments: &[Placed],
) -> Result<Vec<PackDirectory>> {
    let db = room.db();
    let failed = |e| read_error(db, e);
    let pages_of = |at: &Placed| pages.filter(|_| at.region.paged > 0);
    let mut spans = Vec::with_capacity(segments.len());
    let mut openers = Vec::with_capacity(segments.len());
    let mut heads = Vec::with_capacity(segments.len());
    let mut reads = Vec::new();
    for (i, at) in segments.iter().enumerate() {
        at.region.check()?;
        let opener = Opener::new(at.pack, db, at.key_version, keys)?;
        openers.push(opener);
        let only_head = pages_of(at).is_some();
        let len = if only_head {
            // A block more than it has: see `Pages::directory`.
            ((at.region.head() + 1) * BLOCK) as u64
        } else {
            at.region.plain()
        };
        let len = usize::try_from(len);
        let len = len.map_err(|_| Error::TooLarge("a search segment"))?;
        spans.push(room.span(len).map_err(failed)?);
        // What of a head stays, once more: it is copied into its pages.
        let stays = if only_head { len } else { 0 };
        heads.push(room.hold_locked(stays).map_err(failed)?);
        reads.extend(Read::of(i, at, cache, only_head));
    }
    let sealed: u64 = reads.iter().map(|read| u64::from(read.len)).sum();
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
        if read.by_block {
            missing.push(read);
            continue;
        }
        match read.object.find_past_ram(read.offset, read.len, &mut buf) {
            Some(raw) => opening.fill(read.segment, &read.blocks, raw)?,
            None => missing.push(read),
        }
        // Others on this thread have their turn, some milliseconds apart.
        pending_once().await;
    }
    drop(buf);
    let arriving: Vec<_> = missing
        .iter()
        .map(|read| read.get().map(|parts| (read.segment, parts)))
        .collect();
    let mut arriving = stream::iter(arriving).buffer_unordered(READS);
    while let Some((segment, parts)) = arriving.next().await {
        let parts = parts.map_err(failed)?;
        room.check().map_err(failed)?;
        for (blocks, raw) in parts {
            opening.fill(segment, blocks, &raw)?;
        }
    }

    let mut opened = Vec::with_capacity(segments.len());
    let Opening { spans, openers, .. } = opening;
    let of = spans.into_iter().zip(openers).zip(heads);
    for (((span, opener), held), at) in of.zip(segments) {
        let contents = at
            .region
            .contents(&span.as_ref()[..at.region.len as usize])?;
        opened.push(match pages_of(at) {
            Some(pages) => pages.directory(cache, opener, at, span.as_ref(), contents, held)?,
            None => PackDirectory::read_only(room.clone(), span, contents.files),
        });
    }
    // What was decrypted before a revocation is not handed out after it.
    room.check().map_err(failed)?;
    if let Some(pages) = pages {
        pages.check().map_err(|e| Error::Read(Box::new(e)))?;
    }
    Ok(opened)
}
