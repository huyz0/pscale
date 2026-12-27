//! Rows as they are read.

use super::*;
use pscale_exec::row::Decoder;
use pscale_exec::types::Datum;

/// Decoded rows of one table.
pub(crate) struct Rows {
    decoder: Decoder,
    columns: Vec<Column>,
}

impl Rows {
    pub(super) fn new(table: &System) -> Result<Self, Error> {
        let fields = table.fields();
        let columns: Result<Vec<_>, _> = fields
            .iter()
            .map(|f| Column::with_capacity(f.ty, 0))
            .collect();
        Ok(Rows {
            decoder: Decoder::new(&fields, &vec![true; fields.len()])?,
            columns: columns?,
        })
    }

    pub(super) fn push(&mut self, value: &[u8]) -> Result<(), Error> {
        Ok(self.decoder.row(value, &mut self.columns)?)
    }

    pub(super) fn finish(&mut self) {
        self.decoder.finish(&mut self.columns);
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Vec<Datum>> + '_ {
        let len = self.columns.first().map_or(0, Column::len);
        (0..len).map(|i| self.columns.iter().map(|c| c.datum(i)).collect())
    }
}
