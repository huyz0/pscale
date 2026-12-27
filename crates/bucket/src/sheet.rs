//! Many rows of one commit in one piece of memory: how a table that is filled, or an index that is
//! built, goes from who makes its rows to the log and into memory (decision OQ-109).
//!
//! Its bytes are those that a commit record has for the same rows, `klen u32 | key | vlen u32 |
//! value` each and big-endian, so that the log takes them as they lie. Beside them is where each row
//! starts, and the head of its key: the eight bytes behind what all its keys have in common.

use pscale_sst::block::prefetch;

/// About the bytes of rows in one.
pub const SHEET_BYTES: usize = 256 << 10;
/// Fewer rows than this are not worth one.
pub const SHEET_ROWS: usize = 64;

/// The bytes of a cache line.
const LINE: usize = 64;
/// The heads that one of the upper ones stands for.
const STEP: usize = 16;

/// A row: its key and its value.
pub type Row<'a> = (&'a [u8], &'a [u8]);

/// Rows with values, in rising order of their keys; one at least.
#[derive(Debug, PartialEq, Eq)]
pub struct Sheet {
    bytes: Vec<u8>,
    at: Vec<u32>,
    heads: Vec<u64>,
    /// Every [`STEP`]th head.
    upper: Vec<u64>,
    /// How many bytes all keys have in common at their start.
    skip: usize,
    /// The longest key and the longest value.
    longest: (usize, usize),
}

/// What became of a row that was to be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    /// It is there.
    Yes,
    /// There is no room: it goes into another sheet.
    Full,
    /// Its key is not above the last one.
    NotAbove,
}

/// A sheet that is still written.
#[derive(Debug, Default)]
pub struct SheetWriter {
    bytes: Vec<u8>,
    at: Vec<u32>,
    longest: (usize, usize),
}

fn len_at(bytes: &[u8], at: usize) -> usize {
    let len = bytes[at..].first_chunk().expect("a length");
    u32::from_be_bytes(*len) as usize
}

/// The row that starts at `at`, and where it ends.
#[inline]
fn row_at(bytes: &[u8], at: usize) -> (Row<'_>, usize) {
    let key = at + 4..at + 4 + len_at(bytes, at);
    let value = key.end + 4..key.end + 4 + len_at(bytes, key.end);
    let end = value.end;
    ((&bytes[key], &bytes[value]), end)
}

#[inline]
fn head(key: &[u8], skip: usize) -> u64 {
    let rest = &key[skip..];
    if let Some(all) = rest.first_chunk() {
        return u64::from_be_bytes(*all);
    }
    let mut some = [0; 8];
    some[..rest.len()].copy_from_slice(rest);
    u64::from_be_bytes(some)
}

fn common(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

impl SheetWriter {
    /// Adds a row whose key is above those there. The first one always has room.
    #[inline]
    pub fn push(&mut self, key: &[u8], value: &[u8]) -> Added {
        let last = self.at.last();
        let last = last.map(|at| row_at(&self.bytes, *at as usize).0.0);
        if self.has_room(key, value) && last.is_some_and(|last| *last >= *key) {
            return Added::NotAbove;
        }
        self.push_above(key, value)
    }

    fn has_room(&self, key: &[u8], value: &[u8]) -> bool {
        self.at.is_empty() || self.bytes.len() + 8 + key.len() + value.len() <= SHEET_BYTES
    }

    /// [`SheetWriter::push`] of a row whose key the caller knows to be above those there.
    #[inline]
    pub fn push_above(&mut self, key: &[u8], value: &[u8]) -> Added {
        if !self.has_room(key, value) {
            return Added::Full;
        }
        match self.at.last() {
            None => {
                let len = 8 + key.len() + value.len();
                self.bytes.reserve_exact(len.max(SHEET_BYTES));
            }
            Some(last) => {
                debug_assert!(*row_at(&self.bytes, *last as usize).0.0 < *key);
            }
        }
        let size = |n: usize| u32::try_from(n).expect("a row below 4 GiB").to_be_bytes();
        self.at.push(self.bytes.len() as u32);
        self.bytes.extend_from_slice(&size(key.len()));
        self.bytes.extend_from_slice(key);
        self.bytes.extend_from_slice(&size(value.len()));
        self.bytes.extend_from_slice(value);
        let (k, v) = self.longest;
        self.longest = (k.max(key.len()), v.max(value.len()));
        Added::Yes
    }

    /// How many rows it has.
    pub fn len(&self) -> usize {
        self.at.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    /// The rows, and an empty writer in its place; none if there are none.
    pub fn take(&mut self) -> Option<Sheet> {
        let mut w = std::mem::take(self);
        self.at.reserve(w.at.len());
        if w.bytes.len() < w.bytes.capacity() / 4 * 3 {
            w.bytes.shrink_to_fit();
        }
        Sheet::new(w.bytes, w.at, w.longest)
    }
}

impl Sheet {
    fn new(bytes: Vec<u8>, at: Vec<u32>, longest: (usize, usize)) -> Option<Self> {
        let key = |at: &u32| row_at(&bytes, *at as usize).0.0;
        let skip = common(key(at.first()?), key(at.last()?));
        let heads: Vec<u64> = at.iter().map(|at| head(key(at), skip)).collect();
        let upper = heads.iter().step_by(STEP).copied().collect();
        Some(Self {
            bytes,
            at,
            heads,
            upper,
            skip,
            longest,
        })
    }

    /// The rows as a commit record has them.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The memory that it takes.
    pub fn size(&self) -> usize {
        let beside = self.at.capacity() * size_of::<u32>();
        let heads = self.heads.capacity() + self.upper.capacity();
        self.bytes.capacity() + beside + heads * size_of::<u64>()
    }

    /// How many rows it has.
    #[expect(clippy::len_without_is_empty, reason = "there is one at least")]
    pub fn len(&self) -> usize {
        self.at.len()
    }

    /// The bytes of its longest key and of its longest value.
    pub fn longest(&self) -> (usize, usize) {
        self.longest
    }

    /// The bytes of all keys and values.
    pub fn content(&self) -> usize {
        self.bytes.len() - 8 * self.len()
    }

    /// The row at `i`.
    ///
    /// # Panics
    ///
    /// If there are not so many.
    #[inline]
    pub fn row(&self, i: usize) -> Row<'_> {
        row_at(&self.bytes, self.at[i] as usize).0
    }

    /// The lowest key.
    pub fn first(&self) -> &[u8] {
        self.row(0).0
    }

    /// The highest key.
    pub fn last(&self) -> &[u8] {
        self.row(self.len() - 1).0
    }

    /// The rows from `from` up to `to`, whose memory it asks for ahead.
    #[inline]
    pub fn rows(&self, from: usize, to: usize) -> impl Iterator<Item = Row<'_>> {
        const AHEAD: usize = 512;
        let at = &self.at[from..to];
        let start = at.first().map_or(0, |at| *at as usize);
        let end = self.at.get(to).map_or(self.bytes.len(), |at| *at as usize);
        let bytes = &self.bytes[..end];
        let first = &bytes[start..end.min(start + AHEAD)];
        first.chunks(LINE).for_each(|line| prefetch(line.first()));
        at.iter().map(move |at| {
            let at = *at as usize;
            prefetch(bytes.get(at + AHEAD));
            row_at(bytes, at).0
        })
    }

    /// Its first `n` rows; none if that is none.
    pub fn cut(&self, n: usize) -> Option<Self> {
        let end = self.at.get(n).map_or(self.bytes.len(), |at| *at as usize);
        let at = self.at[..n.min(self.len())].to_vec();
        Self::new(self.bytes[..end].to_vec(), at, self.longest)
    }

    /// The rows that the writes of a commit record begin with, `left` of them, and the bytes behind them: up
    /// to a delete, a key that is not above the one before, or a full sheet. If those are too few for a
    /// sheet it says how many writes that is about: one at least.
    ///
    /// # Panics
    ///
    /// If `bytes` are not `left` whole writes.
    pub fn of_record(bytes: &[u8], left: usize) -> Result<(Self, &[u8]), usize> {
        let (mut end, mut n) = (0, 0);
        let (mut last, mut longest): (&[u8], _) = (&[], (0, 0));
        let mut at = Vec::new();
        while n < left {
            let key = &bytes[end + 4..][..len_at(bytes, end)];
            let behind = end + 4 + key.len();
            if len_at(bytes, behind) == u32::MAX as usize || (n > 0 && *key <= *last) {
                break;
            }
            let ((_, value), next) = row_at(bytes, end);
            if n > 0 && next > SHEET_BYTES {
                break;
            }
            if n == SHEET_ROWS {
                // Only now it is sure to be one: most commits have no room to be made for them.
                at.reserve(left.min(SHEET_BYTES / (next / n)));
            }
            at.push(end as u32);
            longest = (longest.0.max(key.len()), longest.1.max(value.len()));
            (last, end, n) = (key, next, n + 1);
        }
        if n < SHEET_ROWS {
            return Err(n.max(1));
        }
        let sheet = Self::new(bytes[..end].to_vec(), at, longest).expect("it has rows");
        Ok((sheet, &bytes[end..]))
    }
}

mod find;
pub(crate) use find::Aim;
#[cfg(test)]
mod tests;
