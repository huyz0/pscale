//! Where a segment lies in its pack, and what the table at the end of its head says.

use std::collections::BTreeSet;
use std::ops::Range;

use pscale_sst::codec::{Cursor, put_bytes, put_varint};
use pscale_sst::{Error, Result};

use super::{ALIGN, BLOCK, MAX_FILES, MAX_NAME, MAX_PACK, OVERHEAD, aligned};

/// Where a segment lies in its pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The object's offset of its first block.
    pub offset: u64,
    /// The plaintext bytes of its head.
    pub len: u64,
    /// How many of them, at the end, are the table of its files.
    pub table: u32,
    /// The plaintext bytes after its head, which may be read a page at a time.
    pub paged: u64,
}

/// One sealed block of a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// Its offset in the object.
    pub offset: u64,
    /// Its stored bytes.
    pub len: u32,
    /// Where its plaintext starts in the segment.
    pub at: u64,
}

impl Block {
    /// Bytes of its plaintext.
    pub fn plain(&self) -> usize {
        self.len as usize - OVERHEAD
    }
}

/// What a head holds.
#[derive(Debug, PartialEq, Eq)]
pub struct Contents {
    /// The files' names in order, and where each lies in the segment.
    pub files: Vec<(String, Range<usize>)>,
    /// How much of the head, from its start, is files.
    pub whole: usize,
    /// The blocks of the segment that the head has copies of, and where in it.
    pub copies: Vec<(usize, Range<usize>)>,
}

fn blocks_of(len: u64) -> usize {
    len.div_ceil(BLOCK as u64) as usize
}

impl Region {
    /// Refuses a region no writer makes, so that nothing below overflows.
    pub fn check(&self) -> Result<()> {
        let ok = self.offset < MAX_PACK
            && self.len <= MAX_PACK
            && self.paged <= MAX_PACK
            && self.table > 0
            && u64::from(self.table) <= self.len;
        if ok {
            Ok(())
        } else {
            Err(Error::Corrupt("search region"))
        }
    }

    /// The bytes of the segment's plaintext. What follows the head starts with a block.
    pub fn plain(&self) -> u64 {
        match self.paged {
            0 => self.len,
            paged => (self.head() * BLOCK) as u64 + paged,
        }
    }

    /// Its sealed bytes.
    pub fn stored(&self) -> u64 {
        self.len + self.paged + (self.blocks().len() * OVERHEAD) as u64
    }

    /// How many of its blocks, from the first, are its head.
    pub fn head(&self) -> usize {
        blocks_of(self.len)
    }

    /// Its blocks, in order. Of the head and of what follows it, the last may be a short one.
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = Block> + use<> {
        let region = *self;
        (0..self.head() + blocks_of(self.paged)).map(move |i| region.block(i))
    }

    /// The `i`-th of [`Region::blocks`].
    pub fn block(&self, i: usize) -> Block {
        let head = self.head();
        let at = (i * BLOCK) as u64;
        let start = (head * BLOCK) as u64;
        // Where its part ends, and what is stored before it that its place does not count.
        let (end, short) = if i < head {
            (self.len, 0)
        } else {
            (start + self.paged, start - self.len)
        };
        Block {
            offset: self.offset + at - short + (i * OVERHEAD) as u64,
            len: (end - at).min(BLOCK as u64) as u32 + OVERHEAD as u32,
            at,
        }
    }

    /// What is in `head`, the plaintext of its head.
    pub fn contents(&self, head: &[u8]) -> Result<Contents> {
        const TABLE: Error = Error::Corrupt("search file table");
        let body = head.len().checked_sub(self.table as usize);
        let (Some(body), true) = (body, head.len() as u64 == self.len) else {
            return Err(Error::Corrupt("search segment of another length"));
        };
        let mut c = Cursor::new(&head[body..]);
        let mut copied = Vec::new();
        if self.paged > 0 {
            for _ in 0..c.len(blocks_of(self.paged))? {
                let page = c.len(blocks_of(self.paged) - 1)?;
                if copied.last().is_some_and(|last| *last >= page) {
                    return Err(TABLE);
                }
                copied.push(page);
            }
        }
        let start = self.head() * BLOCK;
        let mut files: Vec<(String, Range<usize>)> = Vec::new();
        // Where the last file ends of those in the head, and of the others.
        let mut ends = [0, 0];
        while !c.is_empty() {
            let name = std::str::from_utf8(c.bytes(MAX_NAME)?)
                .map_err(|_| Error::Corrupt("search file name"))?;
            let at = c.len(MAX_PACK as usize)?;
            let paged = at % 2;
            let most = [body, self.paged as usize][paged];
            let (at, len) = (at - paged, c.len(most)?);
            let ordered = files.last().is_none_or(|(last, _)| last.as_str() < name);
            // As the writer lays them out, so none overlaps another; one that ends past its part
            // leaves the next, or the end below, no right place.
            let stray = paged == 1 && self.paged == 0;
            if !ordered || stray || at != aligned(ends[paged]) || files.len() == MAX_FILES {
                return Err(TABLE);
            }
            ends[paged] = at + len;
            let at = at + paged * start;
            files.push((name.to_owned(), at..at + len));
        }
        let whole = aligned(ends[0]);
        let mut end = whole;
        let copy = |page| {
            let len = copy_len(page, self.paged as usize);
            end += len;
            (self.head() + page, end - len..end)
        };
        let copies = copied.into_iter().map(copy).collect();
        if end != body || ends[1] as u64 != self.paged {
            return Err(TABLE);
        }
        Ok(Contents {
            files,
            whole,
            copies,
        })
    }
}

fn copy_len(page: usize, paged: usize) -> usize {
    BLOCK.min(paged - page * BLOCK)
}

/// The kinds of files that lucene-rust reads a part of for a search, by their extensions: a term
/// dictionary's blocks, postings, positions, columns, points, vectors and their clusters.
/// Any other is in memory with the index.
const PAGED: [&str; 9] = [
    "tim", "doc", "pos", "pay", "dvd", "kdd", "vec", "ivp", "ivv",
];

/// The kind of file that has a vector field's graph. A search follows it from node to node, each a read of
/// its own if they are not in memory: a segment with one is read whole.
const GRAPH: &str = "vex";

/// Whether the segment may be read a page at a time.
pub(super) fn may_page(files: &[(&str, &[u8])]) -> bool {
    let graph = |name: &str| name.rsplit_once('.').is_some_and(|(_, kind)| kind == GRAPH);
    !files.iter().any(|(name, _)| graph(name))
}

/// Whether the file may follow the head of a segment that has pages. Of a small one the head would
/// have a copy of all of it.
fn is_paged(name: &str, len: u64) -> bool {
    let kind = name.rsplit_once('.').map(|(_, kind)| kind);
    kind.is_some_and(|k| PAGED.contains(&k)) && len > 2 * BLOCK as u64
}

/// The bytes at each end of a file that opening it reads: its header, checksum and what tells
/// where the rest lies.
const EDGE: usize = 1 << 10;

/// The most that the head has in copies of a file's blocks.
pub(super) fn copies(name: &str, len: u64) -> u64 {
    if is_paged(name, len) {
        4 * (BLOCK as u64 + 5)
    } else {
        0
    }
}

/// Files one after another, each at a multiple of [`ALIGN`].
#[derive(Default)]
struct Part<'f> {
    /// Where each run of bytes starts, without gaps.
    runs: Vec<(usize, &'f [u8])>,
    end: usize,
}

impl<'f> Part<'f> {
    fn push(&mut self, bytes: &'f [u8]) {
        self.runs.push((self.end, bytes));
        self.end += bytes.len();
    }

    /// Goes on from where a file may start.
    fn pad(&mut self) {
        const ZEROS: [u8; ALIGN] = [0; ALIGN];
        self.push(&ZEROS[..aligned(self.end) - self.end]);
    }

    /// Adds what lies at `at` to `to`.
    fn copy(&self, at: Range<usize>, to: &mut Part<'f>) {
        let first = self.runs.partition_point(|(s, b)| s + b.len() <= at.start);
        for (start, bytes) in &self.runs[first..] {
            if *start >= at.end {
                break;
            }
            let from = at.start.saturating_sub(*start);
            to.push(&bytes[from..bytes.len().min(at.end - start)]);
        }
    }

    fn runs(&self) -> impl Iterator<Item = &'f [u8]> {
        self.runs.iter().map(|(_, bytes)| *bytes)
    }
}

/// How the files of a segment lie in it.
pub(super) struct Layout<'f> {
    pub(super) region: Region,
    /// The head but for the table.
    head: Part<'f>,
    table: Vec<u8>,
    paged: Part<'f>,
}

impl<'f> Layout<'f> {
    /// For `files` by name, at the object's `offset`. With `pages`, what a search reads only a
    /// part of follows the head, which has copies of what opening it reads.
    pub(super) fn new(offset: u64, files: &[(&str, &'f [u8])], pages: bool) -> Self {
        let (mut head, mut paged) = (Part::default(), Part::default());
        let mut entries = Vec::new();
        let mut copied = BTreeSet::new();
        for &(name, bytes) in files {
            let is_paged = pages && is_paged(name, bytes.len() as u64);
            let part = if is_paged { &mut paged } else { &mut head };
            part.pad();
            let at = part.end;
            part.push(bytes);
            if is_paged {
                copied.extend(at / BLOCK..=(at + EDGE - 1) / BLOCK);
                copied.extend((part.end - EDGE) / BLOCK..=(part.end - 1) / BLOCK);
            }
            put_bytes(&mut entries, name.as_bytes());
            put_varint(&mut entries, at as u64 + u64::from(is_paged));
            put_varint(&mut entries, bytes.len() as u64);
        }
        head.pad();
        let mut table = Vec::new();
        if paged.end > 0 {
            put_varint(&mut table, copied.len() as u64);
        }
        for page in copied {
            put_varint(&mut table, page as u64);
            let at = page * BLOCK;
            paged.copy(at..at + copy_len(page, paged.end), &mut head);
        }
        table.append(&mut entries);
        let region = Region {
            offset,
            len: (head.end + table.len()) as u64,
            table: table.len() as u32,
            paged: paged.end as u64,
        };
        Layout {
            region,
            head,
            table,
            paged,
        }
    }

    /// Every run of the segment's bytes, in order.
    pub(super) fn runs(&self) -> impl Iterator<Item = &[u8]> {
        let table = std::iter::once(&self.table[..]);
        self.head.runs().chain(table).chain(self.paged.runs())
    }
}
