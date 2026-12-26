//! Those whose results may be far longer than what they are made of: counted in the query's budget while
//! they are written.

use super::utf8;
use crate::batch::{Column, Sel};
use crate::error::Result;
use crate::eval::Val;
use crate::func::kernel::write_rows;
use crate::scalar::array::{Input, Printer};
use crate::scalar::bits::Bits;
use crate::scalar::eval::Env;
use crate::scalar::json;
use crate::scalar::jsonpath::{self, Path};
use crate::scalar::search;
use crate::scalar::vector::{self, Vector};
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Builder, JsonbRef};
use crate::types::record::RecordRef;
use crate::types::{SqlType, TypeKind};

/// Array literals read as the type `to`; `None` if it gives its elements a
/// length, which are read first and cut then.
pub(super) fn arrays_in(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    let Some(element) = to.element().filter(|e| !e.has_length()) else {
        return Ok(None);
    };
    let mut input = Input::new(element, env);
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let literal = c.values.bytes(i);
        input.read(literal, out.spare(literal.len())?)
    })?;
    Ok(Some(out.column(to, offsets, c.validity.clone())))
}

/// Arrays or records written as `text`.
pub(super) fn arrays_out(
    c: &Column,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (mut text, mut printer) = (String::new(), Printer::new(env.budget));
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        text.clear();
        let b = c.values.bytes(i);
        match c.ty.kind {
            TypeKind::Record => printer.record(&RecordRef::of(b), env.style, &mut text)?,
            _ => printer.print(&ArrayRef::of(b), env.style, &mut text)?,
        }
        out.put(text.as_bytes())
    })?;
    Ok(out.column(SqlType::TEXT, offsets, c.validity.clone()))
}

/// Texts read as `json`, `jsonb` or `jsonpath`.
pub(super) fn json_in(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (mut builder, mut path) = (Builder::new(env.budget), Path::default());
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let text = c.values.bytes(i);
        match to.kind {
            TypeKind::Json => json::check(text)?,
            TypeKind::JsonPath => return path.accept(text, out),
            _ => {
                json::to_jsonb(text, &mut builder)?;
                return builder.finish(out);
            }
        }
        out.put(text)
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// `json`, `jsonb` or `jsonpath` written as `to`.
pub(super) fn json_out(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let mut path = Path::default();
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        let b = c.values.bytes(i);
        match c.ty.kind {
            _ if !c.is_valid(i) => Ok(()),
            TypeKind::Json => out.put(b),
            TypeKind::JsonPath => jsonpath::print(b, &mut path, out),
            _ => json::print(JsonbRef::of(b), false, out),
        }
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// A column of bit strings as text, which is eight times as long as they are.
pub(super) fn bits_out(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if c.is_valid(i) {
            let v = Bits::of(c.values.bytes(i));
            let out = out.spare(v.len())?;
            v.digits(|part| out.extend_from_slice(part));
        }
        Ok(())
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// Vectors read from text, each number of which is two bytes of it at least.
pub(super) fn vectors_in(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let text = c.values.bytes(i);
        vector::read(
            &utf8(text),
            out.spare(2 * text.len().min(2 * vector::MOST))?,
        )
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// A column of vectors as text, some four times as long as they are.
pub(super) fn vectors_out(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| match c.is_valid(i) {
        true => Vector::of(c.values.bytes(i)).texts(|text| out.put(text)),
        false => Ok(()),
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// Texts read as `tsvector` or `tsquery`.
pub(super) fn search_in(
    c: &Column,
    kind: TypeKind,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let text = c.values.bytes(i);
        let _beside = out.beside(search::READING * text.len())?;
        search::read(kind, &utf8(text), out.buffer())
    })?;
    Ok(out.column(SqlType::of(kind), offsets, c.validity.clone()))
}

/// A column of either as text.
pub(super) fn search_out(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if c.is_valid(i) {
            let b = c.values.bytes(i);
            search::print(c.ty.kind, b, out.spare(search::TEXT * b.len())?);
        }
        Ok(())
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}
