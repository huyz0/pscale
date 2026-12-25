//! What a row to write is joined to: the values that `FROM` or `USING` gives it.

use pscale_exec::row::encode;
use pscale_exec::types::Datum;

use super::Target;
use super::list::List;
use crate::error::Result;

impl Target<'_> {
    /// Takes out of `row`, one of the source's, what it is joined to.
    pub(super) fn beside(&self, row: &mut Vec<Datum>) -> Vec<Datum> {
        match self.write.beside.len() {
            0 => Vec::new(),
            n => {
                let width = self.table.rows.columns.len();
                row.drain(width..width + n).collect()
            }
        }
    }

    /// `row`, which `list` has just written, as `RETURNING` reads it, if it does.
    pub(super) fn kept(
        &self,
        list: &List,
        mut row: Vec<Datum>,
        beside: Vec<Datum>,
    ) -> Result<Option<Vec<u8>>> {
        if self.written.is_none() {
            return Ok(None);
        }
        if beside.is_empty() {
            return Ok(Some(list.value.clone()));
        }
        row.extend(beside);
        let mut value = Vec::new();
        encode(&row, &self.columns, &mut value)?;
        Ok(Some(value))
    }
}
