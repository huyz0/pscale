//! Where in what `COPY FROM` reads something is wrong, as `CopyFromErrorCallback` says it.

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
