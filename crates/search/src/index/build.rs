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
    buffers: Held,
}

fn empty(definition: &Definition, range: Option<&KeyRange>) -> Result<VersionedIndex> {
    let options = OpenOptions {
        range: range.cloned(),
        ..OpenOptions::default()
    };
    definition.open(&[], options)
}

impl Build {
    /// Nothing yet, for the keys in `range`, or all.
    pub fn new(room: &Room, definition: &Definition, range: Option<KeyRange>) -> Result<Self> {
        Ok(Build {
            room: room.clone(),
            definition: definition.clone(),
            inner: empty(definition, range.as_ref())?,
            range,
            buffers: room.memory().hold(cost::INDEX)?,
        })
    }

    /// What the rows take, and to write them with `more`, whose buffers take `bytes`.
    fn takes(&self, more: usize, bytes: usize) -> usize {
        let fields = self.definition.schema.fields().len();
        let (rows, buffered) = (self.inner.buffered() + more, self.buffered_bytes());
        if rows == 0 {
            return cost::INDEX;
        }
        // The files are about as large as the buffers, but for vectors.
        let taken = buffered.saturating_add(bytes);
        let files = taken.saturating_add(self.again(rows));
        let write = cost::seal(rows, fields, taken, 0).saturating_add(files);
        let buffers = cost::buffers(buffered).saturating_add(bytes);
        buffers.saturating_add(write)
    }

    /// What the files of `rows` rows take beyond what their buffers do.
    fn again(&self, rows: usize) -> usize {
        let fields = self.definition.schema.fields().iter();
        let dims = fields.filter_map(|f| usize::try_from(f.vector_dimension).ok());
        dims.map(|dims| cost::vectors(rows, dims)).sum()
    }

    /// Holds what [`Build::add`] takes for `rows` more, and [`Build::write`] after it, which then do
    /// not fail for want of memory.
    pub fn reserve(&mut self, rows: &[Change]) -> Result<()> {
        let bytes = self.takes(rows.len(), cost::changes(rows));
        Ok(self.buffers.resize(bytes)?)
    }

    /// Adds rows that were written by the commit at `ts`, each once, in any order of commits.
    /// Refused for want of memory, [`Build::write`] makes some.
    pub fn add(&mut self, ts: u64, rows: Vec<Change>) -> Result<()> {
        self.room.check()?;
        self.reserve(&rows)?;
        let added = guarded(|| self.inner.apply(ts, rows));
        self.buffers.resize(self.takes(0, 0))?;
        added
    }

    /// Bytes of rows that wait for [`Build::write`].
    pub fn buffered_bytes(&self) -> usize {
        self.inner.buffered_bytes()
    }

    /// Writes the rows added since the last call as a segment of `pack`; none if there are none.
    pub fn write(&mut self, pack: &mut PackWriter<'_>) -> Result<Option<Segment>> {
        // The files hold their own from here on.
        let files = self.buffered_bytes() + self.again(self.inner.buffered());
        self.buffers
            .resize(self.takes(0, 0).saturating_sub(files))?;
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
        self.buffers.resize(cost::INDEX)?;
        Ok(Some(segment))
    }
}
