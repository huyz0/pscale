//! Where in what `COPY FROM` reads something is wrong, as `CopyFromErrorCallback` says it.

use pscale_exec::types::TypeKind;
use pscale_store::StoreError;
use pscale_txn::TxnError;

use crate::error::{Failure, Result};

/// A line or a row as it comes, of more bytes, is refused: sixteen times what a table's row may be, for
/// escapes and spaces. What is made of it, which is not charged, is held to [`Destination::check_width`](super::into::Destination::check_width).
pub(super) const LONGEST: usize = 16 << 20;
/// The most of a line or a value that is shown.
const SHOWN: usize = 100;

/// What is wrong.
#[derive(Clone, Copy, Debug)]
pub(super) enum At<'a> {
    /// Nothing about a line.
    Table,
    /// Something in this line, whose text is not shown.
    Line(u64),
    /// Something in this line.
    Text(u64, &'a str),
    /// The value that this column has in this line, which is not shown.
    Column(u64, &'a str),
    /// The value, or the null, that this column has in this line.
    Value(u64, &'a str, Option<&'a str>),
}

/// `CopyLimitPrintoutLength`.
pub(super) fn cut(s: &str) -> String {
    if s.len() <= SHOWN {
        return s.to_string();
    }
    format!("{}...", &s[..s.floor_char_boundary(SHOWN)])
}

impl At<'_> {
    /// The context of an error there in what is copied into `table`.
    pub(super) fn context(self, table: &str) -> String {
        match self {
            At::Table => format!("COPY {table}"),
            At::Line(n) => format!("COPY {table}, line {n}"),
            At::Text(n, line) => format!("COPY {table}, line {n}: \"{}\"", cut(line)),
            At::Column(n, column) => format!("COPY {table}, line {n}, column {column}"),
            At::Value(n, column, None) => {
                format!("COPY {table}, line {n}, column {column}: null input")
            }
            At::Value(n, column, Some(v)) => {
                format!("COPY {table}, line {n}, column {column}: \"{}\"", cut(v))
            }
        }
    }
}

/// Whether the input function of a `kind` said `e` of what it was given: such a row can be left out.
pub(super) fn is_of_value(e: &Failure, kind: TypeKind) -> bool {
    match &e.0.code {
        // The parsers of names and types raise it, whoever asks.
        b"42601" | b"22023" => !kind.element().unwrap_or(kind).is_reg(),
        b"3F000" | b"42602" | b"42704" | b"42725" | b"42883" | b"42P01" | b"42P02" | b"54000"
        | b"54023" => true,
        code => code.starts_with(b"22"),
    }
}

/// What the store says of a row that it does not take.
pub(super) fn too_big() -> Failure {
    StoreError::from(TxnError::RowTooLarge).into()
}

/// Refuses a line or a row of `len` bytes if they are too many.
pub(super) fn check_size(len: usize) -> Result<()> {
    if len > LONGEST {
        Err(too_big())
    } else {
        Ok(())
    }
}
