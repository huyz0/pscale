//! The constraints that `ALTER TABLE` makes.

use pg_query::protobuf::{ConstrType, Constraint};

use super::super::define::{MAX_KEYS, too_many_keys};
use super::super::foreign::NewForeign;
use super::super::{is_system_column, on_system_column};
use super::{Action, AlterTable, Expression, Pass, refused};
use crate::bind::string;
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};

/// `ADD CONSTRAINT`, or a constraint of a new column.
pub(super) fn constraint(k: &Constraint, sql: &str) -> SqlResult<(Pass, Action)> {
    let name = (!k.conname.is_empty()).then(|| k.conname.clone());
    let feature = match ConstrType::try_from(k.contype) {
        Ok(ConstrType::ConstrCheck) => {
            let condition = Expression(k.raw_expr.clone().ok_or_else(refused)?);
            let action = Action::AddCheck {
                name,
                condition,
                not_valid: k.skip_validation,
                no_inherit: k.is_no_inherit,
            };
            return Ok((Pass::Checks, action));
        }
        Ok(t @ (ConstrType::ConstrPrimary | ConstrType::ConstrUnique)) => {
            let feature = [
                (!k.indexname.is_empty(), "ADD CONSTRAINT USING INDEX"),
                (k.deferrable || k.initdeferred, "a deferrable constraint"),
                (k.nulls_not_distinct, "NULLS NOT DISTINCT"),
                (!k.including.is_empty(), "INCLUDE"),
                (!k.indexspace.is_empty(), "TABLESPACE"),
                (!k.options.is_empty(), "index storage parameters"),
            ];
            match feature.into_iter().find(|(given, _)| *given) {
                Some((_, feature)) => feature,
                None => {
                    let action = Action::AddKey {
                        primary: t == ConstrType::ConstrPrimary,
                        name,
                        columns: k.keys.iter().filter_map(string).map(Into::into).collect(),
                        at: k.location,
                    };
                    return Ok((Pass::Indexes, action));
                }
            }
        }
        Ok(ConstrType::ConstrForeign) => {
            let new = NewForeign::read(k, sql, None)?;
            return Ok((Pass::Checks, Action::AddForeign(Box::new(new))));
        }
        Ok(ConstrType::ConstrExclusion) => "EXCLUDE",
        _ => return Err(refused()),
    };
    Err(SqlError::unsupported(feature))
}

impl AlterTable {
    /// `transformIndexConstraint` and `DefineIndex`: the `columns` of `table` that a new key has.
    pub fn key_columns(
        &self,
        (columns, at): (&[String], i32),
        primary: bool,
        table: &TableDef,
    ) -> SqlResult<Vec<usize>> {
        let kind = if primary { "primary key" } else { "unique" };
        for (i, n) in columns.iter().enumerate() {
            if columns[..i].contains(n) {
                let e = format!("column \"{n}\" appears twice in {kind} constraint");
                return Err(SqlError::at(SqlState::DUPLICATE_COLUMN, e, &self.sql, at));
            }
        }
        if columns.len() > MAX_KEYS {
            return Err(too_many_keys());
        }
        let mut out = Vec::with_capacity(columns.len());
        for n in columns {
            let is = |c: &ColumnDef| !c.is_hidden() && *c.name == **n;
            out.push(match table.columns.iter().position(is) {
                Some(i) => i,
                // The columns of a primary key are first made NOT NULL.
                None if is_system_column(n) && primary => {
                    let e = format!("cannot alter system column \"{n}\"");
                    return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
                }
                None if is_system_column(n) => return Err(on_system_column()),
                None => {
                    let e = match primary {
                        true => format!(
                            "column \"{n}\" of relation \"{}\" does not exist",
                            table.name
                        ),
                        false => format!("column \"{n}\" named in key does not exist"),
                    };
                    return Err(SqlError::new(SqlState::UNDEFINED_COLUMN, e));
                }
            });
        }
        Ok(out)
    }
}
