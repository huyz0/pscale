//! Rows copied out of the engine in one hold of the lock, or out of it and the files.

use std::ops::{Bound, ControlFlow};

use pscale_txn::wire::Wire;
use pscale_txn::{Memory, Step};

use crate::merge::Merge;
use crate::part::Asked;

/// How far a scan goes before it lets others in.
pub(crate) const CHUNK_BYTES: usize = 64 << 10;
pub(crate) const CHUNK_ROWS: usize = 1024;

/// A part of a scan: rows in key order, their bytes back to back, and where to go on. It belongs
/// to one scan until [`Chunk::restart`]: once the scan is over, further calls give no rows.
/// Reused from call to call, its buffers grow only to the largest chunk.
#[derive(Debug, Default)]
pub struct Chunk {
    data: Vec<u8>,
    /// Where each row's key ends, and its value.
    ends: Vec<(usize, usize)>,
    /// The last key taken, when the range may hold more.
    resume: Vec<u8>,
    at: At,
    /// The scan goes on over memory and files together.
    pub(crate) merge: Option<Box<Merge>>,
    /// The scan is sure to go to its end.
    pub(crate) whole: bool,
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
        self.ends.len()
    }

    /// Whether it holds no row.
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Row `i`'s key and value.
    pub fn row(&self, i: usize) -> (&[u8], &[u8]) {
        let start = i.checked_sub(1).map_or(0, |p| self.ends[p].1);
        let (key, value) = self.ends[i];
        (&self.data[start..key], &self.data[key..value])
    }

    /// Whether the scan has rows after these.
    pub fn more(&self) -> bool {
        self.at == At::Middle
    }

    /// Bytes of its rows, and of those on their way here from another node.
    pub fn held(&self) -> usize {
        let coming = self.ahead.as_ref();
        self.data.len() + coming.map_or(0, |_| CHUNK_BYTES.max(self.data.len()))
    }

    /// Gives up the files a scan holds open, for one that rests for long (a suspended portal):
    /// it goes on after the last row all the same.
    pub fn rest(&mut self) {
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

    /// Writes the rows it holds and whether there are more, for [`Chunk::fill_with`].
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        self.more().put(out);
        self.ends.put(out);
        out.extend_from_slice(&self.data);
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
            last = value;
            self.ends.push((key, value));
        }
        if last != b.len() || more && self.is_empty() {
            return None;
        }
        self.data.extend_from_slice(b);
        self.finish(more);
        Some(())
    }

    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.ends.clear();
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
        self.data.extend_from_slice(key);
        let k = self.data.len();
        self.data.extend_from_slice(value);
        self.ends.push((k, self.data.len()));
        self.data.len() < CHUNK_BYTES && self.ends.len() < CHUNK_ROWS
    }

    /// Ends a fill: `full` if it stopped before the range's end.
    pub(crate) fn finish(&mut self, full: bool) {
        self.at = if full { At::Middle } else { At::End };
        if !full {
            self.merge = None;
        }
        if full {
            let last = self.ends.len() - 1;
            let mut resume = std::mem::take(&mut self.resume);
            resume.clear();
            resume.extend_from_slice(self.row(last).0);
            self.resume = resume;
        }
    }
}

/// What a scan calls per row.
type Visit<'a> = &'a mut dyn FnMut(&[u8], &[u8]) -> ControlFlow<()>;

/// Rows between two looks at whether others wait: some microseconds.
const LOOK_ROWS: usize = 32;

/// Fills `chunk` from `scan`, which starts at the bound it is given; a few rows are enough once
/// others are `waiting`.
pub(crate) fn fill<E>(
    chunk: &mut Chunk,
    start: Bound<&[u8]>,
    waiting: impl Fn() -> bool,
    scan: impl FnOnce(Bound<&[u8]>, Visit<'_>) -> Result<Step<Memory<()>>, E>,
) -> Result<Step<Memory<()>>, E> {
    chunk.clear();
    if chunk.is_done() {
        return Ok(Step::Done(Memory::Has(())));
    }
    // The key to go on after is read while rows are pushed.
    let after = chunk.after().map(<[u8]>::to_vec);
    let from = after.as_deref().map_or(start, Bound::Excluded);
    let mut full = false;
    let step = scan(from, &mut |k, v| {
        let more = chunk.push(k, v);
        if more && !(chunk.len().is_multiple_of(LOOK_ROWS) && waiting()) {
            ControlFlow::Continue(())
        } else {
            full = true;
            ControlFlow::Break(())
        }
    })?;
    if step == Step::Done(Memory::Has(())) {
        chunk.finish(full);
    }
    Ok(step)
}
