//! Rows whose columns have other places from now on, as those of a table that is attached may.

use pscale_exec::batch::Column;
use pscale_exec::row::{Decoder, encode};
use pscale_exec::types::{Datum, Field};

use crate::error::Result;

/// Gives rows the columns that a table has now.
pub(super) struct Moved<'a> {
    /// For each column the one that it was; none for one that is null.
    map: &'a [Option<usize>],
    to: &'a [Field],
    decoder: Decoder,
    was: Vec<Column>,
    row: Vec<Datum>,
}

impl<'a> Moved<'a> {
    pub(super) fn new(map: &'a [Option<usize>], from: &[Field], to: &'a [Field]) -> Result<Self> {
        let columns = from.iter().map(|f| Column::with_capacity(f.ty, 1));
        let wanted: Vec<bool> = (0..from.len()).map(|c| map.contains(&Some(c))).collect();
        Ok(Moved {
            map,
            to,
            decoder: Decoder::new(from, &wanted)?,
            was: columns.collect::<pscale_exec::Result<_>>()?,
            row: Vec::with_capacity(map.len()),
        })
    }

    /// `row`, a whole one, as it is now.
    pub(super) fn row(&mut self, row: &[u8]) -> Result<Vec<u8>> {
        for c in &mut self.was {
            c.values.clear();
            c.validity = None;
        }
        self.decoder.row(row, &mut self.was)?;
        self.decoder.finish(&mut self.was);
        self.row.clear();
        let value = |m: &Option<usize>| m.map_or(Datum::Null, |c| self.was[c].datum(0));
        self.row.extend(self.map.iter().map(value));
        let mut out = Vec::with_capacity(row.len());
        encode(&self.row, self.to, &mut out)?;
        Ok(out)
    }
}
