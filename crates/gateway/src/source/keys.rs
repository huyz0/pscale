//! Several keys to look up: in order, each once.

use pscale_catalog::key;
use pscale_exec::ops::RowCursor;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_txn::View;

use super::{InGroup, read};

/// Keys, or beginnings of keys, in order and each once.
pub(super) struct Keys {
    bytes: Vec<u8>,
    /// Where each begins and ends.
    at: Vec<(u32, u32)>,
    next: usize,
}

impl Keys {
    /// Those of `values`, each after `prefix`.
    pub(super) fn new(prefix: &[u8], values: &[Vec<Datum>]) -> Result<Keys> {
        let mut bytes = Vec::with_capacity(values.len() * (prefix.len() + 8));
        let mut at = Vec::with_capacity(values.len());
        let mut one = Vec::new();
        for v in values {
            one.clear();
            one.extend_from_slice(prefix);
            // No row has a key that is too long.
            if key::find(&mut one, v)? {
                let from = bytes.len();
                bytes.extend_from_slice(&one);
                let end = |n| u32::try_from(n).map_err(|_| too_many());
                at.push((end(from)?, end(bytes.len())?));
            }
        }
        let of = |(from, to): (u32, u32)| &bytes[from as usize..to as usize];
        at.sort_unstable_by(|a, b| of(*a).cmp(of(*b)));
        at.dedup_by(|a, b| of(*a) == of(*b));
        Ok(Keys { at, next: 0, bytes })
    }

    /// From the last to the first, from the start.
    pub(super) fn turn(&mut self) {
        self.at.reverse();
        self.next = 0;
    }

    pub(super) fn next(&mut self) -> Option<&[u8]> {
        let (from, to) = *self.at.get(self.next)?;
        self.next += 1;
        Some(&self.bytes[from as usize..to as usize])
    }
}

fn too_many() -> ExecError {
    ExecError::new(SqlState::ProgramLimitExceeded, "too many keys to look up")
}

/// The rows of whole primary keys.
pub(super) struct Gets {
    pub(super) rows: InGroup,
    pub(super) view: View,
    pub(super) keys: Keys,
    pub(super) row: Vec<u8>,
}

impl RowCursor for Gets {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        while let Some(k) = self.keys.next() {
            let of = (&*self.rows.txn, &*self.rows.stop, self.rows.group);
            if read(of, self.view, k, &mut self.row)? {
                return Ok(Some(&self.row));
            }
            // Many keys may have no row.
            if self.keys.next.is_multiple_of(1_024) {
                self.rows.stop.interrupt.check()?;
            }
        }
        Ok(None)
    }

    fn turn(&mut self) -> Result<()> {
        self.keys.turn();
        Ok(())
    }
}
