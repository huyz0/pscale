//! Rows of a system table as the executor reads them, behind their keys and in their order.

use pscale_catalog::key::{self, KeyRange};
use pscale_exec::memory::Reservation;
use pscale_exec::plan::TableRef;
use pscale_exec::row;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use std::ops::{Bound, Range};

/// Encoded rows, sorted by their keys. Those of a table without a key keep the order they came in.
#[derive(Debug, Default)]
pub(crate) struct Rows {
    bytes: Vec<u8>,
    /// Where each key starts, where its row does and where that ends.
    at: Vec<[u32; 3]>,
}

impl Rows {
    /// Makes room for about one more row and pays for it, or refuses.
    pub(crate) fn reserve(&mut self, held: &mut Reservation) -> Result<()> {
        const ROW: usize = 512;
        if self.bytes.capacity() - self.bytes.len() < ROW {
            let more = self.bytes.capacity().max(2 * ROW);
            if self.bytes.len() + more > u32::MAX as usize {
                let e = "the system table has too many rows".to_string();
                return Err(ExecError::new(SqlState::ProgramLimitExceeded, e));
            }
            held.grow(more)?;
            self.bytes.reserve_exact(more);
        }
        if self.at.len() == self.at.capacity() {
            let more = self.at.len().max(4);
            held.grow(more * size_of::<[u32; 3]>())?;
            self.at.reserve_exact(more);
        }
        Ok(())
    }

    /// Adds a row of `table`, whose key is made as the store's are, behind no prefix.
    pub(crate) fn push(&mut self, table: &TableRef, values: &[Datum]) -> Result<()> {
        let from = self.bytes.len();
        if table.primary_key.is_empty() {
            self.bytes.extend((self.at.len() as u32).to_be_bytes());
        }
        for &c in &table.primary_key {
            // On its own, for a key has a longest length that `bytes` as a whole passes.
            let mut one = Vec::new();
            key::push(&mut one, &values[c])?;
            self.bytes.extend(one);
        }
        let to = self.bytes.len();
        row::encode(values, &table.columns, &mut self.bytes)?;
        self.at.push([from, to, self.bytes.len()].map(|n| n as u32));
        Ok(())
    }

    /// Puts them in order, once all are there.
    pub(crate) fn sorted(mut self) -> Rows {
        let mut at = std::mem::take(&mut self.at);
        at.sort_by(|a, b| self.key_at(*a).cmp(self.key_at(*b)));
        self.at = at;
        self
    }

    fn key_at(&self, [from, to, _]: [u32; 3]) -> &[u8] {
        &self.bytes[from as usize..to as usize]
    }

    pub(crate) fn len(&self) -> usize {
        self.at.len()
    }

    /// What they take in memory.
    pub(crate) fn size(&self) -> usize {
        self.bytes.capacity() + self.at.capacity() * size_of::<[u32; 3]>()
    }

    pub(crate) fn key(&self, i: usize) -> &[u8] {
        self.key_at(self.at[i])
    }

    pub(crate) fn row(&self, i: usize) -> &[u8] {
        let [_, from, to] = self.at[i];
        &self.bytes[from as usize..to as usize]
    }

    /// The rows whose keys are in `range`.
    pub(crate) fn within(&self, (lo, hi): &KeyRange) -> Range<usize> {
        let before =
            |below: &dyn Fn(&[u8]) -> bool| self.at.partition_point(|a| below(self.key_at(*a)));
        let from = match lo {
            Bound::Unbounded => 0,
            Bound::Included(k) => before(&|x| x < k.as_slice()),
            Bound::Excluded(k) => before(&|x| x <= k.as_slice()),
        };
        let to = match hi {
            Bound::Unbounded => self.len(),
            Bound::Included(k) => before(&|x| x <= k.as_slice()),
            Bound::Excluded(k) => before(&|x| x < k.as_slice()),
        };
        from..to.max(from)
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::memory::MemoryBudget;

    use super::*;

    #[test]
    fn rows_are_paid_for_before_they_are_made() {
        const LIMIT: usize = 50_000;
        let budget = MemoryBudget::new(LIMIT);
        let table = crate::tables::named("pg_catalog", "pg_attrdef").unwrap();
        let mut held = budget.reservation();
        let mut rows = Rows::default();
        let row = |i| {
            let text = Datum::Text("'a default of some length'".into());
            [Datum::Oid(i), Datum::Oid(1), Datum::Int2(1), text]
        };
        let refused = (0..).find_map(|i| {
            if let Err(e) = rows.reserve(&mut held) {
                return Some(e);
            }
            rows.push(&table.rows, &row(i)).unwrap();
            assert!(rows.size() <= budget.used());
            None
        });
        assert_eq!(refused.unwrap().state, SqlState::OutOfMemory);
        assert!(rows.size() <= LIMIT && rows.len() > 200, "{}", rows.len());
        drop(held);
        assert_eq!(budget.used(), 0);
    }
}
