//! What a write reads of its rows' columns; and a row that goes into its table as `COPY FROM` read it, already encoded.

use pscale_catalog::{Snapshot, Table};

use pscale_exec::row::Writer;
use pscale_exec::types::Datum;
use pscale_sql::plan::program::WriteKind;
use pscale_txn::RowOp;

use super::Target;
use super::list::{List, Row, decoded};
use crate::error::Result;

/// What a table asks of its columns.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    /// Whether the key, an index or a foreign key has the column.
    pub(crate) keyed: Vec<bool>,
    /// The columns that are not null.
    not_null: Vec<usize>,
}

impl Asked {
    pub(crate) fn by(table: &Table, catalog: &Snapshot) -> Self {
        let mut keyed = vec![false; table.rows.columns.len()];
        // A partition may have some of its own.
        let all = || std::iter::once(table).chain(catalog.parts(table).map(|p| &**p));
        let indexed = all().flat_map(|t| &t.indexes).flat_map(|i| &i.columns);
        let refers = all().flat_map(|t| &t.foreign).flat_map(|k| &k.columns);
        // What tells which partition a row is in: of the table, or of the one that it is a partition of.
        let parent = table.part.as_ref().and_then(|p| catalog.by_id(p.parent));
        let by = [
            table.def.divided.as_ref(),
            parent.and_then(|p| p.def.divided.as_ref()),
        ];
        let by = by.into_iter().flatten().flat_map(|d| &d.columns);
        for c in { table.rows.primary_key.iter() }
            .chain(indexed)
            .chain(refers)
            .chain(by)
        {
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
    /// The columns of the source that the write reads; `None` for all. A delete only has to find
    /// the row and its index entries.
    pub(super) fn needs(&self) -> Option<Vec<bool>> {
        let finds = matches!(self.write.kind, WriteKind::Delete) && self.written.is_none();
        finds.then(|| {
            let width = self.root.rows.columns.len() + self.write.beside.len();
            let mut needs = vec![false; width];
            // A partition may have indexes of its own.
            let parts = self.st.catalog.parts(self.root).flat_map(|t| &t.indexes);
            let indexed = self
                .root
                .indexes
                .iter()
                .chain(parts)
                .flat_map(|i| &i.columns);
            let by = self.root.def.divided.iter().flat_map(|d| &d.columns);
            let keys = { self.root.rows.primary_key.iter() }.chain(&self.watch.referred);
            for c in keys.chain(indexed).chain(by) {
                needs[*c] = true;
            }
            needs
        })
    }

    /// Adds the operations that insert `row`, the one at `at` in its list, whose keyed columns are
    /// in `keys` too, its row id among them if the table has those.
    pub(crate) fn add_encoded(
        &mut self,
        list: &mut List,
        at: usize,
        row: &Writer,
        keys: &[Datum],
        asked: &Asked,
    ) -> Result<()> {
        self.on = self.leaf_for(keys)?;
        if asked.not_null.iter().any(|c| row.is_null(*c)) {
            self.check_nulls(&decoded(row.bytes(), &self.root.rows.columns)?)?;
        }
        if !self.is_within(keys)? {
            self.check_share(&decoded(row.bytes(), &self.root.rows.columns)?)?;
        }
        let (from, refs) = (list.ops.len(), list.refs.len());
        self.key(keys, &mut list.to)?;
        list.ops.push(RowOp::Insert(&list.to, row.bytes()));
        self.index(list, None, Some(keys), |_| true)?;
        self.refer(list, keys, None)?;
        list.push(Row {
            ops: from..list.ops.len(),
            refs: refs..list.refs.len(),
            ..Row::at(at, from, refs)
        });
        Ok(())
    }
}
