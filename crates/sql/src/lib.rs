//! SQL front of the executor (OQ-52): Postgres 17's grammar through `pg_query`, binding with
//! Postgres's name and type resolution, describe, planning and the plan cache.

pub mod cache;
mod catalog;
mod chain;
mod ddl;
#[cfg(test)]
mod depth;
mod error;
pub mod explain;
mod ffi;
pub mod foreign;
pub mod parse;
mod pgcat;
pub mod plan;
pub mod qualified;
pub(crate) mod resolve;
pub mod search;
mod sequence;
mod show;
pub mod types;
mod uses;
pub mod utility;

pub use catalog::{
    Catalog, CheckDef, CheckOption, ColumnDef, ColumnStats, Constraint, Identity, IndexDef,
    MemCatalog, StoodFor, TableDef, ViewColumn, ViewDef, ViewOptions,
};
pub use error::{SqlError, SqlResult, SqlState};
pub mod bind;
pub mod ir;

pub use bind::{
    Bound, Needed, NewQuery, OutputColumn, Settings, Statement, Updatable, check_columns,
    not_updatable, updatable, view_query,
};
pub use chain::MAX_CHAIN;
pub use sequence::{SequenceDef, SequenceOwner, SequenceParams, SequenceState};
pub use show::{Layout, shown_check, shown_constraint, shown_default, shown_view};
pub use uses::{Use, uses};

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
    bind_one(catalog, settings, sql, Some(param_types))
}

/// Parses and binds a simple query, which has no parameters: a `$n` in it is 42P02.
pub fn bind_simple(catalog: &dyn Catalog, settings: &Settings, sql: &str) -> SqlResult<Bound> {
    bind_one(catalog, settings, sql, None)
}

fn bind_one(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    param_types: Option<&[types::SqlType]>,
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
    fn statements_outside_the_binder_are_refused_by_their_command_tag() {
        let c = MemCatalog::new();
        let s = Settings::default();
        for (sql, tag) in [
            (
                "merge into t using u on true when matched then delete",
                "MERGE",
            ),
            ("create table t (a int)", "CREATE TABLE"),
            ("create table t as select 1", "CREATE TABLE AS"),
            ("create index on t (a)", "CREATE INDEX"),
            ("create view v as select 1", "CREATE VIEW"),
            ("drop table t", "DROP"),
            ("alter table t add column b int", "ALTER TABLE"),
            ("truncate t", "TRUNCATE TABLE"),
            ("begin", "transaction control"),
            ("set search_path = x", "SET"),
            ("show search_path", "SHOW"),
            ("explain select 1", "EXPLAIN"),
            ("copy t from stdin", "COPY"),
            ("prepare p as select 1", "PREPARE"),
            ("execute p", "EXECUTE"),
            ("deallocate p", "DEALLOCATE"),
            ("call f()", "CALL"),
            ("do 'begin end'", "DO"),
            ("lock t", "LOCK TABLE"),
            ("vacuum", "VACUUM"),
            ("listen x", "this statement"),
        ] {
            let e = bind_sql(&c, &s, sql, &[]).expect_err(sql);
            assert_eq!(e.message, format!("{tag} is not supported"), "{sql}");
        }
    }

    #[test]
    fn a_parameter_of_type_zero_is_inferred_and_a_given_one_kept() {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table t (a int8)").expect("ddl");
        let s = Settings::default();
        let sql = "select a from t where a = $1";
        let unknown = types::SqlType { oid: 0, typmod: -1 };
        let b = bind_sql(&c, &s, sql, &[unknown]).expect("binds");
        assert_eq!(b.params[0].oid, types::INT8);
        let int4 = types::SqlType {
            oid: types::INT4,
            typmod: -1,
        };
        let b = bind_sql(&c, &s, sql, &[int4]).expect("binds");
        assert_eq!(b.params[0].oid, types::INT4);
        // Later uses agree with the first type, or are untyped; each $n up to the highest
        // needs a type (Postgres 17.12's answers).
        let oids = |sql: &str| -> Result<Vec<u32>, String> {
            bind_sql(&c, &s, sql, &[])
                .map(|b| b.params.iter().map(|t| t.oid).collect())
                .map_err(|e| format!("{} {}", e.code.as_str(), e.message))
        };
        assert_eq!(oids("select $1::int4, $1"), Ok(vec![types::INT4]));
        assert_eq!(oids("select $1 = 1 and $1 = 2"), Ok(vec![types::INT4]));
        assert_eq!(oids("select $1 = $1"), Ok(vec![types::TEXT]));
        assert_eq!(oids("select $1::int4, $1::text"), Ok(vec![types::INT4]));
        assert_eq!(oids("select $1"), Ok(vec![types::TEXT]));
        let undetermined = "42P18 could not determine data type of parameter $1";
        assert_eq!(oids("select $2::int4"), Err(undetermined.to_string()));
        assert_eq!(
            oids("select 1 where $1 is null"),
            Err(undetermined.to_string())
        );
        // The protocol's highest parameter number binds; past it there is no parameter.
        assert_eq!(oids("select $65535::int4"), Err(undetermined.to_string()));
        for n in [65_536, 70_000] {
            assert_eq!(
                oids(&format!("select ${n}::int4")),
                Err(format!("42P02 there is no parameter ${n}"))
            );
        }
    }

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
