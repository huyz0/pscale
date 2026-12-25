//! Indexing the rows from before an index.

use lucene_mvcc::{Change, KeyRange, OpenOptions, VersionedIndex};

use super::{Definition, Result, cost, guarded};
use crate::memory::{Held, Room};
use crate::set::Segment;
use crate::{PackDirectory, PackWriter};

/// Writes segments of the rows that a reader at the index's `built_from` sees, while the index
/// takes commits ([`IndexSet::create`](crate::IndexSet::create)). Once the set has them
/// ([`IndexSet::complete`](crate::IndexSet::complete)), each instance takes them over.
///
/// Several can work side by side, each on some of the rows.
pub struct Build {
    room: Room,
    definition: Definition,
    range: Option<KeyRange>,
    inner: VersionedIndex,
    /// Bytes of the rows in it, and of their keys.
    rows: usize,
    keys: usize,
    buffers: Held,
}

fn empty(definition: &Definition, range: Option<&KeyRange>) -> Result<VersionedIndex> {
    let options = OpenOptions {
        range: range.cloned(),
        ..OpenOptions::default()
    };
    definition.open(&[], options)
}

fn keys(rows: &[Change]) -> usize {
    rows.iter().map(|r| r.key.len()).sum()
}

impl Build {
    /// Nothing yet, for the keys in `range`, or all.
    pub fn new(room: &Room, definition: &Definition, range: Option<KeyRange>) -> Result<Self> {
        Ok(Build {
            room: room.clone(),
            definition: definition.clone(),
            inner: empty(definition, range.as_ref())?,
            range,
            rows: 0,
            keys: 0,
            buffers: room.memory().hold(cost::INDEX)?,
        })
    }

    /// What the rows take, and to write them. With `more` what these may add to both.
    fn takes(&self, more: &[Change]) -> usize {
        let fields = self.definition.schema.fields().len();
        let (rows, buffered) = (self.inner.buffered() + more.len(), self.buffered_bytes());
        if rows == 0 {
            return cost::INDEX;
        }
        // The files are about as large as what is in the buffers, but for vectors and keys.
        let taken = self.taken().saturating_add(cost::changes(more) / 2);
        let files = taken
            .saturating_add(self.again(rows))
            .saturating_add(cost::keys(keys(more)));
        let write = cost::seal(rows, fields, taken, 0).saturating_add(files);
        let grown = if more.is_empty() {
            buffered
        } else {
            // Those that are full double.
            buffered
                .saturating_mul(2)
                .saturating_add(cost::changes(more))
        };
        cost::buffers(grown).saturating_add(write)
    }

    /// What is in the buffers, which may be half empty.
    fn taken(&self) -> usize {
        self.buffered_bytes().min(self.rows)
    }

    /// What the files of `rows` rows take beyond what their buffers do.
    fn again(&self, rows: usize) -> usize {
        let fields = self.definition.schema.fields().iter();
        let dims = fields.filter_map(|f| usize::try_from(f.vector_dimension).ok());
        let vectors: usize = dims.map(|dims| cost::vectors(rows, dims)).sum();
        vectors.saturating_add(cost::keys(self.keys))
    }

    /// Holds what [`Build::add`] takes for `rows` more, and [`Build::write`] after it, which then do
    /// not fail for want of memory.
    pub fn reserve(&mut self, rows: &[Change]) -> Result<()> {
        let bytes = self.takes(rows);
        Ok(self.buffers.resize(bytes)?)
    }

    /// Adds rows that were written by the commit at `ts`, each once, in any order of commits.
    /// Refused for want of memory, [`Build::write`] makes some.
    pub fn add(&mut self, ts: u64, rows: Vec<Change>) -> Result<()> {
        self.room.check()?;
        self.reserve(&rows)?;
        self.rows = self.rows.saturating_add(cost::changes(&rows) / 2);
        self.keys = self.keys.saturating_add(keys(&rows));
        let added = guarded(|| self.inner.apply(ts, rows));
        self.buffers.resize(self.takes(&[]))?;
        added
    }

    /// Bytes of rows that wait for [`Build::write`].
    pub fn buffered_bytes(&self) -> usize {
        self.inner.buffered_bytes()
    }

    /// Writes the rows added since the last call as a segment of `pack`; none if there are none.
    pub fn write(&mut self, pack: &mut PackWriter<'_>) -> Result<Option<Segment>> {
        // The files hold their own from here on.
        let files = self.taken() + self.again(self.inner.buffered());
        self.buffers.resize(self.takes(&[]).saturating_sub(files))?;
        let dir = PackDirectory::create(self.room.clone());
        let configure = &self.definition.configure;
        let sealed = guarded(|| self.inner.seal_with(&dir, 0, |w| configure(w)))?;
        let Some(stats) = sealed else {
            return Ok(None);
        };
        let segment = Segment {
            at: dir.seal_into(pack)?,
            heap: cost::open(stats.versions + stats.ends, dir.sizes()),
        };
        // Without what was written, which this need not search.
        self.inner = empty(&self.definition, self.range.as_ref())?;
        (self.rows, self.keys) = (0, 0);
        self.buffers.resize(cost::INDEX)?;
        Ok(Some(segment))
    }
}
