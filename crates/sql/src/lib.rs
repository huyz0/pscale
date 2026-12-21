//! SQL front of the executor (OQ-52): Postgres 17's grammar through `pg_query`, binding with
//! Postgres's name and type resolution, describe, planning and the plan cache.

mod catalog;
mod ddl;
mod error;
mod ffi;
pub mod parse;
mod pgcat;
pub(crate) mod resolve;
pub mod types;

pub use catalog::{Catalog, ColumnDef, ColumnStats, IndexDef, MemCatalog, TableDef};
pub use error::{SqlError, SqlResult, SqlState};
pub mod bind;
pub mod ir;

pub use bind::{Bound, OutputColumn, Settings, Statement};

/// The stack a thread needs to parse and bind any statement the grammar accepts, in an
/// optimised build. The grammar stops at 10,000 parser stack entries (`42601` "memory
/// exhausted"), about 3,300 nested subqueries, and the binder at
/// [`MAX_DEPTH`](bind::MAX_DEPTH) nested expressions (`54001`). Decoding the parse tree
/// recurses once per nested protobuf message: 3,000 nested subqueries took between 20 and 24
/// MiB optimised, so 64 MiB leaves headroom. It is address space: only pages touched are
/// committed.
pub const STACK_BYTES: usize = 64 << 20;

/// Parses and binds one statement: what a protocol `Parse` plus `Describe` does.
pub fn bind_sql(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    param_types: &[types::SqlType],
) -> SqlResult<Bound> {
    let stmts = parse::parse(sql, settings.standard_conforming_strings)?;
    match stmts.as_slice() {
        [one] => bind::bind(catalog, settings, sql, one, param_types),
        [] => Err(SqlError::new(SqlState::SYNTAX_ERROR, "empty query")),
        _ => Err(SqlError::new(
            SqlState::SYNTAX_ERROR,
            "cannot insert multiple commands into a prepared statement",
        )),
    }
}
