//! `COPY TO STDOUT` (`copyto.c`): what comes around the rows, and how they are written.

use std::cell::Cell;

use pscale_sql::utility::{CopyFormat, CopyOptions, Header};
use pscale_wire::{CopyStyle, CsvStyle, Output};

use super::binary::SIGNATURE;
use super::format;

/// How the rows of a `COPY TO` are written.
pub(crate) struct CopyOut {
    options: CopyOptions,
    /// Which columns' values always stand in quotes.
    quoted: Vec<bool>,
    /// What comes before the first row of binary ones was written.
    begun: Cell<bool>,
}

/// What comes before binary rows: no flags, and nothing more of a header.
const HEADER: [u8; SIGNATURE.len() + 8] = {
    let mut header = [0; SIGNATURE.len() + 8];
    let (start, _) = header.split_at_mut(SIGNATURE.len());
    start.copy_from_slice(SIGNATURE);
    header
};

impl CopyOut {
    /// Tells the client that rows of `columns` follow, and writes what comes before them.
    pub(super) fn begin(
        options: &CopyOptions,
        quoted: Vec<bool>,
        columns: &[&str],
        out: &mut Output<'_>,
    ) -> Self {
        out.copy_out(format(options), columns.len());
        let mut this = CopyOut {
            options: options.clone(),
            quoted: Vec::new(),
            begun: Cell::new(false),
        };
        if options.header != Header::None {
            out.copy_names(columns, &this.style());
        }
        this.quoted = quoted;
        this
    }

    pub(crate) fn is_binary(&self) -> bool {
        self.options.format == CopyFormat::Binary
    }

    /// How the next rows are written, of which there is one at least.
    pub(crate) fn style(&self) -> CopyStyle<'_> {
        let o = &self.options;
        match o.format {
            CopyFormat::Binary => CopyStyle::Binary {
                before: self.header(),
            },
            CopyFormat::Text => CopyStyle::Text {
                delimiter: o.delimiter,
                null: o.null.as_bytes(),
            },
            CopyFormat::Csv => CopyStyle::Csv(CsvStyle {
                delimiter: o.delimiter,
                null: o.null.as_bytes(),
                quote: o.quote,
                escape: o.escape,
                quoted: &self.quoted,
            }),
        }
    }

    fn header(&self) -> &'static [u8] {
        match self.begun.replace(true) {
            true => &[],
            false => &HEADER,
        }
    }

    /// Writes what comes after the rows.
    pub(crate) fn end(&self, out: &mut Output<'_>) {
        if self.is_binary() {
            out.copy_data(&[self.header(), &(-1_i16).to_be_bytes()].concat());
        }
        out.copy_done();
    }
}
