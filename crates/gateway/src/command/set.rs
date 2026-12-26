//! `SET` and `SHOW`: a session's settings, and those that are the transaction's modes.

use pscale_exec::batch::{Batch, Column};
use pscale_exec::types::{Datum, SqlType};
use pscale_sql::utility::{Level, Mode, SetValue};
use pscale_wire::PgError;

use super::{ModeName, mode_name, on_off, shown};
use crate::block::level_name;
use crate::error::{Result, fail};
use crate::guc::{boolean, level};
use crate::session::Session;

impl Session {
    /// `SET SESSION CHARACTERISTICS`: the defaults of later transactions.
    pub(super) fn set_defaults(&mut self, modes: &[Mode]) -> Result<()> {
        for m in modes {
            let (name, value) = match *m {
                Mode::Isolation(l) => ("default_transaction_isolation", level_name(l)),
                Mode::ReadOnly(b) => ("default_transaction_read_only", on_off(b)),
                Mode::Deferrable(b) => ("default_transaction_deferrable", on_off(b)),
            };
            let value = SetValue::Text(value.into());
            self.gucs.set(name, &[value], false)?;
        }
        Ok(())
    }

    pub(super) fn set(&mut self, name: &str, values: &[SetValue], local: bool) -> Result<()> {
        let Some(mode) = mode_name(name) else {
            self.gucs.set(name, values, local)?;
            if let Some(t) = self.block.begun() {
                t.set_limits(self.gucs.get().limits);
            }
            return Ok(());
        };
        let Some(v) = values.first() else {
            return fail(b"0A000", format!("parameter \"{name}\" cannot be reset"));
        };
        let v = v.as_str();
        let flag = || match boolean(v) {
            Some(b) => Ok(b),
            None => fail(
                b"22023",
                format!("parameter \"{name}\" requires a Boolean value"),
            ),
        };
        let mode = match mode {
            ModeName::Isolation => {
                let l = level(&v.to_ascii_lowercase());
                if l == Level::ReadCommitted && !v.eq_ignore_ascii_case("read committed") {
                    let e = PgError::error(
                        *b"22023",
                        format!("invalid value for parameter \"{name}\": \"{v}\""),
                    );
                    return Err(crate::error::Failure::from(e).with_hint(
                        "Available values: serializable, repeatable read, read committed, read uncommitted.",
                    ));
                }
                Mode::Isolation(l)
            }
            ModeName::ReadOnly => Mode::ReadOnly(flag()?),
            ModeName::Deferrable => Mode::Deferrable(flag()?),
        };
        self.block.set_modes(&[mode])
    }

    pub(super) fn show(&self, name: &str) -> Result<Batch> {
        let text = |s: &str| Datum::Text(s.into());
        let column = |all: &[Datum]| Column::from_datums(SqlType::TEXT, all);
        if name.eq_ignore_ascii_case("all") {
            let rows: Vec<_> = self.gucs.show_all().map(|r| r.map(text)).collect();
            let mut columns = Vec::new();
            for i in 0..3 {
                let all: Vec<Datum> = rows.iter().map(|r| r[i].clone()).collect();
                columns.push(column(&all)?);
            }
            return Ok(Batch::new(columns, rows.len()));
        }
        let value = shown(&self.gucs, *self.block.modes(), name)?;
        Ok(Batch::new(vec![column(&[text(&value)])?], 1))
    }
}
