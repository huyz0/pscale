//! A statement's literals as parameters of its plan, so that statements that differ only in them
//! share one.

use std::collections::BTreeMap;

use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Datum, SqlType as XType};

use super::generic::for_each_rel_expr;
use super::interval::{interval_literal, read_interval};
use super::lower::{from_exec, literal, ty};
use crate::error::{SqlResult, char_position};
use crate::ir::{CastKind, Expr, Value};
use crate::types::{INTERVAL, Oid, SqlType, UNKNOWN};

/// A literal the plan reads as a parameter: where it starts in the text, the value it had when
/// planned, and the type the statement gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Its byte offset in the statement's text.
    pub loc: u32,
    /// The value in the text the plan was built from.
    pub value: Value,
    /// The type it converts to.
    pub ty: SqlType,
}

impl Slot {
    /// `value`, read as this slot's literal, converted to the slot's type under `env`'s settings,
    /// as Postgres converts a literal: `22P02` and its kin when the text does not convert.
    pub fn datum(&self, value: &Value, env: &Env<'_>) -> SqlResult<Datum> {
        let xt = ty(self.ty)?;
        match (value, xt) {
            (Value::Int(i), t) if t == XType::INT4 => {
                if let Ok(v) = i32::try_from(*i) {
                    return Ok(Datum::Int4(v));
                }
            }
            (Value::Int(i), t) if t == XType::INT8 => return Ok(Datum::Int8(*i)),
            (Value::Str(s), t) if t == XType::TEXT => return Ok(Datum::Text(s.as_str().into())),
            _ => {}
        }
        let read = if self.ty.oid == INTERVAL && self.ty.typmod >= 0 {
            read_interval(literal(value, SqlType::new(UNKNOWN))?, self.ty)?
        } else {
            literal(value, self.ty)?
        };
        eval_row(&read, &[], env).map_err(from_exec)
    }

    /// [`datum`](Self::datum) of the literal at `start` in `text`: where Postgres reads a string
    /// as its type, and only there, an error tells the string's position.
    pub(crate) fn read(
        &self,
        value: &Value,
        env: &Env<'_>,
        text: &str,
        start: u32,
    ) -> SqlResult<Datum> {
        self.datum(value, env).map_err(|mut e| {
            if matches!(value, Value::Str(_)) {
                e.position = char_position(text, i32::try_from(start).unwrap_or(-1));
            }
            e
        })
    }
}

/// The literals of `e`, each with the type it is read as, leaving parameters in their place.
pub(crate) fn literals(e: &mut Expr) -> Vec<Slot> {
    let mut slots = Vec::new();
    slot_to_param(e, 0, &mut slots, &mut BTreeMap::new());
    slots
}

/// Makes each slotted literal of `e` a parameter past `first`, one for each place and type.
pub(super) fn slot_to_param(
    e: &mut Expr,
    first: u32,
    slots: &mut Vec<Slot>,
    by_loc: &mut BTreeMap<(u32, Oid, i32), u32>,
) {
    // `coerce_type`: a string whose type is still unknown is read by its new type's input, as
    // part of the literal.
    let (literal, ty) = match &*e {
        e if let Some(text) = interval_literal(e) => (text, e.ty()),
        Expr::Cast {
            arg,
            ty,
            kind: CastKind::Io,
            ..
        } if arg.ty().oid == UNKNOWN => (&**arg, *ty),
        e => (e, e.ty()),
    };
    if let Expr::Const {
        value,
        slot: Some(loc),
        ..
    } = literal
        && !matches!(value, Value::Null)
    {
        let n = *by_loc.entry((*loc, ty.oid, ty.typmod)).or_insert_with(|| {
            slots.push(Slot {
                loc: *loc,
                value: value.clone(),
                ty,
            });
            first + u32::try_from(slots.len()).unwrap_or(u32::MAX)
        });
        *e = Expr::Param { n, ty };
        return;
    }
    for c in e.children_mut() {
        slot_to_param(c, first, slots, by_loc);
    }
    if let Expr::Subquery { rel, .. } = e {
        for_each_rel_expr(rel, &mut |x| slot_to_param(x, first, slots, by_loc));
    }
}

#[cfg(test)]
#[path = "slot_tests.rs"]
mod slot_tests;
