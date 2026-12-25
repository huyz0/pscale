//! `COPY`: what is copied, and its options as `ProcessCopyOptions` (`copy.c`) reads them.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CopyStmt, Token};

use super::TableName;
use super::define::table_name;
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;

pub(super) mod options;

use options::options;

/// `COPY`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    /// What is copied.
    pub what: Copied,
    /// `FROM`: into the table.
    pub from: bool,
    /// The condition on the rows that go into the table.
    pub condition: Option<Part>,
    /// Its options, or what is wrong with them: that the table is not there is said before.
    pub options: SqlResult<CopyOptions>,
}

/// What a `COPY` reads or writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Copied {
    /// A table, or these columns of it.
    Table(TableName, Vec<String>),
    /// What a query answers, or why there is no `COPY` of this one, which is said after what is
    /// wrong with the options.
    Query(SqlResult<Part>),
}

/// A part of a statement that is one of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// Its text.
    pub text: String,
    /// The characters before it.
    pub before: u32,
}

/// How rows are written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CopyFormat {
    /// Postgres's own.
    #[default]
    Text,
    /// Values with a separator, some in quotes.
    Csv,
    /// Values as in binary results.
    Binary,
}

/// What the first line is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Header {
    /// A row.
    #[default]
    None,
    /// The names of the columns, or whatever stands there.
    Names,
    /// The names of the columns, in their order.
    Match,
}

/// The columns an option is for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Columns {
    /// None: the option was not given.
    #[default]
    None,
    /// `*`.
    All,
    /// These.
    These(Vec<String>),
}

/// The options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOptions {
    /// `FORMAT`.
    pub format: CopyFormat,
    /// `DELIMITER`.
    pub delimiter: u8,
    /// `NULL`: how a null is written.
    pub null: String,
    /// `DEFAULT`: what stands for a column's default.
    pub default: Option<String>,
    /// `HEADER`.
    pub header: Header,
    /// `QUOTE`.
    pub quote: u8,
    /// `ESCAPE`: what stands before a quote in quotes.
    pub escape: u8,
    /// `FORCE_QUOTE`.
    pub force_quote: Columns,
    /// `FORCE_NOT_NULL`.
    pub force_not_null: Columns,
    /// `FORCE_NULL`.
    pub force_null: Columns,
    /// `ON_ERROR ignore`.
    pub skips_errors: bool,
    /// `LOG_VERBOSITY verbose`.
    pub verbose: bool,
}

fn error(code: SqlState, message: impl Into<String>) -> SqlError {
    SqlError::new(code, message)
}

fn invalid(message: impl Into<String>) -> SqlError {
    error(SqlState::INVALID_PARAMETER_VALUE, message)
}

fn unsupported(message: impl Into<String>) -> SqlError {
    error(SqlState::FEATURE_NOT_SUPPORTED, message)
}

/// Why there is no `COPY` of what `query` answers.
fn refused(query: &N) -> Option<&'static str> {
    let returning = match query {
        N::SelectStmt(s) => {
            let into = "COPY (SELECT INTO) is not supported";
            return s.into_clause.as_ref().map(|_| into);
        }
        N::InsertStmt(s) => &s.returning_list,
        N::UpdateStmt(s) => &s.returning_list,
        N::DeleteStmt(s) => &s.returning_list,
        N::MergeStmt(s) => &s.returning_list,
        _ => return None,
    };
    let none = "COPY query must have a RETURNING clause";
    returning.is_empty().then_some(none)
}

/// The part of the statement `text`, `before` characters into its query, that `COPY` has in
/// parentheses, or behind `WHERE`.
fn part(text: &str, before: usize, query: bool) -> SqlResult<Part> {
    let tokens = ffi::scan(text, true).unwrap_or_default();
    let (mut depth, mut from, mut to) = (0, None, text.len());
    for t in &tokens {
        let is = |token: Token| t.token == token as i32;
        let (start, end) = (t.start as usize, t.end as usize);
        if is(Token::Ascii40) {
            depth += 1;
            if query && depth == 1 && from.is_none() {
                from = Some(end);
            }
        } else if is(Token::Ascii41) {
            depth -= 1;
            if query && depth == 0 {
                to = start;
                break;
            }
        } else if !query && depth == 0 && from.is_none() && is(Token::Where) {
            from = Some(end);
        }
    }
    let found = from.and_then(|from| Some((from, text.get(from..to)?)));
    let (from, found) = found.ok_or_else(|| SqlError::internal("a COPY without its query"))?;
    Ok(Part {
        text: found.to_string(),
        before: (before + text[..from].chars().count()) as u32,
    })
}

/// Reads the statement `text` of the query `sql`.
pub(super) fn copy(sql: &str, text: &str, c: &CopyStmt) -> SqlResult<Copy> {
    if !c.filename.is_empty() || c.is_program {
        let (what, role, act) = match (c.is_program, c.is_from) {
            (true, _) => (
                "to or from an external program",
                "pg_execute_server_program",
                "to or from an external program",
            ),
            (false, true) => ("from a file", "pg_read_server_files", "from a file"),
            (false, false) => ("to a file", "pg_write_server_files", "to a file"),
        };
        let e = format!("permission denied to COPY {what}");
        return Err(error(SqlState::INSUFFICIENT_PRIVILEGE, e)
            .with_detail(format!(
                "Only roles with privileges of the \"{role}\" role may COPY {act}."
            ))
            .with_hint(
                "Anyone can COPY to stdout or from stdin. psql's \\copy command also works for anyone.",
            ));
    }
    let at = text.as_ptr() as usize - sql.as_ptr() as usize;
    let before = sql[..at].chars().count();
    let what = match &c.relation {
        Some(r) => {
            let mut table = table_name(sql, Some(r))?;
            // `parserOpenTable` is not told where it stands.
            table.position = None;
            let columns = c.attlist.iter().filter_map(string);
            Copied::Table(table, columns.map(str::to_string).collect())
        }
        None => {
            let refused = c.query.as_deref().and_then(inner).and_then(refused);
            let part = part(text, before, true)?;
            Copied::Query(refused.map_or(Ok(part), |e| Err(unsupported(e))))
        }
    };
    let condition = c.where_clause.is_some();
    Ok(Copy {
        what,
        from: c.is_from,
        condition: condition.then(|| part(text, before, false)).transpose()?,
        options: options(sql, c),
    })
}
