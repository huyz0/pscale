//! Rows copied out of the engine in one hold of the lock, or out of it and the files.

mod fill;

use std::ops::Range;

use bytes::Bytes;
use pscale_sst::block::{Key, Slack, TARGET_BLOCK};
use pscale_txn::wire::Wire;

use crate::merge::Merge;
use crate::part::Asked;
pub(crate) use fill::fill;

/// How far a scan goes before it lets others in.
pub(crate) const CHUNK_BYTES: usize = 64 << 10;
pub(crate) const CHUNK_ROWS: usize = 1024;

/// A value of so many bytes stays in the page of the cache it lies in, held until the chunk is
/// filled again: a copy of it costs more than the rest of its row.
const LEND: usize = 64;

/// The most pages a chunk holds: where few rows of each are live it copies instead.
pub(crate) const PAGES: usize = 16;

/// A value in the chunk's data.
const COPIED: u32 = u32::MAX;

/// Where a row's bytes are: a chunk and a page are a few megabytes at most.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    /// Its key, in the chunk's data.
    key: (u32, u32),
    /// Its value, in the data or in a page.
    value: (u32, u32),
    /// Which page it is in, or [`COPIED`].
    page: u32,
}

/// A part of a scan: rows in key order, and where to go on. It belongs
/// to one scan until [`Chunk::restart`]: once the scan is over, further calls give no rows.
/// Reused from call to call, its buffers grow only to the largest chunk.
#[derive(Debug, Default)]
pub struct Chunk {
    /// Keys, and the values that were copied.
    data: Vec<u8>,
    rows: Vec<Row>,
    /// Pages of the cache some values lie in, and the bytes of those.
    pages: Vec<Bytes>,
    lent: usize,
    /// How many of them are cut down to one value: what they hold is a block more.
    cut: usize,
    /// The last key taken, when the range may hold more.
    resume: Vec<u8>,
    at: At,
    /// The scan goes on over memory and files together.
    pub(crate) merge: Option<Box<Merge>>,
    /// The rows it takes at most, if few are expected to be read; 0 for no such bound.
    few: usize,
    /// Nobody reads its rows' keys: a full chunk has that of its last row, to go on after, and the
    /// others are empty.
    keyless: bool,
    /// The scan is sure to go to its end.
    pub(crate) whole: bool,
    /// The keys looked up all have rows.
    pub(crate) known: bool,
    /// The scan goes on on another node, by its number there, and the next chunk is on its way.
    pub(crate) ahead: Option<(u64, Asked)>,
}

/// Where the scan stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum At {
    #[default]
    Start,
    /// After `resume`.
    Middle,
    End,
}

impl Chunk {
    /// The bytes of a full one, but for its last row.
    pub const BYTES: usize = CHUNK_BYTES;

    /// An empty chunk, at the start of a scan.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same for a scan sure to go to its end, a part of a larger one: it reads files in
    /// their largest pieces from the start.
    pub fn whole() -> Self {
        Self {
            whole: true,
            ..Self::default()
        }
    }

    /// For lookups of keys that all have rows, such as an index gives. A wrong word makes them slower,
    /// not wrong.
    pub fn known() -> Self {
        Self {
            known: true,
            ..Self::default()
        }
    }

    /// Leaves out the keys of the rows it takes from now on, for a reader of the values alone:
    /// [`Chunk::row`] may give an empty one.
    pub fn keyless(&mut self) {
        self.keyless = true;
    }

    /// The scan will likely stop after `rows` rows: its first chunk holds no more, and the next
    /// ones four times as many each.
    pub fn expect(&mut self, rows: usize) {
        self.few = if rows < CHUNK_ROWS { rows.max(1) } else { 0 };
    }

    /// Rows it takes at most.
    pub(crate) fn most(&self) -> usize {
        match self.few {
            0 => CHUNK_ROWS,
            few => few,
        }
    }

    /// The last key of a scan with rows after these ([`Chunk::more`]).
    pub fn last(&self) -> Option<&[u8]> {
        self.after()
    }

    /// Ends the scan with the rows held: what follows is read by others.
    pub fn end(&mut self) {
        self.at = At::End;
        self.merge = None;
    }

    /// Rows held.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether it holds no row.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Row `i`'s key and value.
    pub fn row(&self, i: usize) -> (&[u8], &[u8]) {
        let r = &self.rows[i];
        let from = match r.page {
            COPIED => &self.data[..],
            page => &self.pages[page as usize],
        };
        let (key, value) = (r.key, r.value);
        (
            &self.data[key.0 as usize..key.1 as usize],
            &from[value.0 as usize..value.1 as usize],
        )
    }

    /// Adds the values of the rows in `range` to `out`.
    pub fn values<'a>(&'a self, range: Range<usize>, out: &mut Vec<&'a [u8]>) {
        out.extend(self.rows[range].iter().map(|r| {
            let from = match r.page {
                COPIED => &self.data[..],
                page => &self.pages[page as usize],
            };
            &from[r.value.0 as usize..r.value.1 as usize]
        }));
    }

    /// Whether the scan has rows after these.
    pub fn more(&self) -> bool {
        self.at == At::Middle
    }

    /// Whether the scan was broken off early, as others waited: a few rows, with more after them.
    pub fn is_short(&self) -> bool {
        self.more() && self.len() < CHUNK_ROWS / 4 && self.bytes() < CHUNK_BYTES / 4
    }

    /// Bytes it keeps: its rows with the whole pages some lie in, and the rows on their way here
    /// from another node.
    pub fn held(&self) -> usize {
        let coming = self.ahead.as_ref();
        let pages: usize = self.pages.iter().map(|p| p.len()).sum();
        let pages = pages + self.cut * TARGET_BLOCK;
        self.data.len() + pages + coming.map_or(0, |_| CHUNK_BYTES.max(self.bytes()))
    }

    /// Bytes of its rows, wherever they lie, and of those not taken yet.
    pub fn bytes(&self) -> usize {
        self.data.len() + self.lent
    }

    /// Gives up the pages of the cache that a scan holds while its caller waits for another (a
    /// suspended portal). The next chunk takes them again, from the cache if they are still there,
    /// and no more is read than without.
    pub fn pause(&mut self) {
        self.keep();
        if let Some(m) = &mut self.merge {
            m.pause();
        }
    }

    /// Gives up its place in the files as well, so that those a merge replaced can be deleted, for
    /// a scan that rests for long: it goes on after the last row all the same, but reads as one
    /// that begins there.
    pub fn rest(&mut self) {
        self.keep();
        self.merge = None;
        self.ahead = None;
    }

    /// Goes back to the start of a scan, keeping the buffers.
    pub fn restart(&mut self) {
        self.clear();
        self.merge = None;
        self.ahead = None;
        self.at = At::Start;
    }

    /// The chunk of a scan that goes on after the key `after`.
    pub(crate) fn resumed(after: &[u8]) -> Self {
        Self {
            resume: after.to_vec(),
            at: At::Middle,
            ..Self::default()
        }
    }

    /// Copies the values that lie in pages, and lets go of those.
    fn keep(&mut self) {
        self.data.reserve(self.lent);
        for r in &mut self.rows {
            if r.page == COPIED {
                continue;
            }
            let at = self.data.len() as u32;
            let value = &self.pages[r.page as usize][r.value.0 as usize..r.value.1 as usize];
            self.data.extend_from_slice(value);
            (r.value, r.page) = ((at, self.data.len() as u32), COPIED);
        }
        self.pages.clear();
        (self.lent, self.cut) = (0, 0);
    }

    /// Writes the rows it holds and whether there are more, for [`Chunk::fill_with`]: where each
    /// key ends and its value, then the bytes of all of them back to back.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        self.more().put(out);
        self.len().put(out);
        let mut end = 0;
        for i in 0..self.len() {
            let (key, value) = self.row(i);
            let ends = (end + key.len(), end + key.len() + value.len());
            ends.put(out);
            end = ends.1;
        }
        out.reserve(end);
        for i in 0..self.len() {
            let (key, value) = self.row(i);
            out.extend_from_slice(key);
            out.extend_from_slice(value);
        }
    }

    /// Takes the rows another node put; `None` if they are none.
    pub(crate) fn fill_with(&mut self, mut b: &[u8]) -> Option<()> {
        let more = bool::take(&mut b)?;
        self.clear();
        let mut last = 0;
        for _ in 0..usize::take(&mut b)? {
            let (key, value) = <(usize, usize)>::take(&mut b)?;
            if key < last || value < key {
                return None;
            }
            self.rows.push(Row {
                key: (last as u32, key as u32),
                value: (key as u32, value as u32),
                page: COPIED,
            });
            last = value;
        }
        if last != b.len() || more && self.is_empty() {
            return None;
        }
        self.data.extend_from_slice(b);
        self.finish(more);
        Some(())
    }

    /// Lets go of its rows: the scan goes on after them.
    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.rows.clear();
        self.pages.clear();
        (self.lent, self.cut) = (0, 0);
    }

    /// The key to go on after, unless this is the scan's first chunk.
    pub(crate) fn after(&self) -> Option<&[u8]> {
        (self.at == At::Middle).then_some(&*self.resume)
    }

    /// Whether the scan is over.
    pub(crate) fn is_done(&self) -> bool {
        self.at == At::End
    }

    /// Takes a row; false once the chunk is full with it.
    pub(crate) fn push(&mut self, key: &[u8], value: &[u8]) -> bool {
        let named = self.name(Key::whole(key));
        let value = self.copy(Slack::new(value, value.len()));
        let row = Row {
            key: named,
            value,
            page: COPIED,
        };
        self.take(row, Key::whole(key))
    }

    /// The place of a row's key, if the row has one.
    #[inline]
    fn name(&mut self, key: Key<'_>) -> (u32, u32) {
        match self.keyless {
            true => (0, 0),
            false => self.copy_key(key),
        }
    }

    #[inline]
    fn copy_key(&mut self, key: Key<'_>) -> (u32, u32) {
        let from = self.data.len() as u32;
        key.append_to(&mut self.data);
        (from, self.data.len() as u32)
    }

    /// Gives the last row its key after all: the scan goes on after it.
    pub(crate) fn end_at(&mut self, key: Key<'_>) {
        if self.keyless {
            let key = self.copy_key(key);
            self.rows.last_mut().expect("a row").key = key;
        }
    }

    /// [`Chunk::push`] of a row whose value lies at `at` in `page`.
    #[inline]
    pub(crate) fn push_from(&mut self, key: Key<'_>, page: &Bytes, at: Range<usize>) -> bool {
        let named = self.name(key);
        let held = self.pages.last().map(|p| p.as_ptr()) == Some(page.as_ptr());
        if at.len() < LEND || !held && self.pages.len() == PAGES {
            let value = self.copy(Slack::new(&page[at.start..], at.len()));
            let row = Row {
                key: named,
                value,
                page: COPIED,
            };
            return self.take(row, key);
        }
        if !held {
            self.pages.push(page.clone());
        }
        self.lent += at.len();
        let row = Row {
            key: named,
            value: (at.start as u32, at.end as u32),
            page: self.pages.len() as u32 - 1,
        };
        self.take(row, key)
    }

    /// Copies a row that is not taken yet ([`Chunk::add`]).
    pub(crate) fn copied(&mut self, key: &[u8], value: &[u8]) -> Row {
        Row {
            key: self.copy(Slack::new(key, key.len())),
            value: self.copy(Slack::new(value, value.len())),
            page: COPIED,
        }
    }

    /// The same for a value that lies in a page of the cache: it stays there, unless it is short.
    pub(crate) fn lent(&mut self, key: &[u8], value: Bytes) -> Row {
        if value.len() < LEND {
            return self.copied(key, &value);
        }
        self.lent += value.len();
        self.cut += 1;
        let row = Row {
            key: self.copy(Slack::new(key, key.len())),
            value: (0, value.len() as u32),
            page: self.pages.len() as u32,
        };
        self.pages.push(value);
        row
    }

    /// Takes a row after the others, and answers its bytes.
    pub(crate) fn add(&mut self, row: Row) -> usize {
        self.rows.push(row);
        (row.key.1 - row.key.0 + row.value.1 - row.value.0) as usize
    }

    #[inline]
    fn copy(&mut self, bytes: Slack<'_>) -> (u32, u32) {
        let from = self.data.len() as u32;
        bytes.append_to(&mut self.data);
        (from, self.data.len() as u32)
    }

    #[inline]
    fn take(&mut self, row: Row, key: Key<'_>) -> bool {
        self.rows.push(row);
        let more = self.bytes() < CHUNK_BYTES && self.rows.len() < self.most();
        if !more {
            self.end_at(key);
        }
        more
    }

    /// Ends a fill: `full` if it stopped before the range's end.
    pub(crate) fn finish(&mut self, full: bool) {
        self.at = if full { At::Middle } else { At::End };
        self.expect(self.most().saturating_mul(4));
        if !full {
            self.merge = None;
        }
        if full {
            let last = self.rows.len() - 1;
            let mut resume = std::mem::take(&mut self.resume);
            resume.clear();
            resume.extend_from_slice(self.row(last).0);
            self.resume = resume;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a node says a chunk is, with these ends of keys and values.
    fn said(more: bool, ends: &[(usize, usize)], data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        more.put(&mut b);
        ends.to_vec().put(&mut b);
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn a_chunk_from_another_node_is_whole_or_none() {
        let mut c = Chunk::new();
        // An empty key, value or row is one all the same.
        for ends in [
            &[(1, 3), (4, 6)][..],
            &[(0, 6)],
            &[(6, 6)],
            &[(6, 6), (6, 6)],
        ] {
            assert_eq!(
                c.fill_with(&said(true, ends, b"abcdef")),
                Some(()),
                "{ends:?}"
            );
            assert_eq!((c.len(), c.more()), (ends.len(), true));
        }
        assert_eq!(c.fill_with(&said(false, &[], b"")), Some(()));
        for (more, ends) in [
            // A key that ends before the row before it does, or after its value.
            (false, &[(1, 3), (2, 6)][..]),
            (false, &[(4, 3), (4, 6)]),
            (false, &[(7, 6)]),
            // Rows of fewer bytes than there are, or of more.
            (false, &[(1, 5)]),
            (false, &[(1, 7)]),
            (true, &[]),
            (false, &[]),
        ] {
            assert_eq!(c.fill_with(&said(more, ends, b"abcdef")), None, "{ends:?}");
        }
        assert_eq!(
            c.fill_with(&said(true, &[], b"")),
            None,
            "more after nothing"
        );
    }
}
