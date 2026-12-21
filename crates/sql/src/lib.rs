//! SQL front of the executor (OQ-52): Postgres 17's grammar through `pg_query`, binding with
//! Postgres's name and type resolution, describe, planning and the plan cache.

pub mod cache;
mod catalog;
mod chain;
mod ddl;
#[cfg(test)]
mod depth;
mod error;
mod ffi;
pub mod parse;
mod pgcat;
pub mod plan;
pub(crate) mod resolve;
pub mod types;

pub use catalog::{Catalog, ColumnDef, ColumnStats, IndexDef, MemCatalog, TableDef};
pub use error::{SqlError, SqlResult, SqlState};
pub mod bind;
pub mod ir;

pub use bind::{Bound, OutputColumn, Settings, Statement};
pub use chain::MAX_CHAIN;

/// The deepest parse tree decoded, in nested protobuf messages. The grammar's stack bounds
/// nesting by parentheses (`42601` "memory exhausted") but not a left-associative chain such as
/// `1 + 1 + ...`, whose tree is as deep as the chain. [`MAX_CHAIN`] bounds such chains in the
/// text; this backs it on the tree: a tree deeper than this is refused with `54001` before
/// decoding, which recurses once per message.
pub const MAX_TREE_DEPTH: usize = 40_000;

/// The stack a thread needs to parse, bind and plan any statement, in an optimised build:
/// decoding a tree [`MAX_TREE_DEPTH`] deep, then binding at most [`MAX_DEPTH`](bind::MAX_DEPTH)
/// nested expressions. Measured on the depth corpus plus 20,000-term chains (`tests/oracle.rs`,
/// which plans every statement that binds): 24 MiB overflows, 32 MiB suffices, so this is
/// twice that. It is address space: only pages touched
/// are committed.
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

#[cfg(test)]
mod api_tests {
    use super::*;

    #[test]
    fn an_empty_or_multi_statement_text_is_refused_as_postgres_refuses_it() {
        let c = MemCatalog::new();
        let s = Settings::default();
        for (sql, message) in [
            ("", "empty query"),
            ("  ;  ", "empty query"),
            (
                "select 1; select 2",
                "cannot insert multiple commands into a prepared statement",
            ),
        ] {
            let e = bind_sql(&c, &s, sql, &[]).expect_err(sql);
            assert_eq!((e.code.as_str(), e.message.as_str()), ("42601", message));
        }
    }

    #[test]
    fn the_planning_stack_is_the_measured_need_doubled() {
        // 32 MiB was measured to suffice for the deepest statement accepted.
        assert_eq!(STACK_BYTES, 2 * (32 << 20));
    }
}
