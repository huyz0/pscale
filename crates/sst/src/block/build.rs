//! [`BlockBuilder`]: a block's bytes, entry by entry.

use super::table::{KeySize, Shape, planned};
use super::{RESTART_INTERVAL, TRAILER};
use crate::codec::put_varint;
use crate::entry::EntryRef;
use crate::heads::common_prefix;

/// Builds one block in buffers it keeps between blocks.
#[derive(Debug)]
pub struct BlockBuilder {
    buf: Vec<u8>,
    restarts: Vec<u32>,
    last_key: Vec<u8>,
    keys: Vec<KeySize>,
    limit: usize,
    /// Whether blocks get head tables.
    tables: bool,
}

impl Default for BlockBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockBuilder {
    /// An empty builder of a block of any size.
    pub fn new() -> Self {
        Self::limited(usize::MAX)
    }

    /// An empty builder of blocks of at most `limit` bytes, unless one entry is longer.
    pub fn limited(limit: usize) -> Self {
        BlockBuilder {
            buf: Vec::new(),
            restarts: Vec::new(),
            last_key: Vec::new(),
            keys: Vec::new(),
            limit,
            tables: true,
        }
    }

    /// Whether its blocks get head tables: they do unless told otherwise.
    pub fn tables(mut self, on: bool) -> Self {
        self.tables = on;
        self
    }

    /// The table the entries so far call for.
    fn shape(&self) -> Option<Shape> {
        let on = self.tables.then_some(());
        on.and_then(|()| Shape::of(&self.keys, self.buf.len()))
    }

    /// Entries added since the last reset.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// True when no entry has been added since the last reset.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The block's size without its head table.
    fn bare(&self) -> usize {
        self.buf.len() + 4 * self.restarts.len() + TRAILER
    }

    /// The table the block gets if finished now: none that takes it past its limit.
    fn table(&self) -> Option<Shape> {
        let s = self.shape()?;
        (self.bare() + s.size(self.len()) <= self.limit).then_some(s)
    }

    /// The block's size if finished now, with the head table its page gets.
    pub fn size(&self) -> usize {
        self.bare() + self.table().map_or(0, |s| s.size(self.len()))
    }

    /// Whether the block stays within its limit once `e` is added. Always if it is empty.
    pub fn fits(&self, e: &EntryRef<'_>) -> bool {
        let most = 3 * 10 + e.key.len() + 9 + e.value.len() + 4;
        let bare = self.bare() + most;
        if self.is_empty() || bare + Shape::most(self.buf.len() + most) <= self.limit {
            return true;
        }
        // Near the limit the table counts as what it is now, and what one entry adds to it.
        let table = self.shape();
        bare + table.map_or(0, |s| s.size(self.len() + 1)) <= self.limit
    }

    /// Appends `e`, which the caller has checked sorts after the previous entry.
    pub fn add(&mut self, e: &EntryRef<'_>) {
        self.add_after(e, common_prefix(&self.last_key, e.key));
    }

    /// [`BlockBuilder::add`], given how many leading bytes `e`'s key has in common with the one
    /// before it in the block; 0 for the first.
    pub(crate) fn add_after(&mut self, e: &EntryRef<'_>, common: usize) {
        let n = self.len();
        let at = self.buf.len() as u32;
        let shared = if n.is_multiple_of(RESTART_INTERVAL) {
            self.restarts.push(at);
            0
        } else {
            common
        };
        put_varint(&mut self.buf, shared as u64);
        put_varint(&mut self.buf, (e.key.len() - shared) as u64);
        put_varint(&mut self.buf, e.value.len() as u64);
        self.buf.extend_from_slice(&e.key[shared..]);
        self.buf.extend_from_slice(&e.ts.to_be_bytes());
        self.buf.push(e.kind as u8);
        self.buf.extend_from_slice(e.value);
        self.last_key.truncate(common);
        self.last_key.extend_from_slice(&e.key[common..]);
        self.keys.push(KeySize {
            len: e.key.len() as u16,
            common: common as u16,
        });
    }

    /// Appends what follows the entries and returns the finished block, as it is stored: without
    /// its head table, which [`fill`](super::fill) makes. `reset` before reuse.
    pub fn finish(&mut self) -> &[u8] {
        let table = self.table();
        for r in &self.restarts {
            self.buf.extend_from_slice(&r.to_le_bytes());
        }
        let restarts = self.restarts.len() as u32;
        let about = table.map_or([0; 4], |s| planned(s, self.keys.len()));
        self.buf.extend_from_slice(&restarts.to_le_bytes());
        self.buf.extend_from_slice(&about);
        &self.buf
    }

    /// Empties the builder, keeping its buffers.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.restarts.clear();
        self.last_key.clear();
        self.keys.clear();
    }
}
