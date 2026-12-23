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

    /// Adds rows that were written by the commit at `ts`, each once, in any order of commits.
    /// Refused for want of memory, [`Build::write`] makes some.
    pub fn add(&mut self, ts: u64, rows: Vec<Change>) -> Result<()> {
        self.room.check()?;
        let before = self.buffers.bytes();
        let bytes = before.saturating_add(cost::changes(&rows));
        self.buffers.resize(bytes)?;
        let added = guarded(|| self.inner.apply(ts, rows));
        self.buffers.resize(cost::buffers(self.buffered_bytes()))?;
        added
    }

    /// Bytes of rows that wait for [`Build::write`].
    pub fn buffered_bytes(&self) -> usize {
        self.inner.buffered_bytes()
    }

    /// Writes the rows added since the last call as a segment of `pack`; none if there are none.
    pub fn write(&mut self, pack: &mut PackWriter<'_>) -> Result<Option<Segment>> {
        let fields = self.definition.schema.fields().len();
        let takes = cost::seal(self.inner.buffered(), fields, self.buffered_bytes(), 0);
        let _writing = self.room.memory().hold(takes)?;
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
