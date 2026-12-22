//! What a catalog operation can fail with.

use pscale_exec::ExecError;
use pscale_sql::SqlError;
use pscale_sql::plan::from_exec;
use pscale_store::StoreError;

/// Why an operation failed.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The command is wrong, or a limit was met.
    Sql(SqlError),
    /// A row breaks a constraint.
    Violation(Box<Violation>),
    /// The store refused or failed it.
    Store(StoreError),
}

/// A row that breaks a constraint, with the objects Postgres names in the error's fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Violation {
    /// The error.
    pub error: SqlError,
    /// The table's schema.
    pub schema: String,
    /// The table.
    pub table: String,
    /// The column, for `NOT NULL`.
    pub column: Option<String>,
    /// The constraint or the unique index.
    pub constraint: Option<String>,
}

impl From<SqlError> for Error {
    fn from(e: SqlError) -> Self {
        Error::Sql(e)
    }
}

impl From<ExecError> for Error {
    fn from(e: ExecError) -> Self {
        Error::Sql(from_exec(e))
    }
}

impl From<StoreError> for Error {
    fn from(e: StoreError) -> Self {
        Error::Store(e)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Sql(e) => write!(f, "{e}"),
            Error::Violation(v) => write!(f, "{}", v.error),
            Error::Store(e) => write!(f, "{}: {e}", e.sqlstate()),
        }
    }
}

impl std::error::Error for Error {}
