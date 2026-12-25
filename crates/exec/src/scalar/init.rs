//! A query's init values as expressions read them: already computed, or
//! computed on the first read and kept, as Postgres runs an initplan the
//! first time a row reads its parameter.

use std::fmt;

use crate::batch::{Batch, Sel};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::types::{Datum, SqlType};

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
    /// What the subquery that init value `index` is gives for each of the rows selected of the `n` of
    /// `args`, the values of the row around it that it reads.
    fn subplan(
        &self,
        index: usize,
        _args: &[Val<'_>],
        _ty: SqlType,
        _of: (usize, Sel<'_>),
    ) -> Result<Val<'static>> {
        Err(no_rows(index))
    }
    /// Begins the rows that such a subquery gives for row `i` of `args`.
    fn open(&self, index: usize, _args: &[Val<'_>], _i: usize) -> Result<()> {
        Err(no_rows(index))
    }
    /// The next of them; false at their end.
    fn pull(&self, index: usize, _out: &mut Batch) -> Result<bool> {
        Err(no_rows(index))
    }
    /// Makes `rows` those that the one reader of init value `index` reads next.
    fn put(&self, index: usize, _rows: Batch) -> Result<()> {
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

    /// The init values that are computed as they are read.
    pub(crate) fn lazy(&self, index: usize) -> Result<&'a dyn LazyValues> {
        match self {
            Init::Values(_) => Err(no_rows(index)),
            Init::Lazy(l) => Ok(*l),
        }
    }

    /// See [`LazyValues::put`].
    pub(crate) fn put(&self, index: usize, rows: Batch) -> Result<()> {
        match self {
            Init::Values(_) => Err(no_rows(index)),
            Init::Lazy(l) => l.put(index, rows),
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
