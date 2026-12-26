//! Values of any type as JSON: as text (`datum_to_json`), and as parts of a
//! `jsonb` (`datum_to_jsonb`). The values are packed, as arrays hold them.

use super::print::{print, print_part, print_string};
use super::to_jsonb;
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::memory::MemoryBudget;
use crate::scalar::Style;
use crate::scalar::array::item_text;
use crate::scalar::bytes::bytea_parts;
use crate::scalar::datetime::{DateOrder, DateOutput, DateStyle, format_date, format_timestamp};
use crate::scalar::text::push_int;
use crate::scalar::timestamptz::format_in_zone;
use crate::types::TypeKind;
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Builder, Item, JsonbRef, Shape};
use crate::types::packed::{le, width};
use crate::types::record::RecordRef;

/// Dates as XML Schema has them, whatever the session's style is.
const XSD: DateStyle = DateStyle {
    output: DateOutput::Xsd,
    order: DateOrder::Mdy,
};

/// Turns values into JSON.
pub(crate) struct Maker<'e, 't> {
    pub(crate) style: &'e Style,
    pub(crate) budget: Option<&'e MemoryBudget>,
    /// A value's text on its way.
    pub(crate) text: &'t mut String,
}

/// An `int2`, `int4` or `int8`.
#[inline]
fn whole(kind: TypeKind, b: &[u8]) -> Option<i64> {
    Some(match kind {
        TypeKind::Int4 => i32::from_le_bytes(le(b)).into(),
        TypeKind::Int8 => i64::from_le_bytes(le(b)),
        TypeKind::Int2 => i16::from_le_bytes(le(b)).into(),
        _ => return None,
    })
}

fn is_number(kind: TypeKind) -> bool {
    use TypeKind::{Float4, Float8, Int2, Int4, Int8, Numeric};
    matches!(kind, Int2 | Int4 | Int8 | Float4 | Float8 | Numeric)
}

impl Maker<'_, '_> {
    /// Leaves the value's text in `self.text`.
    fn print(&mut self, kind: TypeKind, b: &[u8]) -> Result<()> {
        self.text.clear();
        match kind {
            TypeKind::Date => format_date(i32::from_le_bytes(le(b)), XSD, self.text),
            TypeKind::Timestamp => format_timestamp(i64::from_le_bytes(le(b)), XSD, self.text),
            TypeKind::TimestampTz => {
                format_in_zone(i64::from_le_bytes(le(b)), XSD, &self.style.zone, self.text);
            }
            _ => item_text(kind, b, self.style, self.budget, self.text)?,
        }
        Ok(())
    }

    /// Appends a value as text; `None` is a null.
    #[inline]
    pub(crate) fn json(
        &mut self,
        kind: TypeKind,
        value: Option<&[u8]>,
        out: &mut Out<'_>,
    ) -> Result<()> {
        let Some(b) = value else {
            return out.put(b"null");
        };
        if kind.is_string() {
            return print_string(b, out);
        }
        if let Some(v) = whole(kind, b) {
            push_int(out.spare(20)?, v);
            return Ok(());
        }
        match kind {
            TypeKind::Bool => out.put(if b[0] != 0 { b"true" } else { b"false" }),
            TypeKind::Json => out.put(b),
            TypeKind::Jsonb => print(JsonbRef::of(b), false, out),
            TypeKind::Array(_) | TypeKind::Int2Vector | TypeKind::OidVector => {
                self.array(&ArrayRef::of(b), false, out)
            }
            TypeKind::Record => self.record(&RecordRef::of(b), false, out),
            TypeKind::Bytea => self.bytea(b, out),
            _ => {
                self.print(kind, b)?;
                let text = self.text.as_bytes();
                // `NaN` and the infinities are no numbers of JSON's.
                let digit = text.strip_prefix(b"-").unwrap_or(text).first();
                if is_number(kind) && digit.is_some_and(u8::is_ascii_digit) {
                    return out.put(text);
                }
                print_string(text, out)
            }
        }
    }

    /// Appends a value that is a key: a string, whatever it is.
    #[inline]
    pub(crate) fn json_key(&mut self, kind: TypeKind, b: &[u8], out: &mut Out<'_>) -> Result<()> {
        if kind.is_string() {
            return print_string(b, out);
        }
        if let Some(v) = whole(kind, b) {
            let to = out.spare(22)?;
            to.push(b'"');
            push_int(to, v);
            to.push(b'"');
            return Ok(());
        }
        if kind == TypeKind::Bytea {
            return self.bytea(b, out);
        }
        self.key_text(kind, b)?;
        print_string(self.text.as_bytes(), out)
    }

    /// A string that may be long, of which `text` has a part at a time.
    fn bytea(&mut self, b: &[u8], out: &mut Out<'_>) -> Result<()> {
        out.byte(b'"')?;
        let part = |t: &str| print_part(t.as_bytes(), out);
        bytea_parts(b, self.style.bytea, self.text, part)?;
        out.byte(b'"')
    }

    /// The same in a `jsonb`.
    fn bytea_jsonb(&mut self, b: &[u8], to: &mut Builder<'_, '_>) -> Result<()> {
        to.parts(|put| bytea_parts(b, self.style.bytea, self.text, put))
    }

    /// The text of a key that is no string.
    fn key_text(&mut self, kind: TypeKind, b: &[u8]) -> Result<()> {
        match kind {
            TypeKind::Json
            | TypeKind::Jsonb
            | TypeKind::Record
            | TypeKind::Array(_)
            | TypeKind::Int2Vector
            | TypeKind::OidVector => Err(ExecError::new(
                SqlState::InvalidParameterValue,
                "key value must be scalar, not array, composite, or json",
            )),
            TypeKind::Bool => {
                self.text.clear();
                self.text.push_str(if b[0] != 0 { "true" } else { "false" });
                Ok(())
            }
            _ => self.print(kind, b),
        }
    }

    /// `array_to_json`: an array in an array for each dimension, with `lines`
    /// a line for each item of the first.
    pub(crate) fn array(&mut self, a: &ArrayRef<'_>, lines: bool, out: &mut Out<'_>) -> Result<()> {
        if a.len() == 0 {
            return out.put(b"[]");
        }
        self.dimension(a, 0, &mut 0, lines, out)
    }

    /// `composite_to_json`: an object of the fields, each on a line of its own with `lines`.
    pub(crate) fn record(
        &mut self,
        r: &RecordRef<'_>,
        lines: bool,
        out: &mut Out<'_>,
    ) -> Result<()> {
        out.byte(b'{')?;
        for (i, (kind, value)) in r.items().enumerate() {
            if i > 0 {
                out.put(if lines { b",\n " } else { b"," })?;
            }
            print_string(r.name(i), out)?;
            out.byte(b':')?;
            self.json(kind, value, out)?;
        }
        out.byte(b'}')
    }

    /// The items of dimension `dim` from item `at` of the array on.
    fn dimension(
        &mut self,
        a: &ArrayRef<'_>,
        dim: usize,
        at: &mut usize,
        lines: bool,
        out: &mut Out<'_>,
    ) -> Result<()> {
        out.byte(b'[')?;
        for i in 0..a.dim(dim).map_or(0, |d| d.len) {
            if i > 0 {
                out.put(if lines { b",\n " } else { b"," })?;
            }
            if dim + 1 < a.ndim() {
                self.dimension(a, dim + 1, at, false, out)?;
                continue;
            }
            self.json(a.element(), a.item(*at), out)?;
            *at += 1;
        }
        out.byte(b']')
    }

    /// Notes a value as the next in `to`; `None` is a null.
    #[inline]
    pub(crate) fn jsonb<'a>(
        &mut self,
        kind: TypeKind,
        value: Option<&'a [u8]>,
        to: &mut Builder<'a, '_>,
    ) -> Result<()> {
        let Some(b) = value else {
            return to.item(Item::NULL);
        };
        match kind {
            _ if kind.is_string() => to.item(Item::string(b)),
            TypeKind::Json => to_jsonb(b, to),
            TypeKind::Jsonb => to.item(Item::whole(b)),
            TypeKind::Array(_) | TypeKind::Int2Vector | TypeKind::OidVector => {
                self.array_jsonb(&ArrayRef::of(b), to)
            }
            TypeKind::Record => {
                let r = RecordRef::of(b);
                to.begin(Shape::Object)?;
                for (i, (kind, value)) in r.items().enumerate() {
                    to.item(Item::string(r.name(i)))?;
                    self.jsonb(kind, value, to)?;
                }
                to.end();
                Ok(())
            }
            _ => self.jsonb_fixed(kind, b, to),
        }
    }

    /// The same of a value that is not kept: of a kind whose values are all
    /// as long, or one that is noted as its text.
    pub(crate) fn jsonb_fixed(
        &mut self,
        kind: TypeKind,
        b: &[u8],
        to: &mut Builder<'_, '_>,
    ) -> Result<()> {
        if let Some(v) = whole(kind, b) {
            return to.whole(v);
        }
        if kind == TypeKind::Bool {
            return to.item(Item::bool(b[0] != 0));
        }
        if kind == TypeKind::Bytea {
            return self.bytea_jsonb(b, to);
        }
        self.print(kind, b)?;
        let text = self.text.as_bytes();
        if is_number(kind) && !text.iter().any(|c| matches!(c, b'n' | b'N')) {
            return to.number(text);
        }
        to.copy(Item::string(text))
    }

    /// Notes a key.
    #[inline]
    pub(crate) fn jsonb_key<'a>(
        &mut self,
        kind: TypeKind,
        b: &'a [u8],
        to: &mut Builder<'a, '_>,
    ) -> Result<()> {
        if kind.is_string() {
            return to.item(Item::string(b));
        }
        self.jsonb_key_fixed(kind, b, to)
    }

    /// The same of a key that is not kept.
    pub(crate) fn jsonb_key_fixed(
        &mut self,
        kind: TypeKind,
        b: &[u8],
        to: &mut Builder<'_, '_>,
    ) -> Result<()> {
        if kind == TypeKind::Bytea {
            return self.bytea_jsonb(b, to);
        }
        self.key_text(kind, b)?;
        to.copy(Item::string(self.text.as_bytes()))
    }

    fn array_jsonb<'a>(&mut self, a: &ArrayRef<'a>, to: &mut Builder<'a, '_>) -> Result<()> {
        // How many items there are in each item of the dimensions.
        let len = |i| a.dim(i).map_or(1, |d| d.len.max(1) as usize);
        let dims = a.ndim().max(1);
        if a.len() == 0 {
            to.begin(Shape::Array)?;
            to.end();
            return Ok(());
        }
        for i in 0..a.len() {
            let mut each = 1;
            // The dimensions that begin and end with this item.
            let (mut begin, mut end) = (0, 0);
            for dim in (0..dims).rev() {
                each *= len(dim);
                begin += usize::from(i % each == 0);
                end += usize::from((i + 1) % each == 0);
            }
            for _ in 0..begin {
                to.begin(Shape::Array)?;
            }
            self.jsonb(a.element(), a.item(i), to)?;
            (0..end).for_each(|_| to.end());
        }
        Ok(())
    }
}

/// Whether a value of this kind can only be read where it is, and is noted
/// so: the others are noted as copies.
pub(crate) fn is_kept(kind: TypeKind) -> bool {
    width(kind).is_none() && kind != TypeKind::Bytea
}
