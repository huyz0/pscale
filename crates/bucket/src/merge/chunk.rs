//! The memory part of one step of a scan.

use pscale_sst::KeyRange;

/// Rows a chunk's memory part holds at most, unless its caller stops it earlier.
pub const CHUNK_ROWS: usize = 2048;
/// Bytes a chunk's memory part may reach before it is cut.
pub const CHUNK_BYTES: usize = 64 * 1024;
/// Keys without a visible version a chunk's memory part may pass before it is cut: its caller
/// holds the engine while it looks.
pub const CHUNK_PASSED: usize = 16 * 1024;

/// What memory says of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Live,
    Deleted,
    /// Nothing the snapshot sees: the files may have a version it does.
    Unseen,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub(super) key: usize,
    pub(super) value: usize,
    pub(super) end: usize,
    pub(super) kind: Kind,
}

/// The memory part of one step of a scan: rows and deletes in key order, in one buffer that is
/// kept from chunk to chunk.
#[derive(Debug)]
pub struct Chunk {
    pub(super) buf: Vec<u8>,
    pub(super) slots: Vec<Slot>,
    pub(super) cut: bool,
    /// Rows it holds at most.
    pub(super) rows: usize,
    /// Keys passed.
    pub(super) passed: usize,
    /// The next stretch of the range without a row, before whose start this chunk ends.
    pub(super) gone: Option<KeyRange>,
    /// How many dead entries in a row are worth noting; 0: none are.
    pub(super) noted: u32,
}

impl Default for Chunk {
    fn default() -> Self {
        Self {
            buf: Vec::new(),
            slots: Vec::new(),
            cut: false,
            rows: CHUNK_ROWS,
            passed: 0,
            gone: None,
            noted: 0,
        }
    }
}

impl Chunk {
    /// The scan finds no row in `gone`, the first such part of its range: this chunk is to hold what
    /// lies before it, and the next one what follows it.
    pub fn go_around(&mut self, gone: Option<KeyRange>) {
        self.gone = gone;
    }

    /// The key before which the memory part ends, if not with the range.
    pub fn ends_before(&self) -> Option<&[u8]> {
        self.gone.as_ref().map(|g| &g.start[..])
    }

    /// So many dead entries in a row are worth to be told of ([`MergeScan::take_gone`](super::MergeScan::take_gone)).
    pub fn note_from(&mut self, least: u32) {
        self.noted = least;
    }

    /// Adds `key` with its visible version, a delete for none. False once the chunk is full:
    /// this row is its last, and the caller stops here.
    #[must_use = "a full chunk takes no more"]
    pub fn push(&mut self, key: &[u8], value: Option<&[u8]>) -> bool {
        let kind = match value {
            Some(_) => Kind::Live,
            None => Kind::Deleted,
        };
        self.add(key, value.unwrap_or(&[]), kind);
        self.cut = self.slots.len() >= self.rows || self.buf.len() >= CHUNK_BYTES;
        !self.cut
    }

    /// Passes `key`, of whose versions in memory the snapshot sees none. False once that makes
    /// the chunk full, as for [`Chunk::push`].
    #[must_use = "a full chunk takes no more"]
    pub fn pass(&mut self, key: &[u8]) -> bool {
        self.passed += 1;
        if self.passed == CHUNK_PASSED {
            self.add(key, &[], Kind::Unseen);
            self.cut = true;
        }
        !self.cut
    }

    fn add(&mut self, key: &[u8], value: &[u8], kind: Kind) {
        debug_assert!(!self.cut, "a cut chunk takes no more");
        let at = self.buf.len();
        self.buf.extend_from_slice(key);
        let mid = self.buf.len();
        self.buf.extend_from_slice(value);
        self.slots.push(Slot {
            key: at,
            value: mid,
            end: self.buf.len(),
            kind,
        });
    }

    /// Whether it was full before the caller had pushed all.
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// Its `i`th key with the row the snapshot sees, none for a delete; none after the last.
    #[inline]
    pub(crate) fn seen(&self, i: usize) -> Option<(&[u8], Option<&[u8]>)> {
        let s = self.slots.get(i).filter(|s| s.kind != Kind::Unseen)?;
        let live = s.kind == Kind::Live;
        let value = live.then(|| &self.buf[s.value..s.end]);
        Some((&self.buf[s.key..s.value], value))
    }

    pub(super) fn key(&self, i: usize) -> Option<&[u8]> {
        self.slots.get(i).map(|s| &self.buf[s.key..s.value])
    }

    pub(super) fn clear(&mut self) {
        self.buf.clear();
        self.slots.clear();
        self.cut = false;
        self.passed = 0;
        self.gone = None;
    }
}
