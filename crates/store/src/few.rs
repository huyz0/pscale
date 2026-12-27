//! Scans of many short ranges at once.

use pscale_bucket::{Chunk as Memory, FewRows};
use pscale_sst::KeyRange;
use pscale_txn::{Engine, TxnId, View};

use crate::merge::bounds;
use crate::txn::Txn;
use crate::{Chunk, LOOKUPS, StoreError};

impl Txn {
    /// [`Txn::scan`] of the first of `ranges`, [`LOOKUPS`] at most, those of one database, in order and
    /// apart from each other: fills `chunk` with all their rows, in the order of their keys, and
    /// answers how many ranges those are. None if [`Txn::scan`] has to read the first: it has very many
    /// rows, or something is to be waited for or loaded.
    pub async fn scan_many(
        &self,
        view: View,
        ranges: &[KeyRange],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        chunk.restart();
        let ranges = &ranges[..ranges.len().min(LOOKUPS)];
        let mut memory = Memory::default();
        let waiting = || self.store.is_asked();
        let mut take =
            |e: &Engine, id: TxnId| e.shared_chunks(id, view, ranges, &mut memory, waiting);
        let taken = match self.tracked {
            true => {
                let take = || self.now(|e, id| Ok(take(e, id)));
                Some(self.store.once_it_serves(take).await?)
            }
            false => self.beside(|e, id| Some(take(e, id))),
        };
        let Some((known @ 1.., files)) = taken else {
            return Ok(0);
        };
        let (rows, files) = match files {
            None => (FewRows::none(known), None),
            Some(files) => {
                let bucket = self.store.files().of(files.manifest().bucket);
                let read = bucket.few(&files, &ranges[..known], view.ts()).await;
                let (rows, files) = read.map_err(|e| StoreError::from(&e))?;
                (rows, Some(files))
            }
        };
        let whole = rows.whole();
        if self.tracked {
            let note = || {
                self.now(|e, id| {
                    let mut each = ranges[..whole].iter().map(bounds);
                    each.try_for_each(|(start, end)| e.note_scan(id, view, start, end))
                })
            };
            self.store.once_it_serves(note).await?;
        }
        let until = ranges.get(whole).map(|r| &*r.start);
        rows.merge(files.as_deref(), &memory, until, |key, value| {
            let row = chunk.copied(key, value);
            chunk.add(row);
        });
        chunk.end();
        Ok(whole)
    }
}
