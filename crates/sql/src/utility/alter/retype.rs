//! `ALTER COLUMN ... TYPE`: what the values of a column become, and what its default and the `CHECK`s of
//! its table, all read as of the old types, are over the new ones.

use pg_query::protobuf::{ColumnDef as PgColumn, DefElem, Node, TypeName, node::Node as N};
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::TypeKind;

use super::{Action, AlterTable, nowhere};
use crate::bind::{bind_transform, stored, string};
use crate::catalog::{CheckDef, ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{CastKind, Expr};
use crate::show::{shown_check, shown_default};
use crate::types::{
    NUMERIC, SqlType, TEXT, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, VARBIT, VARCHAR, VOID,
    element_type, type_name, type_name_with_typmod,
};
use crate::utility::default::{check_text, default_text, transform_text};
use crate::utility::define::{column_type, serial};
use crate::utility::sequence::SequenceOptions;

/// The new type of a column and what is to give its values, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct WrittenType(pub(super) Box<PgColumn>);

/// What a column is to be.
#[derive(Clone, Debug, PartialEq)]
pub struct Retyped {
    /// The column, by ordinal.
    pub column: usize,
    /// Its type.
    pub ty: SqlType,
    /// What gives its values, over the columns as they are; none if they stay as they are stored.
    pub values: Option<String>,
}

impl WrittenType {
    pub(super) fn type_name(&self) -> Option<&TypeName> {
        self.0.type_name.as_ref()
    }

    /// Whether it says what gives the values.
    pub(super) fn has_expression(&self) -> bool {
        self.0.raw_default.is_some()
    }
}

/// Whether each value of a column of type `old` is stored as it is in one of type `new`, which
/// allows as much.
fn is_wider(old: SqlType, new: SqlType) -> bool {
    if new.typmod < 0 {
        return true;
    }
    // The digits, and those after the point (`numeric_support`).
    let digits = |t: SqlType| ((t.typmod - 4) >> 16, (t.typmod - 4) & 0x7ff);
    match element_type(old.oid).unwrap_or(old.oid) {
        NUMERIC => {
            let ((a, s), (b, t)) = (digits(old), digits(new));
            old.typmod >= 0 && a <= b && s == t
        }
        VARCHAR | VARBIT => old.typmod >= 0 && old.typmod <= new.typmod,
        // Digits of a second, of which there are six (`TemporalSimplify`).
        TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ => {
            new.typmod >= 6 || (old.typmod >= 0 && old.typmod <= new.typmod)
        }
        _ => false,
    }
}

/// Whether values of the two types are stored alike.
fn is_alike(a: u32, b: u32) -> bool {
    let kind = |oid| TypeKind::of_oid(if oid == VARCHAR { TEXT } else { oid });
    kind(a) == kind(b)
}

/// Whether `e` gives the value of column `at`, which has the type `old`, as it is stored
/// (`ATColumnChangeRequiresRewrite`).
fn is_as_stored(e: &Expr, at: usize, old: SqlType) -> bool {
    match e {
        Expr::Col { id, .. } => *id as usize == at,
        Expr::Cast { arg, ty, kind, .. } => {
            let same = is_alike(arg.ty().oid, ty.oid)
                && match kind {
                    CastKind::Relabel => true,
                    CastKind::Typmod { .. } => is_wider(old, *ty),
                    _ => false,
                };
            same && is_as_stored(arg, at, old)
        }
        _ => false,
    }
}

impl AlterTable {
    /// The columns whose types it changes, in the order written.
    pub fn retyped_columns(&self) -> impl Iterator<Item = (&str, &WrittenType)> {
        self.steps.iter().filter_map(|(_, a)| match a {
            Action::Retype(name, to) => Some((&**name, to)),
            _ => None,
        })
    }

    /// `transformAlterTableStmt` of `ALTER COLUMN ... TYPE`: refuses what cannot be said of the row.
    pub fn check_transform(&self, w: &WrittenType, table: &TableDef) -> SqlResult<()> {
        let e = w.0.raw_default.as_deref();
        e.map_or(Ok(()), |e| {
            bind_transform(&self.sql, e, table, None).map(|_| ())
        })
    }

    /// The options that give the sequence of an identity column the type of the column.
    pub fn type_option(&self, w: &WrittenType) -> SequenceOptions {
        let ty = w.type_name().cloned().map(N::TypeName);
        let option = DefElem {
            defname: "as".into(),
            arg: Some(Box::new(Node { node: ty })),
            ..DefElem::default()
        };
        let option = Node {
            node: Some(N::DefElem(Box::new(option))),
        };
        SequenceOptions::new(&[option], &self.sql, None, true)
    }

    /// `ATPrepAlterColumnType`: what column `at` of `table` is to be.
    pub fn retyped(
        &self,
        w: &WrittenType,
        (table, at): (&TableDef, usize),
        (style, now): (&Style, Option<i64>),
    ) -> SqlResult<Retyped> {
        let column = &table.columns[at];
        let name = &column.name;
        if serial(w.type_name()).is_some() {
            // It is a type to `CREATE TABLE` and `ADD COLUMN` alone.
            let names = w.type_name().into_iter().flat_map(|t| &t.names);
            let last = names.filter_map(string).next_back().unwrap_or_default();
            let e = format!("type \"{last}\" does not exist");
            return Err(SqlError::new(SqlState::UNDEFINED_OBJECT, e));
        }
        let ty = column_type(w.type_name(), &self.sql).map_err(nowhere)?;
        let ty = ty.ok_or_else(|| SqlError::unsupported("this column type"))?;
        if ty.oid == VOID {
            let e = format!("column \"{name}\" has pseudo-type void");
            return Err(SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e));
        }
        if w.0.coll_clause.is_some() {
            return Err(SqlError::unsupported("COLLATE"));
        }
        let own = Node {
            node: Some(N::ColumnRef(pg_query::protobuf::ColumnRef {
                fields: vec![Node {
                    node: Some(N::String(pg_query::protobuf::String {
                        sval: name.to_string(),
                    })),
                }],
                location: -1,
            })),
        };
        let given = w.0.raw_default.as_deref();
        let e = given.unwrap_or(&own);
        let Some(bound) = bind_transform(&self.sql, e, table, Some(ty)).map_err(nowhere)? else {
            let to = type_name(ty.oid);
            let (e, hint) = match given {
                Some(_) => (
                    format!(
                        "result of USING clause for column \"{name}\" cannot be cast automatically to type {to}"
                    ),
                    "You might need to add an explicit cast.".to_string(),
                ),
                None => (
                    format!("column \"{name}\" cannot be cast automatically to type {to}"),
                    format!(
                        "You might need to specify \"USING {}::{}\".",
                        quote_ident(name),
                        type_name_with_typmod(ty)
                    ),
                ),
            };
            return Err(SqlError::new(SqlState::DATATYPE_MISMATCH, e).with_hint(hint));
        };
        let env = &Env {
            style,
            now,
            ..Env::default()
        };
        Ok(Retyped {
            column: at,
            ty,
            values: match is_as_stored(&bound, at, column.ty) {
                true => None,
                false => Some(transform_text(&self.sql, e, bound, env).map_err(nowhere)?),
            },
        })
    }
}

/// The text of the default of `column` once it is of type `ty` (`ATExecAlterColumnType`): what is
/// shown of it is converted, not what it is converted from.
pub fn retyped_default(column: &ColumnDef, ty: SqlType) -> SqlResult<Option<String>> {
    let Some(shown) = shown_default(column, <&Style>::default(), false)? else {
        return Ok(None);
    };
    let new = ColumnDef {
        ty,
        ..column.clone()
    };
    let e = stored(&shown, &column.name)?;
    let text = default_text(&format!("SELECT {shown}"), &e, &new, &Env::default());
    text.map_err(|e| match e.code {
        SqlState::DATATYPE_MISMATCH => SqlError::new(
            e.code,
            format!(
                "default for column \"{}\" cannot be cast automatically to type {}",
                column.name,
                type_name(ty.oid)
            ),
        ),
        _ => nowhere(e),
    })
}

/// The condition of `check`, one of `old`, for the table once it is `new` (`ATPostAlterTypeCleanup`): that
/// which is shown is read again.
pub fn retyped_check(check: &CheckDef, old: &TableDef, new: &TableDef) -> SqlResult<String> {
    let shown = shown_check(old, check, <&Style>::default(), false)?;
    let e = stored(&shown, &check.name)?;
    let read = check_text(&format!("SELECT {shown}"), &e, new, &Env::default());
    read.map(|(text, _)| text).map_err(nowhere)
}
