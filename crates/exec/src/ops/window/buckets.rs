//! `ntile`.

use super::marks::Span;
use crate::error::{ExecError, Result, SqlState};

pub(super) fn refused(state: SqlState, of: &str) -> ExecError {
    ExecError::new(state, format!("argument of {of} must be greater than zero"))
}

/// `ntile`'s buckets in one partition.
#[derive(Default)]
pub(super) struct Buckets {
    part: Option<i64>,
    /// The row's bucket; 0 until the number of buckets is known.
    now: i64,
    /// Rows given to it.
    rows: i64,
    size: i64,
    /// The buckets that have one row more.
    longer: i64,
}

impl Buckets {
    /// The bucket of the next row, one of partition `number`; null as long as `told` is.
    pub(super) fn next(
        &mut self,
        number: i64,
        part: Span,
        told: impl FnOnce() -> Result<Option<i64>>,
    ) -> Result<Option<i64>> {
        if self.part != Some(number) {
            *self = Buckets {
                part: Some(number),
                ..Buckets::default()
            };
        }
        if self.now == 0 {
            let Some(n) = told()? else {
                return Ok(None);
            };
            if n <= 0 {
                return Err(refused(SqlState::InvalidArgumentForNtile, "ntile"));
            }
            let total = part.to - part.from;
            (self.now, self.size, self.longer) = (1, total / n, total % n);
            if self.size == 0 {
                (self.size, self.longer) = (1, 0);
            } else if self.longer != 0 {
                self.size += 1;
            }
        }
        self.rows += 1;
        if self.rows > self.size {
            if self.longer != 0 && self.now == self.longer {
                (self.longer, self.size) = (0, self.size - 1);
            }
            self.now += 1;
            self.rows = 1;
        }
        Ok(Some(self.now))
    }
}
