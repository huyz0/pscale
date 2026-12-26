//! Functions that take values of any type, and see the nulls among them.

use std::borrow::Cow;

use super::kernel::{Out, one, write_rows};
use crate::batch::{Column, Sel, Values};
use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::eval::Val;
use crate::scalar::array::Printer;
use crate::scalar::bytes::ByteaOutput;
use crate::scalar::eval::Env;
use crate::scalar::json::jsonb_out;
use crate::scalar::jsonpath::jsonpath_out;
use crate::scalar::search;
use crate::scalar::text::push_int;
use crate::scalar::{Style, ops, record};
use crate::types::array::ArrayRef;
use crate::types::record::RecordRef;
use crate::types::{Datum, SqlType, TypeKind};

/// One argument of a function that takes any type; its strings are
/// borrowed.
pub(super) enum Cell<'a> {
    Null,
    /// `text` or `varchar`.
    Text(&'a [u8]),
    /// `char(n)`, with its padding.
    Bpchar(&'a [u8]),
    Other(Datum),
}

impl<'a> Cell<'a> {
    fn of(d: &'a Datum) -> Cell<'a> {
        match d {
            Datum::Null => Cell::Null,
            Datum::Text(s) => Cell::Text(s.as_bytes()),
            Datum::Bpchar(s) => Cell::Bpchar(s.as_bytes()),
            d => Cell::Other(d.clone()),
        }
    }

    fn at(v: &'a Val<'_>, i: usize) -> Cell<'a> {
        let c = match v {
            Val::Col(c) if c.is_valid(i) => c,
            Val::Col(_) => return Cell::Null,
            Val::Const(d, _) => return Cell::of(d),
        };
        match c.ty.kind {
            TypeKind::Text | TypeKind::Varchar | TypeKind::Name => Cell::Text(c.values.bytes(i)),
            TypeKind::Bpchar => Cell::Bpchar(c.values.bytes(i)),
            _ => Cell::Other(c.datum(i)),
        }
    }

    pub(super) fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }
}

/// The longest an `int8` prints as.
const INT_LEN: usize = 20;

impl Out<'_> {
    /// Appends the text a value prints as; nothing for null.
    #[inline]
    pub(super) fn print(&mut self, v: &Cell<'_>, style: &Style) -> Result<()> {
        match v {
            Cell::Other(Datum::Int4(n)) => push_int(self.spare(INT_LEN)?, (*n).into()),
            Cell::Other(Datum::Int8(n)) => push_int(self.spare(INT_LEN)?, *n),
            _ => return self.with_text(v, style, |out, s| out.put(s)),
        }
        Ok(())
    }

    /// Has `f` append what it makes of the text a value prints as, which is
    /// empty for null.
    pub(super) fn with_text(
        &mut self,
        v: &Cell<'_>,
        style: &Style,
        f: impl FnOnce(&mut Self, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let d = match v {
            Cell::Null => return f(self, b""),
            Cell::Text(s) | Cell::Bpchar(s) => return f(self, s),
            Cell::Other(d) => d,
        };
        if let Datum::Array(b) = d {
            let (mut text, mut printer) = (String::new(), Printer::new(self.room.budget()));
            printer.print(&ArrayRef::of(b), style, &mut text)?;
            return f(self, text.as_bytes());
        }
        if let Datum::Packed(TypeKind::Record, b) = d {
            let mut text = String::new();
            record::print(&RecordRef::of(b), style, self.room.budget(), &mut text)?;
            return f(self, text.as_bytes());
        }
        if let Datum::Jsonb(b) = d {
            let mut text = String::new();
            jsonb_out(b, self.room.budget(), &mut text)?;
            return f(self, text.as_bytes());
        }
        if let Datum::JsonPath(p) = d {
            let mut text = String::new();
            jsonpath_out(p.as_bytes(), self.room.budget(), &mut text)?;
            return f(self, text.as_bytes());
        }
        // Only a `bytea`, a bit string, a vector and a search print as something long; it is there
        // twice, for as long as this takes.
        let each = match (d, style.bytea) {
            (Datum::Packed(TypeKind::Bit | TypeKind::Varbit, _), _) => 8,
            // At most, and a comma each.
            (Datum::Packed(TypeKind::Vector, _), _) => 4,
            (Datum::Packed(k, _), _) if search::is(*k) => search::TEXT,
            (_, ByteaOutput::Hex) => 2,
            (_, ByteaOutput::Escape) => 4,
        };
        let long = each * d.bytes().map_or(0, <[u8]>::len);
        self.reserve(long)?;
        let _scratch = self.beside(long)?;
        self.scratch.clear();
        ops::output(d, style, &mut self.scratch);
        let text = std::mem::take(&mut self.scratch);
        let done = f(self, text.as_bytes());
        if long == 0 {
            self.scratch = text;
        }
        done
    }
}

/// A function of values of any type that writes a text, or says that the
/// result is null.
pub(super) type AnyText = fn(&[Cell<'_>], &Style, &mut Out<'_>) -> Result<bool>;

/// One row of a function of any types.
pub(super) fn any_row(f: AnyText, args: &[Datum], env: &Env<'_>) -> Result<Datum> {
    let cells: Vec<Cell<'_>> = args.iter().map(Cell::of).collect();
    let mut some = false;
    let text = one(TypeKind::Text, env.budget, |out| {
        some = f(&cells, env.style, out)?;
        Ok(())
    })?;
    Ok(if some { text } else { Datum::Null })
}

/// A function of any types over a batch.
pub(super) fn any_batch(
    f: AnyText,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let mut nulls = Vec::new();
    let mut cells = Vec::with_capacity(args.len());
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        cells.clear();
        cells.extend(args.iter().map(|a| Cell::at(a, i)));
        if !f(&cells, env.style, out)? {
            nulls.push(i);
        }
        Ok(())
    })?;
    let validity = (!nulls.is_empty()).then(|| {
        let mut v = Bitmap::all_set(n);
        nulls.iter().for_each(|&i| v.set(i, false));
        v
    });
    Ok(out.column(SqlType::TEXT, offsets, validity))
}

/// How many of the arguments are null, or are not.
pub(super) fn count(nulls: bool, args: &[Val<'_>], n: usize, sel: Sel<'_>) -> Result<Val<'static>> {
    let mut out = vec![0i32; n];
    for a in args {
        match a {
            Val::Const(d, _) if d.is_null() != nulls => {}
            Val::Col(c) if c.validity.is_none() && nulls => {}
            Val::Col(c) if c.validity.is_some() => {
                sel.for_each(|i| out[i] += i32::from(c.is_valid(i) != nulls));
            }
            _ => out.iter_mut().for_each(|o| *o += 1),
        }
    }
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::INT4,
        values: Values::I32(out),
        validity: None,
        charge: None,
    })))
}
