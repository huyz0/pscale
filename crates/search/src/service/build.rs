//! Indexing the rows from before an index, some at each turn.

use std::sync::Arc;

use lucene_mvcc::Change;
use pscale_fold::Reading;
use pscale_fold::indexes::Done;

use super::open::read_row;
use super::part::Part;
use super::{Edit, Wanted};
use crate::index::{Build, Result};
use crate::open::keep;
use crate::set::IndexKey;
use crate::{IndexError, PackRef, PackWriter};

/// A build under way: the snapshot that it reads, and how far it is.
pub(super) struct Building {
    pub(super) reading: Box<dyn Reading>,
    /// Rows read that did not fit in the last segment.
    left: Vec<Change>,
    /// The segments written, which the set has to have for this to go on.
    pub(super) written: usize,
    pub(super) turns: u64,
}

/// The rows added at once.
const PIECE: usize = 64;

impl Building {
    pub(super) fn new(reading: Box<dyn Reading>) -> Self {
        Building {
            reading,
            left: Vec::new(),
            written: 0,
            turns: 0,
        }
    }

    pub(super) fn from(&self) -> u64 {
        self.reading.ts().as_u64()
    }

    /// Adds rows until there are enough for a segment. False once there are no more.
    async fn fill(&mut self, build: &mut Build, wanted: &Wanted, most: usize) -> Result<bool> {
        // Every version it has is one that the snapshot sees; when it was written nobody asks.
        let ts = self.from();
        let mut read = 0;
        loop {
            // A few at a time: they need twice their size for a moment.
            while !self.left.is_empty() {
                let some = self.left.len().min(PIECE);
                match build.reserve(&self.left[..some]) {
                    Ok(()) => build.add(ts, self.left.drain(..some).collect())?,
                    // Then with what the next turn writes.
                    Err(IndexError::Memory) if build.buffered_bytes() > 0 => return Ok(true),
                    Err(e) => return Err(e),
                }
            }
            // Also rows that are none of the index's take their time.
            if build.buffered_bytes().max(read) >= most {
                return Ok(true);
            }
            let (left, mut failed) = (&mut self.left, None);
            let mut row = |key: &[u8], value: &[u8]| {
                read += key.len() + value.len();
                match read_row(&*wanted.read, key, Some(value)) {
                    Ok(change) if change.doc.is_some() => left.push(change),
                    Ok(_) => {}
                    Err(e) => failed = Some(e),
                }
            };
            let more = self.reading.next(&mut row).await;
            let more = more.map_err(IndexError::Rows)?;
            if let Some(e) = failed {
                return Err(e);
            }
            if !more && self.left.is_empty() {
                return Ok(false);
            }
        }
    }
}

impl Part {
    /// One turn of `building`: a segment, into the pack `name`.
    pub(super) async fn turn(
        self: &Arc<Self>,
        key: IndexKey,
        build: u64,
        wanted: &Wanted,
        building: &mut Building,
        name: u128,
    ) -> Result<Done> {
        let node = &self.node;
        let files = node.files(key.0)?;
        let mut rows = Build::new(files.room(), &wanted.definition, None)?;
        let more = building
            .fill(&mut rows, wanted, node.settings.build)
            .await?;
        let name = PackRef {
            bucket: self.bucket,
            id: name,
        };
        let whole_max = node.settings.whole_max;
        let mut pack = PackWriter::new(name, &*node.keys, Vec::new()).with_whole_max(whole_max);
        let segment = rows.write(&mut pack)?;
        building.turns += 1;
        building.written += usize::from(segment.is_some());
        let pack = pack.finish().map(|pack| {
            let placed: Vec<_> = segment.iter().map(|s| s.at).collect();
            keep(&node.cache, &pack, &placed);
            (name.id, pack.object)
        });
        let edit = Edit::of(self, move |set, _| match (more, segment) {
            (true, Some(segment)) => set.build(key, build, segment),
            (true, None) => Ok(()),
            (false, segment) => set.complete(key, build, segment.into_iter().collect()),
        });
        Ok(Done {
            packs: pack.into_iter().collect(),
            change: (!more || segment.is_some()).then_some(edit),
            snapshot: false,
        })
    }
}
