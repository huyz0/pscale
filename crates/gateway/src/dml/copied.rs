//! A row that goes into its table as `COPY FROM` read it, already encoded.

use pscale_catalog::Table;
use pscale_exec::row::Writer;
use pscale_exec::types::Datum;
use pscale_txn::RowOp;

use super::Target;
use super::list::{List, Row, decoded};
use crate::error::Result;

/// What a table asks of its columns.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    /// Whether the key or an index has the column.
    pub(crate) keyed: Vec<bool>,
    /// The columns that are not null.
    not_null: Vec<usize>,
}

impl Asked {
    pub(crate) fn by(table: &Table) -> Self {
        let mut keyed = vec![false; table.rows.columns.len()];
        let indexed = table.indexes.iter().flat_map(|i| &i.columns);
        for c in table.rows.primary_key.iter().chain(indexed) {
            keyed[*c] = true;
        }
        let columns = table.def.columns.iter().enumerate();
        let not_null = columns.filter(|(_, c)| c.not_null).map(|(i, _)| i);
        Asked {
            keyed,
            not_null: not_null.collect(),
        }
    }
}

impl Target<'_> {
    /// Adds the operations that insert `row`, the one at `at` in its list, whose keyed columns are
    /// in `keys` too. A row id is given to it, if the table has those.
    pub(crate) fn add_encoded(
        &self,
        list: &mut List,
        at: usize,
        row: &mut Writer,
        keys: &mut [Datum],
        asked: &Asked,
    ) -> Result<()> {
        if self.table.has_row_id()
            && let Some(last) = keys.len().checked_sub(1)
        {
            self.put_row_id(keys);
            row.datum(last, &keys[last])?;
        }
        if asked.not_null.iter().any(|c| row.is_null(*c)) {
            self.check_nulls(&decoded(row.bytes(), &self.table.rows.columns)?)?;
        }
        let from = list.ops.len();
        self.key(keys, &mut list.to)?;
        list.ops.push(RowOp::Insert(&list.to, row.bytes()));
        self.index(list, None, Some(keys), |_| true)?;
        list.push(Row {
            at,
            ops: from..list.ops.len(),
            failure: None,
            kept: None,
            seen: None,
            met: None,
        });
        Ok(())
    }
}
