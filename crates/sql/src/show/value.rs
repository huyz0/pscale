//! Constants and casts (`get_const_expr`, `get_coercion_expr`).

use pscale_exec::func::quote_ident;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::output;

use super::{Kind, Printer};
use crate::error::SqlResult;
use crate::ir::{CastKind, Expr, Form, Value};
use crate::plan::{Slot, interval_literal};
use crate::types::{
    BOOL, INT4, NUMERIC, REGCLASS, SqlType, UNKNOWN, element_type, type_name_with_typmod,
};

impl Printer<'_> {
    /// A cast; a literal that its type reads is one constant.
    pub(super) fn cast(
        &mut self,
        e: &Expr,
        (arg, ty, kind): (&Expr, SqlType, CastKind),
        form: &Form,
        implicit: bool,
    ) -> SqlResult<()> {
        if let Form::Keyword(word) = form {
            self.push(word);
            if ty.typmod >= 0 {
                self.push(&format!("({})", ty.typmod));
            }
            return Ok(());
        }
        if let Some(value) = literal(e) {
            return self.constant(value, ty, true, implicit);
        }
        if let Expr::Cast {
            form: Form::Plain, ..
        } = arg
            && let Some(value) = interval_literal(e).and_then(literal)
        {
            return self.constant(value, ty, true, implicit);
        }
        if let Form::Called(name) = form {
            self.push(&quote_ident(name));
            self.push("(");
            match arg {
                Expr::Const {
                    value: value @ Value::Numeric(_),
                    ..
                } => self.constant(value, SqlType::new(NUMERIC), true, false)?,
                _ => self.expr(arg, true)?,
            }
            self.push(")");
            return Ok(());
        }
        if matches!(form, Form::Plain) && !implicit {
            return self.part(arg, false, Kind::of(e), true);
        }
        // `get_coercion_expr`.
        match (literal(arg), kind) {
            (Some(value), CastKind::Typmod { .. }) if arg.ty() == SqlType::new(ty.oid) => {
                self.constant(value, arg.ty(), false, false)?;
            }
            _ => self.grouped(|p| match arg {
                // It is read as the float at once, and written as the number it was.
                Expr::Const {
                    value: value @ Value::Numeric(_),
                    ty: read,
                    ..
                } if read.oid != NUMERIC => p.constant(value, SqlType::new(NUMERIC), true, false),
                _ => p.part(arg, false, Kind::of(e), true),
            })?,
        }
        self.push("::");
        self.push(&type_name_with_typmod(ty));
        Ok(())
    }

    /// What the type `ty` prints of a literal.
    pub(super) fn text_of(&self, value: &Value, ty: SqlType) -> SqlResult<String> {
        if let (UNKNOWN, Value::Str(s)) = (ty.oid, value) {
            return Ok(s.clone());
        }
        let slot = Slot {
            loc: 0,
            value: value.clone(),
            ty,
        };
        let env = Env {
            style: self.style,
            ..Env::default()
        };
        let mut text = String::new();
        match (slot.datum(value, &env), value) {
            (Ok(v), _) => output(&v, self.style, &mut text),
            // One past what a `numeric` holds here, that is read as a float.
            (Err(_), Value::Numeric(n)) => text.push_str(n),
            (Err(e), _) => return Err(e),
        }
        Ok(text)
    }

    /// A constant that has its type behind it, whatever that is.
    pub(super) fn labelled(&mut self, value: &Value, ty: SqlType) -> SqlResult<()> {
        self.constant(value, ty, false, false)?;
        self.push("::");
        self.push(&type_name_with_typmod(ty));
        Ok(())
    }

    /// `get_const_expr`; without `label` never with its type.
    pub(super) fn constant(
        &mut self,
        value: &Value,
        ty: SqlType,
        label: bool,
        implicit: bool,
    ) -> SqlResult<()> {
        let suffix = |p: &mut Self| {
            p.push("::");
            p.push(&type_name_with_typmod(ty));
        };
        if *value == Value::Null {
            self.push("NULL");
            if label {
                suffix(self);
            }
            return Ok(());
        }
        // A number that is read as a float at once is a cast that the text did not ask for.
        if is_read_as_float(value, ty) {
            if implicit {
                self.grouped(|p| p.constant(value, SqlType::new(NUMERIC), true, false))?;
                suffix(self);
                return Ok(());
            }
            return self.constant(value, SqlType::new(NUMERIC), label, false);
        }
        let named = match value {
            Value::Str(s) if ty.oid == REGCLASS => self.relation_named(s),
            Value::Str(s) if element_type(ty.oid) == Some(REGCLASS) => self.relations_in(s),
            _ => None,
        };
        let mut text = match named {
            Some(name) => name,
            None => self.text_of(value, ty)?,
        };
        let digit = text.starts_with(|c: char| c.is_ascii_digit());
        let bare = match ty.oid {
            INT4 => digit,
            NUMERIC => digit && text.contains(['e', 'E', '.']),
            BOOL => {
                text = if text == "t" { "true" } else { "false" }.into();
                true
            }
            _ => false,
        };
        if bare {
            self.push(&text);
        } else {
            self.push(&format!("'{}'", text.replace('\'', "''")));
        }
        let needs = !(bare || ty.oid == UNKNOWN) || (ty.oid == NUMERIC && ty.typmod >= 0);
        if label && needs {
            suffix(self);
        }
        Ok(())
    }
}

/// Whether `value` is a number that is read as the float `ty` at once.
pub(super) fn is_read_as_float(value: &Value, ty: SqlType) -> bool {
    matches!(value, Value::Numeric(_)) && ty.oid != NUMERIC
}

/// The value of `e` if Postgres has it as one constant: a literal, or a string that a type reads.
pub(super) fn literal(e: &Expr) -> Option<&Value> {
    match e {
        Expr::Const { value, .. } => Some(value),
        Expr::Cast {
            arg,
            kind: CastKind::Io,
            ..
        } if arg.ty().oid == UNKNOWN => literal(arg),
        _ => None,
    }
}

/// Whether `e` is a literal of no type, made a `text` because it must have one here.
pub(super) fn untyped(e: &Expr) -> bool {
    matches!(e, Expr::Cast { arg, form: Form::Plain, .. } if arg.ty().oid == UNKNOWN)
}
