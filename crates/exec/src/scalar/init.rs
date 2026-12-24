//! A query's init values as expressions read them: already computed, or
//! computed on the first read and kept, as Postgres runs an initplan the
//! first time a row reads its parameter.

use std::fmt;

use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Datum;

/// Init values computed on their first read.
pub trait LazyValues {
    /// Init value `index`, computing it on the first call.
    fn get(&self, index: usize) -> Result<Datum>;
    /// Whether init value `index` is already computed, so reading it
    /// cannot raise.
    fn ready(&self, index: usize) -> bool;
    /// Batch `at` of the rows that init value `index` is, for a reader that has read those
    /// before it; false after the last.
    fn rows(&self, index: usize, _at: usize, _out: &mut Batch) -> Result<bool> {
        Err(no_rows(index))
    }
}

fn no_rows(index: usize) -> ExecError {
    let what = format!("the rows of init value {index} cannot be read here");
    ExecError::new(SqlState::InternalError, what)
}

/// Where an expression's [`InitRef`](crate::expr::Expr::InitRef) reads.
#[derive(Clone, Copy)]
pub enum Init<'a> {
    /// Values computed before execution, in order.
    Values(&'a [Datum]),
    /// Values computed on their first read.
    Lazy(&'a dyn LazyValues),
}

impl<'a> Init<'a> {
    /// Init value `index`.
    pub fn get(&self, index: usize) -> Result<Datum> {
        match self {
            Init::Values(v) => Ok(v[index].clone()),
            Init::Lazy(l) => l.get(index),
        }
    }

    /// See [`LazyValues::rows`].
    pub(crate) fn rows(&self, index: usize, at: usize, out: &mut Batch) -> Result<bool> {
        match self {
            Init::Values(_) => Err(no_rows(index)),
            Init::Lazy(l) => l.rows(index, at, out),
        }
    }

    /// Whether reading init value `index` cannot raise.
    pub fn ready(&self, index: usize) -> bool {
        match self {
            Init::Values(_) => true,
            Init::Lazy(l) => l.ready(index),
        }
    }
}

impl Default for Init<'_> {
    fn default() -> Self {
        Init::Values(&[])
    }
}

impl fmt::Debug for Init<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Init::Values(v) => f.debug_tuple("Values").field(v).finish(),
            Init::Lazy(_) => f.write_str("Lazy"),
        }
    }
}
