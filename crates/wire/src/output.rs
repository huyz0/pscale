//! What an engine writes a portal's results through: row descriptions, row
//! batches, tags, notices. Each call encodes straight into the connection's
//! output buffer.

use crate::engine::{Field, Format};
use crate::error::PgError;
use crate::out::Out;
use crate::rows::copy::{self, CopyStyle};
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
            let binary = self.formats == [Format::Binary];
            let formats: &[i16] = if binary { &[1] } else { &[] };
            self.out.row_description(fields, formats);
        }
    }

    /// The rows of a simple query go in binary, as those of a `BINARY` cursor do.
    pub fn binary(&mut self) {
        self.formats = &[Format::Binary];
    }

    /// One `DataRow` per row of `batch`.
    pub fn batch(&mut self, batch: &Batch<'_>) {
        self.rows += rows::encode(self.out.raw(), batch, self.formats) as u64;
    }

    /// `CopyInResponse`: `columns` columns are read, before [`Progress::CopyIn`].
    ///
    /// [`Progress::CopyIn`]: crate::Progress::CopyIn
    pub fn copy_in(&mut self, format: Format, columns: usize) {
        self.out.copy_response(b'G', format, columns);
    }

    /// `CopyOutResponse`: rows of `columns` columns follow.
    pub fn copy_out(&mut self, format: Format, columns: usize) {
        self.out.copy_response(b'H', format, columns);
    }

    /// One `CopyData` per row of `batch`.
    pub fn copy_rows(&mut self, batch: &Batch<'_>, style: &CopyStyle<'_>) {
        self.rows += copy::encode(self.out.raw(), batch, style) as u64;
    }

    /// One `CopyData` with the names of the columns as a row, which does not count as one.
    pub fn copy_names(&mut self, names: &[&str], style: &CopyStyle<'_>) {
        let ends: Vec<[u32; 2]> = names.iter().map(|n| [0, n.len() as u32]).collect();
        let columns: Vec<_> = (names.iter().zip(&ends))
            .map(|(name, offsets)| rows::Column {
                values: rows::Values::Text {
                    offsets,
                    data: name.as_bytes(),
                },
                validity: None,
            })
            .collect();
        let batch = Batch {
            columns: &columns,
            rows: 1,
            selection: None,
        };
        copy::encode(self.out.raw(), &batch, style);
    }

    /// One `CopyData` of what is no row.
    pub fn copy_data(&mut self, data: &[u8]) {
        self.out.copy_data(data);
    }

    /// `CopyDone`.
    pub fn copy_done(&mut self) {
        self.out.copy_done();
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
