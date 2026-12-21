//! What an engine writes a portal's results through: row descriptions, row
//! batches, tags, notices. Each call encodes straight into the connection's
//! output buffer.

use crate::engine::{Field, Format};
use crate::error::PgError;
use crate::out::Out;
use crate::rows::{self, Batch};

/// The result writer [`crate::Session::next`] is handed.
#[derive(Debug)]
pub struct Output<'o> {
    out: &'o mut Out,
    formats: &'o [Format],
    rows: u64,
    simple: bool,
}

impl<'o> Output<'o> {
    /// A writer for a simple query's statements: text columns, row descriptions sent.
    pub fn simple(out: &'o mut Out) -> Self {
        Self {
            out,
            formats: &[],
            rows: 0,
            simple: true,
        }
    }

    /// A writer for an `Execute`, encoding columns in `formats` ([`Format::pick`]'s rule).
    pub fn portal(out: &'o mut Out, formats: &'o [Format]) -> Self {
        Self {
            out,
            formats,
            rows: 0,
            simple: false,
        }
    }

    /// Rows written so far.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// `RowDescription`, for a simple-query statement that returns rows. In an
    /// `Execute` it sends nothing: there the client learns the columns from
    /// `Describe`, and Postgres sends none.
    pub fn fields(&mut self, fields: &[Field]) {
        if self.simple {
            self.out.row_description(fields, &[]);
        }
    }

    /// One `DataRow` per row of `batch`.
    pub fn batch(&mut self, batch: &Batch<'_>) {
        self.rows += rows::encode(self.out.raw(), batch, self.formats) as u64;
    }

    /// `CommandComplete`: `command` and, for commands that count rows, the count.
    pub fn complete(&mut self, command: &str, rows: Option<u64>) {
        self.out.command_complete(command, rows);
    }

    /// `EmptyQueryResponse`.
    pub fn empty(&mut self) {
        self.out.empty_query();
    }

    /// `PortalSuspended`.
    pub fn suspended(&mut self) {
        self.out.portal_suspended();
    }

    /// `NoticeResponse`.
    pub fn notice(&mut self, notice: &PgError) {
        self.out.error(notice);
    }
}
