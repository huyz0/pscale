//! Rows that come in whole sheets: from their transaction, and into the committed data.

use std::ops::Bound::Included;
use std::sync::Arc;

use pscale_bucket::sheet::SHEET_ROWS;
use pscale_bucket::{ApplyError, Sheet};
use pscale_clock::Timestamp;

use super::write::is_size;
use super::{Engine, INDEX_PREFIX};
use crate::{Filled, TxnError, TxnId};

/// Whether all its keys are longer than the prefix of a table's or an index's, and have the same: none of
/// them is about a whole table then, and all are of one bucket.
fn is_of_one(sheet: &Sheet) -> bool {
    let prefix = |key: &[u8]| key.first_chunk::<INDEX_PREFIX>().copied();
    let first = sheet.first();
    first.len() > INDEX_PREFIX && prefix(first) == prefix(sheet.last())
}

/// What became of a sheet that a transaction was to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Laid {
    /// All its rows are written.
    Whole,
    /// None is: each is to be written by itself ([`Engine::write_fresh`]).
    Apart,
    /// None is, since the transaction wrote a value under the key of this one before.
    There(usize),
}

/// How many rows of a sheet were looked for among the keys in use, and whether one was found.
#[derive(Clone, Copy, Debug, Default)]
pub struct Looked {
    at: usize,
    known: bool,
}

impl Engine {
    /// [`Engine::write_fresh`] of every row of a sheet at once, if nobody has to do with a key among them.
    pub fn write_sheet(&mut self, id: TxnId, sheet: &Arc<Sheet>) -> Result<Laid, TxnError> {
        let laid = self.write_sheet_in(id, sheet, (&mut Looked::default(), usize::MAX))?;
        Ok(laid.unwrap_or(Laid::Apart))
    }

    /// The same, looking at `most` rows at a time where it has to look at each: none if it is to be called again.
    pub fn write_sheet_in(
        &mut self,
        id: TxnId,
        sheet: &Arc<Sheet>,
        (looked, most): (&mut Looked, usize),
    ) -> Result<Option<Laid>, TxnError> {
        self.writable(id)?;
        let writes = &self.txns[&id].writes;
        // As with one row, neither SERIALIZABLE nor a part of a spread transaction goes this way.
        let shared = self.is_ssi(id)
            || self.txns[&id].opts.spread.is_some()
            || Self::is_spread(sheet.first());
        let (key, value) = sheet.longest();
        let fits = is_size(key, value) && writes.has_room(sheet.first());
        if shared || !fits || !is_of_one(sheet) || sheet.len() < SHEET_ROWS {
            return Ok(Some(Laid::Apart));
        }
        let within = (Included(sheet.first()), Included(sheet.last()));
        if looked.at > 0 || self.keys.may_have(within, sheet.len()) || writes.may_have_fresh(within)
        {
            let to = sheet.len().min(looked.at.saturating_add(most));
            for (i, (key, _)) in (looked.at..).zip(sheet.rows(looked.at, to)) {
                let slot = self.keys.find(key).map(|at| &self.keys[at]);
                let own = self.own_newest(id, slot, key);
                let own = own.and_then(|at| writes.get_at(at, usize::MAX));
                if own.is_some_and(|v| v.is_some()) {
                    return Ok(Some(Laid::There(i)));
                }
                looked.known |= own.is_some() || slot.is_some();
            }
            looked.at = to;
            if to < sheet.len() {
                return Ok(None);
            }
            if looked.known {
                return Ok(Some(Laid::Apart));
            }
        }
        self.active(id)?.writes.put_sheet(sheet);
        self.charge(id)?;
        Ok(Some(Laid::Whole))
    }

    /// One commit's rows that came in whole sheets.
    pub(super) fn apply_filled(
        &mut self,
        ts: Timestamp,
        filled: &Filled,
    ) -> Result<(), ApplyError> {
        for sheet in filled.sheets() {
            self.note_first(sheet.first());
            self.data.apply_sheet(ts, sheet)?;
        }
        Ok(())
    }

    /// The same of a record that is replayed: it may be there already.
    pub(crate) fn replay_filled(
        &mut self,
        ts: Timestamp,
        filled: &Filled,
    ) -> Result<(), ApplyError> {
        for sheet in filled.sheets() {
            self.replay_sheet(ts, sheet)?;
        }
        Ok(())
    }

    /// One replayed sheet.
    pub(crate) fn replay_sheet(
        &mut self,
        ts: Timestamp,
        sheet: &Arc<Sheet>,
    ) -> Result<(), ApplyError> {
        self.moves.forget(ts);
        let whole = is_of_one(sheet) && !Self::is_spread(sheet.first());
        if whole {
            self.note_first(sheet.first());
            if self.data.apply_sheet(ts, sheet).is_ok() {
                return Ok(());
            }
        }
        let mut rows = sheet.rows(0, sheet.len());
        rows.try_for_each(|(key, value)| self.replay_write(key, ts, Some(value)))
    }
}
