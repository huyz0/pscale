//! The errors of a row that breaks a constraint.

use pscale_catalog::{Table, Violation, key_text};
use pscale_exec::scalar::array;
use pscale_exec::scalar::bits::Bits;
use pscale_exec::scalar::ops::output;
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::{SqlError, SqlState};

use super::Target;
use crate::error::{Failure, Result};

fn violation(
    table: &Table,
    error: SqlError,
    column: Option<&str>,
    constraint: Option<&str>,
) -> Failure {
    Violation {
        error,
        schema: table.def.schema.clone(),
        table: table.def.name.clone(),
        column: column.map(Into::into),
        constraint: constraint.map(Into::into),
    }
    .into()
}

impl Target<'_> {
    /// `row` would have the primary key or the unique index's entry `key`, which another has.
    pub(super) fn key_taken(&self, key: &[u8], row: &[Datum]) -> Failure {
        let id = super::index_of(key);
        let table = self.table_of(key);
        let (name, columns) = match table.indexes.iter().find(|i| i.stored_under() == id) {
            Some(i) => (&*i.name, &i.columns),
            None => {
                let name = table.primary_key_name.as_deref().unwrap_or_default();
                (name, &table.rows.primary_key)
            }
        };
        self.taken((table, name), columns, row)
    }

    /// `_bt_check_unique`.
    fn taken(&self, (table, name): (&Table, &str), columns: &[usize], row: &[Datum]) -> Failure {
        let key = key_text(&table.rows, columns, row, &self.st.style);
        let e = SqlError::new(
            SqlState::UNIQUE_VIOLATION,
            format!("duplicate key value violates unique constraint \"{name}\""),
        )
        .with_detail(format!("{key} already exists."));
        violation(table, e, None, Some(name))
    }

    /// `ExecConstraints`: `broken` is the first `CHECK` that `row` breaks, or null.
    pub(super) fn check(&self, row: &[Datum], broken: &Datum) -> Result<()> {
        self.check_nulls(row)?;
        let Datum::Int4(at @ 0..) = broken else {
            return Ok(());
        };
        let check = self.table().def.checks.get(*at as usize);
        let name = check.map_or("", |c| &c.name);
        let e = SqlError::new(
            SqlState::CHECK_VIOLATION,
            format!(
                "new row for relation \"{}\" violates check constraint \"{name}\"",
                self.table().def.name
            ),
        )
        .with_detail(format!("Failing row contains {}.", self.shown(row)));
        Err(violation(self.table(), e, None, Some(name)))
    }

    /// `ExecWithCheckOptions`, once `row` is written: `broken` as [`check`](Self::check) has it, or
    /// below zero, for the view that the row is not in.
    pub(super) fn check_views(&self, row: &[Datum], broken: &Datum) -> Result<()> {
        let Datum::Int4(at @ ..0) = broken else {
            return Ok(());
        };
        let view = self.write.options.get(!at as usize);
        let e = SqlError::new(
            SqlState::WITH_CHECK_OPTION_VIOLATION,
            format!(
                "new row violates check option for view \"{}\"",
                view.map_or("", String::as_str)
            ),
        );
        Err(e
            .with_detail(format!("Failing row contains {}.", self.shown(row)))
            .into())
    }

    pub(super) fn check_nulls(&self, row: &[Datum]) -> Result<()> {
        let columns = &self.table().def.columns;
        let bad = columns
            .iter()
            .zip(row)
            .find(|(c, v)| c.not_null && v.is_null());
        let Some((c, _)) = bad else {
            return Ok(());
        };
        let e = SqlError::new(
            SqlState::NOT_NULL_VIOLATION,
            format!(
                "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                c.name,
                self.table().def.name
            ),
        )
        .with_detail(format!("Failing row contains {}.", self.shown(row)));
        Err(violation(self.table(), e, Some(&c.name), None))
    }

    /// `ExecBuildSlotValueDescription`: each value cut to 64 bytes.
    pub(super) fn shown(&self, row: &[Datum]) -> String {
        let mut out = String::from("(");
        for (c, v) in self.table().def.columns.iter().zip(row) {
            if c.is_hidden() {
                continue;
            }
            if out.len() > 1 {
                out.push_str(", ");
            }
            out.push_str(&self.shown_value(v));
        }
        out.push(')');
        out
    }

    /// `v`, cut to 64 bytes.
    pub(super) fn shown_value(&self, v: &Datum) -> String {
        let mut one = String::new();
        match v {
            Datum::Null => one.push_str("null"),
            Datum::Array(b) => {
                ArrayRef::new(b)
                    .iter()
                    .for_each(|a| array::output(a, &self.st.style, 64, &mut one));
            }
            Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b) => {
                Bits::of(b).first(65).write(&mut one);
            }
            v => output(v, &self.st.style, &mut one),
        }
        if one.len() > 64 {
            one.truncate(one.floor_char_boundary(64));
            one.push_str("...");
        }
        one
    }
}
