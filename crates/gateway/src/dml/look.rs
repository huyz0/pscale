//! What the statement's view shows in the way of rows to insert, for `ON CONFLICT`.

use std::pin::pin;

use pscale_catalog::entry::{index_entry, row_of_entry};
use pscale_catalog::key::PREFIX;
use pscale_exec::batch::Batch;
use pscale_exec::memory::Reservation;
use pscale_exec::types::Datum;
use pscale_sql::IndexDef;
use pscale_sql::plan::program::OnConflict;
use pscale_store::{Chunk, LOOKUPS};

use super::list::LIST_BYTES;
use super::{Target, index_of};
use crate::error::Result;

/// A row that the statement's view has under an arbiter's key of one to insert.
pub(crate) struct InTheWay {
    /// Its own key.
    pub(super) key: Vec<u8>,
    /// The row as it is stored, if it is to be updated.
    pub(super) row: Vec<u8>,
}

/// What a look found for each of the next rows to insert.
#[derive(Default)]
pub(super) struct Ahead {
    pub(super) rows: std::vec::IntoIter<Option<InTheWay>>,
    /// What the rows found take.
    _held: Option<Reservation>,
}

/// What the rows found so far take.
struct Room {
    bytes: usize,
    /// The most that they may be.
    most: usize,
    held: Reservation,
}

impl Target<'_> {
    /// The indexes among the arbiters.
    fn arbiters(&self) -> impl Iterator<Item = &IndexDef> {
        let (has, named) = (self.write.conflict.is_some(), self.named_arbiters());
        let is = move |i: &&IndexDef| {
            let named = named.is_none_or(|a| a.contains(&i.id));
            i.unique && has && named
        };
        self.table().indexes.iter().filter(is)
    }

    /// Whether a row with `key` in the way of one to insert is for `ON CONFLICT`: it is the primary
    /// key or the entry of an arbiter.
    pub(super) fn is_arbiter(&self, key: &[u8]) -> bool {
        if self.is_row(key) {
            return self.key_arbitrates();
        }
        let id = index_of(key);
        self.arbiters().any(|i| i.stored_under() == id)
    }

    /// Whether the primary key is an arbiter.
    fn key_arbitrates(&self) -> bool {
        let named = |c: &OnConflict| c.arbiters.as_ref().is_none_or(|a| a.contains(&0));
        !self.root.has_row_id() && self.write.conflict.as_ref().is_some_and(named)
    }

    /// Whether another row may have the key that `row` has in `index`, and is then for `ON CONFLICT`.
    pub(super) fn arbitrates(&self, index: &IndexDef, row: &[Datum]) -> bool {
        self.arbiters().any(|i| i.id == index.id)
            && index.columns.iter().all(|c| !row[*c].is_null())
    }

    /// What the statement's view has in the way of the rows of `batch` from `from` on, one or more:
    /// no more of them than what they take is little.
    pub(super) async fn look(&mut self, batch: &Batch, from: usize) -> Result<Ahead> {
        let mut rows: Vec<Vec<Datum>> = Vec::new();
        let last = batch.rows().min(from + LOOKUPS);
        rows.extend((from..last).map(|i| batch.row(i)));
        let mut found: Vec<Option<InTheWay>> = Vec::new();
        found.resize_with(rows.len(), || None);
        let mut room = Room {
            bytes: 0,
            most: 0,
            held: self.st.budget.reservation(),
        };
        let mut leaves = Vec::with_capacity(rows.len());
        for row in &rows {
            leaves.push(self.leaf_or_none(row).await?);
        }
        let come = |leaf: &usize| leaves.contains(&Some(*leaf));
        let come: Vec<usize> = (0..self.leaves.len()).filter(come).collect();
        for leaf in &come {
            self.on = *leaf;
            // Each has its share, or the first would leave the others one row at a time.
            room.most = room.bytes + LIST_BYTES / come.len();
            let own = (&rows[..], &leaves[..]);
            self.look_in(own, &mut found, &mut room).await?;
        }
        if self.st.serializable {
            for way in found.iter().flatten() {
                let read = self.at(&way.key).read(self.st.view, &way.key, |_| ());
                self.st.stop.unless(pin!(read)).await?;
            }
        }
        Ok(Ahead {
            rows: found.into_iter(),
            _held: Some(room.held),
        })
    }

    /// Adds to `found` what is in the way of those of `rows` that belong in the leaf at hand.
    async fn look_in(
        &self,
        (rows, leaves): (&[Vec<Datum>], &[Option<usize>]),
        found: &mut Vec<Option<InTheWay>>,
        room: &mut Room,
    ) -> Result<()> {
        let update = self.do_update().is_some();
        let is_own = |(i, _): &(usize, &Vec<Datum>)| leaves[*i] == Some(self.on);
        let (db, table) = (self.st.db, &self.table().rows);
        let heap = table.stored_under()?;
        let mut key = Vec::new();
        if self.key_arbitrates() {
            let mut keys = Vec::with_capacity(rows.len());
            for (i, row) in rows.iter().enumerate().take(found.len()).filter(is_own) {
                if self.key_or_none(row, &mut key)? {
                    keys.push((i, key.clone()));
                }
            }
            let looked = self.look_up(&keys, room, |i, key, row| {
                let row = if update { row } else { &[] };
                let (key, row) = (key.to_vec(), row.to_vec());
                let bytes = row.len();
                found[i] = Some(InTheWay { key, row });
                Ok(bytes)
            });
            let looked = looked.await?;
            found.truncate(looked.unwrap_or(found.len()));
        }
        for index in self.arbiters() {
            let mut keys = Vec::new();
            for (i, row) in rows.iter().enumerate().take(found.len()).filter(is_own) {
                if found[i].is_none() && self.arbitrates(index, row) {
                    let mut entry = Vec::new();
                    // The row's own key is not part of one that only one row may have.
                    let own = [0; PREFIX];
                    match index_entry(&mut entry, &mut key, db, table, index, row, &own) {
                        Ok(_) => keys.push((i, entry)),
                        // The insert says so, unless another key is in the way.
                        Err(_) => continue,
                    }
                }
            }
            let mut at = Vec::new();
            let entries = self.look_up(&keys, room, |i, entry, value| {
                let mut key = Vec::new();
                row_of_entry(&mut key, heap, entry, value)?;
                at.push((i, key));
                Ok(0)
            });
            entries.await?;
            if update {
                let looked = self.look_up(&at, room, |i, key, row| {
                    let (key, row) = (key.to_vec(), row.to_vec());
                    let bytes = row.len();
                    found[i] = Some(InTheWay { key, row });
                    Ok(bytes)
                });
                let looked = looked.await?;
                found.truncate(looked.unwrap_or(found.len()));
            } else {
                for (i, key) in at {
                    let row = Vec::new();
                    found[i] = Some(InTheWay { key, row });
                }
            }
        }
        Ok(())
    }

    /// Writes the key of `row` over `out`, unless there can be none; whether it did.
    fn key_or_none(&self, row: &[Datum], out: &mut Vec<u8>) -> Result<bool> {
        let columns = &self.root.rows.primary_key;
        Ok(columns.iter().all(|c| !row[*c].is_null()) && self.key(row, out).is_ok())
    }

    /// Gives `each` what the view has under `keys`: the number with a key, the key and its value. It says
    /// how many bytes it keeps of that. Long rows are not all held at once: past the number returned, if
    /// any, nothing was looked for.
    async fn look_up(
        &self,
        keys: &[(usize, Vec<u8>)],
        room: &mut Room,
        mut each: impl FnMut(usize, &[u8], &[u8]) -> Result<usize>,
    ) -> Result<Option<usize>> {
        let mut keep = |room: &mut Room, (i, key): &(usize, Vec<u8>), row: &[u8]| -> Result<bool> {
            let kept = each(*i, key, row)?;
            room.held.grow(kept)?;
            room.bytes += kept;
            Ok(room.bytes >= room.most)
        };
        if self.st.serializable {
            // Postgres counts the row in the way as read, and no key that is free, so no read of the
            // view is asked for here. One that the view does not see is not as it was seen either.
            for key in keys {
                let now = self
                    .at(&key.1)
                    .read_latest(&key.1, |r| r.map(<[u8]>::to_vec));
                let now = self.st.stop.unless(pin!(now)).await?;
                if let Some(now) = now
                    && keep(room, key, &now)?
                {
                    return Ok(Some(key.0 + 1));
                }
            }
            return Ok(None);
        }
        let all: Vec<&[u8]> = keys.iter().map(|(_, k)| &k[..]).collect();
        let (mut from, mut chunk) = (0, Chunk::new());
        while from < all.len() {
            let read = self
                .at(all[from])
                .read_many(self.st.view, &all[from..], &mut chunk);
            let looked = self.st.stop.unless(pin!(read)).await?;
            // The rows found, in the order of their keys.
            let mut row = 0;
            for key in &keys[from..from + looked] {
                if row < chunk.len() && chunk.row(row).0 == key.1 {
                    row += 1;
                    if keep(room, key, chunk.row(row - 1).1)? {
                        return Ok(Some(key.0 + 1));
                    }
                }
            }
            from += looked;
        }
        Ok(None)
    }
}
