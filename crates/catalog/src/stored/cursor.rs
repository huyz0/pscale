//! A row of the catalog read back.

use pscale_exec::types::Datum;

use super::corrupt;
use crate::Error;

/// Reads a row's columns one after another.
pub(crate) struct Cursor(std::vec::IntoIter<Datum>);

impl Cursor {
    pub(crate) fn new(row: Vec<Datum>) -> Self {
        Cursor(row.into_iter())
    }

    pub(crate) fn id_or_null(&mut self) -> Result<Option<u32>, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => u32::try_from(v).map(Some).map_err(|_| corrupt()),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn id(&mut self) -> Result<u32, Error> {
        self.id_or_null()?.ok_or_else(corrupt)
    }

    pub(crate) fn long(&mut self) -> Result<u64, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => u64::try_from(v).map_err(|_| corrupt()),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn signed(&mut self) -> Result<i64, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn int(&mut self) -> Result<i32, Error> {
        match self.0.next() {
            Some(Datum::Int4(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        match self.0.next() {
            Some(Datum::Bool(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn flag_or_null(&mut self) -> Result<Option<bool>, Error> {
        match self.0.next() {
            Some(Datum::Bool(v)) => Ok(Some(v)),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn text_or_null(&mut self) -> Result<Option<String>, Error> {
        match self.0.next() {
            Some(Datum::Text(s)) => Ok(Some(s.into())),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn bytes_or_null(&mut self) -> Result<Option<Box<[u8]>>, Error> {
        match self.0.next() {
            Some(Datum::Bytea(v)) => Ok(Some(v)),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn text(&mut self) -> Result<String, Error> {
        self.text_or_null()?.ok_or_else(corrupt)
    }

    /// Ordinals, each below `width`.
    pub(crate) fn ordinals(&mut self, width: usize) -> Result<Vec<usize>, Error> {
        let all = self.text()?;
        let some = all.split(',').filter(|_| !all.is_empty());
        some.map(|n| n.parse().ok().filter(|n| *n < width).ok_or_else(corrupt))
            .collect()
    }
}
