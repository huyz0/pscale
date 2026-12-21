//! Rows copied out of the engine in one hold of the mutex.

/// How far a scan goes before it lets others in.
const CHUNK_BYTES: usize = 64 << 10;
const CHUNK_ROWS: usize = 1024;

/// A part of a scan: rows in key order, their bytes back to back, and where to go on. Reused
/// from call to call, it allocates nothing once warm.
#[derive(Debug, Default)]
pub struct Chunk {
    data: Vec<u8>,
    /// Where each row's key ends, and its value.
    ends: Vec<(usize, usize)>,
    /// The last key taken, when the range may hold more.
    resume: Vec<u8>,
    started: bool,
    more: bool,
}

impl Chunk {
    /// An empty chunk, at the start of a scan.
    pub fn new() -> Self {
        Self::default()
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
        self.more
    }

    /// Goes back to the start of a scan, keeping the buffers.
    pub fn restart(&mut self) {
        self.clear();
        self.started = false;
        self.more = false;
    }

    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.ends.clear();
    }

    /// The key to go on after, unless this is the scan's first chunk.
    pub(crate) fn after(&self) -> Option<&[u8]> {
        self.started.then_some(&*self.resume)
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
        self.more = full;
        self.started = true;
        if full {
            let last = self.ends.len() - 1;
            let mut resume = std::mem::take(&mut self.resume);
            resume.clear();
            resume.extend_from_slice(self.row(last).0);
            self.resume = resume;
        }
    }
}
