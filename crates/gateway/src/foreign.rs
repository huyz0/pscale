//! Foreign keys (`ri_triggers.c`): what a statement wrote that a constraint is about is looked at when
//! it has done all its writes, as Postgres's triggers do.
//!
//! A row that refers to another locks it `FOR KEY SHARE` as soon as its batch is written. One that is not
//! there, or is about to go, is asked for again at the end of the statement. What was done to rows that
//! others may refer to is kept until then: the rows that do are looked for, or changed by statements of
//! their own, which may have the same to do in turn.

mod act;
mod again;
mod defer;
mod fire;
mod keying;
mod left;
mod refer;
mod scan;
mod valid;
mod words;

pub(crate) use defer::Waits;
pub(crate) use fire::{After, Gone, is_alike, reached};
pub(crate) use refer::{Columns, Refs, Watch};

use pscale_catalog::{Table, Violation, key_text};
use pscale_exec::plan::TableRef;
use pscale_exec::row::decode_into;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::{SqlError, SqlState};

use crate::error::{Failure, Result};
use crate::run::Statement;

impl Statement {
    /// For casts of values that are stored.
    pub(crate) fn env(&self) -> Env<'_> {
        Env {
            style: &self.style,
            now: Some(self.now),
            ..Env::default()
        }
    }
}

/// The stored `row` of `table`.
fn decoded(table: &TableRef, row: Vec<u8>) -> Result<Vec<Datum>> {
    let row = table.whole(row)?;
    let all = vec![true; table.columns.len()];
    let columns = table.columns.iter();
    let columns = columns.map(|f| pscale_exec::batch::Column::with_capacity(f.ty, 1));
    let mut columns = columns.collect::<pscale_exec::Result<Vec<_>>>()?;
    decode_into(&row, &table.columns, &all, &mut columns)?;
    Ok(columns.iter().map(|c| c.datum(0)).collect())
}

/// `ri_ReportViolation`: `row` is one of `table`, which has `columns` of the key.
fn violation(k: &ForeignKey, child: &Table, message: String, detail: String) -> Failure {
    let error = SqlError::new(SqlState::FOREIGN_KEY_VIOLATION, message).with_detail(detail);
    Violation {
        error,
        schema: child.def.schema.clone(),
        table: child.def.name.clone(),
        column: None,
        constraint: Some(k.name.clone()),
    }
    .into()
}

/// `row` of `child` refers to a row of `parent` that is not there.
fn missing(
    k: &ForeignKey,
    (child, parent): (&Table, &Table),
    row: &[Datum],
    style: &Style,
) -> Failure {
    let key = key_text(&child.rows, &k.columns, row, style);
    violation(
        k,
        child,
        broken_by(child, k),
        format!("{key} is not present in table \"{}\".", parent.def.name),
    )
}

/// `MATCH FULL`: some of the values are null and some are not.
fn mixed(k: &ForeignKey, child: &Table) -> Failure {
    let detail = "MATCH FULL does not allow mixing of null and nonnull key values.";
    violation(k, child, broken_by(child, k), detail.into())
}

fn broken_by(child: &Table, k: &ForeignKey) -> String {
    format!(
        "insert or update on table \"{}\" violates foreign key constraint \"{}\"",
        child.def.name, k.name
    )
}

/// `row` of `parent`, which has the columns of the key, is gone, and there are still rows that refer to it.
fn still(
    k: &ForeignKey,
    (child, parent): (&Table, &Table),
    row: &[Datum],
    style: &Style,
) -> Failure {
    let (of, by) = (&parent.def.name, &child.def.name);
    let key = key_text(&parent.rows, &k.keys, row, style);
    let message = format!(
        "update or delete on table \"{of}\" violates foreign key constraint \"{}\" on table \"{by}\"",
        k.name
    );
    violation(
        k,
        child,
        message,
        format!("{key} is still referenced from table \"{by}\"."),
    )
}
