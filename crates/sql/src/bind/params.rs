//! The types of a statement's parameters.

use super::Binder;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::Expr;
use crate::types::{SqlType, UNKNOWN, type_name};

impl Binder<'_> {
    /// Records `$n`'s type when first resolved; a second, different one is Postgres's
    /// `42P08`.
    pub fn set_param(&mut self, n: u32, ty: SqlType, location: i32) -> SqlResult<SqlType> {
        let i = n as usize - 1;
        if self.params.len() <= i {
            self.params.resize(i + 1, None);
        }
        match self.params[i] {
            None => {
                self.params[i] = Some(SqlType::new(ty.oid));
                Ok(SqlType::new(ty.oid))
            }
            Some(t) if t.oid == ty.oid || ty.oid == UNKNOWN => Ok(t),
            Some(t) => Err(self
                .err_at(
                    SqlState(*b"42P08"),
                    format!("inconsistent types deduced for parameter ${n}"),
                    location,
                )
                .with_detail(format!("{} versus {}", type_name(t.oid), type_name(ty.oid)))),
        }
    }

    /// Leaves `e` as it is if it is a parameter without a type, for `finish_params` to
    /// refuse, and says whether it is one.
    pub(crate) fn leave_untyped(&mut self, e: &Expr) -> bool {
        match e {
            Expr::Param { n, ty } if ty.oid == UNKNOWN => {
                self.untyped.push(*n);
                true
            }
            _ => false,
        }
    }

    /// `check_variable_parameters`: every `$n` up to the highest has a type, and had it
    /// wherever it is used.
    pub(super) fn finish_params(&self) -> SqlResult<Vec<SqlType>> {
        let message = |n: usize| format!("could not determine data type of parameter ${n}");
        for n in &self.untyped {
            let ty = self.params.get(*n as usize - 1).copied().flatten();
            if ty.is_some_and(|t| t.oid != UNKNOWN) {
                let at = self.untyped_at.get(n).copied().unwrap_or(-1);
                return Err(self.err_at(SqlState(*b"42P08"), message(*n as usize), at));
            }
        }
        self.params
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                Some(t) if t.oid != UNKNOWN => Ok(*t),
                _ => Err(SqlError::new(
                    SqlState::INDETERMINATE_DATATYPE,
                    message(i + 1),
                )),
            })
            .collect()
    }
}
