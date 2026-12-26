//! Lists of values and operations on arrays (`ScalarArrayOpExpr`, `ArrayExpr`, `SubscriptingRef`).

use super::{Kind, Printer, function, operator};
use crate::error::SqlResult;
use crate::ir::{ArrayForm, Bounds, CastKind, Expr, Form};
use crate::types::{Oid, SqlType, UNKNOWN, array_type, type_name_with_typmod};

impl Printer<'_> {
    /// `x IN (..)`, which is `x = ANY (ARRAY[..])`.
    pub(super) fn in_list(
        &mut self,
        of: Kind<'_>,
        arg: &Expr,
        list: &[Expr],
        (op, all): (Oid, bool),
    ) -> SqlResult<()> {
        // The array is of the values' common type and then cast to the operator's.
        let below: Option<Vec<Expr>> = { list.iter() }
            .map(|e| match e {
                Expr::Cast {
                    arg,
                    form: Form::Plain,
                    kind: CastKind::Relabel,
                    ..
                } => Some((**arg).clone()),
                _ => None,
            })
            .collect();
        // The value is of that type, too.
        let common = match arg {
            Expr::Cast {
                arg,
                form: Form::Plain,
                ..
            } => arg.ty().oid,
            _ => UNKNOWN,
        };
        let below = below.filter(|b| b.iter().all(|e| e.ty().oid == common));
        let to = list.first().map_or(UNKNOWN, |e| e.ty().oid);
        self.grouped(|p| {
            p.part(arg, true, of, true)?;
            p.push(&format!(
                " {} {} (",
                operator(op),
                if all { "ALL" } else { "ANY" }
            ));
            match below {
                Some(b) => {
                    p.grouped(|p| {
                        p.push("ARRAY[");
                        p.list(&b)?;
                        p.push("]");
                        Ok(())
                    })?;
                    let ty = SqlType::new(array_type(to).unwrap_or(to));
                    p.push(&format!("]::{}", type_name_with_typmod(ty))[1..]);
                }
                None => {
                    p.push("ARRAY[");
                    p.list(list)?;
                    p.push("]");
                }
            }
            p.push(")");
            Ok(())
        })
    }

    pub(super) fn array(
        &mut self,
        of: Kind<'_>,
        form: &ArrayForm,
        args: &[Expr],
        ty: SqlType,
    ) -> SqlResult<()> {
        match (form, args) {
            (ArrayForm::Build { .. }, _) => {
                self.push("ARRAY[");
                self.list(args)?;
                self.push("]");
                if args.is_empty() {
                    self.push(&format!(
                        "::{}",
                        type_name_with_typmod(SqlType::new(ty.oid))
                    ));
                }
            }
            (ArrayForm::Row { .. } | ArrayForm::Field(..) | ArrayForm::AllNull(_), _) => {
                self.record(form, args, ty)?;
            }
            (ArrayForm::Element, [of, at @ ..]) => {
                self.base(of)?;
                for e in at {
                    self.push("[");
                    self.expr(e, false)?;
                    self.push("]");
                }
            }
            (ArrayForm::Slice(bounds), [of, at @ ..]) => {
                self.base(of)?;
                let mut at = at.iter();
                for Bounds { lower, upper } in bounds {
                    self.push("[");
                    if *lower && let Some(e) = at.next() {
                        self.expr(e, false)?;
                    }
                    self.push(":");
                    if *upper && let Some(e) = at.next() {
                        self.expr(e, false)?;
                    }
                    self.push("]");
                }
            }
            (ArrayForm::Any { op, all }, [value, array]) => self.grouped(|p| {
                p.part(value, true, of, true)?;
                p.push(&format!(
                    " {} {} (",
                    operator(*op),
                    if *all { "ALL" } else { "ANY" }
                ));
                p.part(array, true, of, false)?;
                // A bare query there would be one whose rows are compared.
                if p.is_scalar(array)? {
                    p.push(&format!("::{}", type_name_with_typmod(array.ty())));
                }
                p.push(")");
                Ok(())
            })?,
            (ArrayForm::Variadic(oid), [before @ .., last]) => {
                self.push(function(*oid));
                self.push("(");
                self.list(before)?;
                self.push(if before.is_empty() {
                    "VARIADIC "
                } else {
                    ", VARIADIC "
                });
                self.expr(last, true)?;
                self.push(")");
            }
            _ => {
                return Err(crate::error::SqlError::internal(
                    "not an expression of the catalog",
                ));
            }
        }
        Ok(())
    }
}
