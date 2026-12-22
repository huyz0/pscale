//! Functions of `json` and `jsonb`.

use super::kernel::{Bool, Float4, Float8, Int2, Int4, Int8, Json, Jsonb, Num, Text};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::json::{self, get};
use crate::scalar::{numeric, ops, text};
use crate::types::TypeKind;
use crate::types::jsonb::{self, Item, JsonbRef, Number, Shape, Tag};

table! {
    3556 "bool" (j: Jsonb) -> Bool = boolean(j).map(u8::from);
    3449 "numeric" (j: Jsonb) -> Num = number(j, "numeric").and_then(Number::numeric);
    3450 "int2" (j: Jsonb) -> Int2 = integer(j, TypeKind::Int2).map(|v| v as i16);
    3451 "int4" (j: Jsonb) -> Int4 = integer(j, TypeKind::Int4).map(|v| v as i32);
    3452 "int8" (j: Jsonb) -> Int8 = integer(j, TypeKind::Int8);
    3453 "float4" (j: Jsonb) -> Float4 = match number(j, "real") {
        Ok(Number::Small(n)) if n.scale < 30 => numeric::to_f32(n),
        Ok(n) => text::parse_float4(&printed(n)),
        Err(e) => Err(e),
    };
    3947 "json_object_field" (j: Json, key: Text) -> Json |out| or null = {
        get::json(j, &get::Step::Key(key), out)
    };
    3948 "json_object_field_text" (j: Json, key: Text) -> Text |out| or null = {
        get::json_text(j, &get::Step::Key(key), out)
    };
    3949 "json_array_element" (j: Json, at: Int4) -> Json |out| or null = {
        get::json(j, &get::Step::Element(at), out)
    };
    3950 "json_array_element_text" (j: Json, at: Int4) -> Text |out| or null = {
        get::json_text(j, &get::Step::Element(at), out)
    };
    3478 "jsonb_object_field" (j: Jsonb, key: Text) -> Jsonb |out| or null = {
        get::give(JsonbRef::of(j).get(key), out)
    };
    3214 "jsonb_object_field_text" (j: Jsonb, key: Text) -> Text |out| or null = {
        get::give_text(JsonbRef::of(j).get(key), out)
    };
    3215 "jsonb_array_element" (j: Jsonb, at: Int4) -> Jsonb |out| or null = {
        get::give(JsonbRef::of(j).element(at), out)
    };
    3216 "jsonb_array_element_text" (j: Jsonb, at: Int4) -> Text |out| or null = {
        get::give_text(JsonbRef::of(j).element(at), out)
    };
    3956 "json_array_length" (j: Json) -> Int4 = get::json_length(j);
    3207 "jsonb_array_length" (j: Jsonb) -> Int4 = get::length(JsonbRef::of(j));
    3968 "json_typeof" (j: Json) -> Text |out| = out.put(get::json_type(j));
    3210 "jsonb_typeof" (j: Jsonb) -> Text |out| = out.put(type_of(&JsonbRef::of(j)).as_bytes());
    4047 "jsonb_exists" (j: Jsonb, key: Text) -> Bool = {
        Ok(u8::from(JsonbRef::of(j).has(key)))
    };
    3261 "json_strip_nulls" (j: Json) -> Json |out| = json::strip_nulls(j, out);
    3262 "jsonb_strip_nulls" (j: Jsonb) -> Jsonb |out| = jsonb::strip_nulls(j, out);
    3301 "jsonb_concat" (a: Jsonb, b: Jsonb) -> Jsonb |out| = jsonb::concat(a, b, out);
    3302 "jsonb_delete" (j: Jsonb, key: Text) -> Jsonb |out| = {
        jsonb::delete_keys(j, std::iter::once(key), out)
    };
    3303 "jsonb_delete" (j: Jsonb, at: Int4) -> Jsonb |out| = jsonb::delete_element(j, at, out);
    3306 "jsonb_pretty" (j: Jsonb) -> Text |out| = json::print(JsonbRef::of(j), true, out);
    4046 "jsonb_contains" (a: Jsonb, b: Jsonb) -> Bool = {
        Ok(u8::from(jsonb::contains(a, b)))
    };
    4050 "jsonb_contained" (a: Jsonb, b: Jsonb) -> Bool = {
        Ok(u8::from(jsonb::contains(b, a)))
    };
    2580 "float8" (j: Jsonb) -> Float8 = match number(j, "double precision") {
        // A smaller one may be none that a double holds.
        Ok(Number::Small(n)) if n.scale < 300 => Ok(numeric::to_f64(n)),
        Ok(n) => text::parse_float8(&printed(n)),
        Err(e) => Err(e),
    };
}

/// The function that casts a `jsonb` to a type of SQL's.
pub(super) fn cast(to: TypeKind) -> Option<u32> {
    Some(match to {
        TypeKind::Bool => 3556,
        TypeKind::Numeric => 3449,
        TypeKind::Int2 => 3450,
        TypeKind::Int4 => 3451,
        TypeKind::Int8 => 3452,
        TypeKind::Float4 => 3453,
        TypeKind::Float8 => 2580,
        _ => return None,
    })
}

/// `jsonb_typeof`.
fn type_of(of: &JsonbRef<'_>) -> &'static str {
    match of.scalar().map(|i| i.tag) {
        _ if of.shape() == Shape::Object => "object",
        None | Some(Tag::Container) => "array",
        Some(Tag::Null) => "null",
        Some(Tag::String) => "string",
        Some(Tag::True | Tag::False) => "boolean",
        Some(Tag::Int | Tag::Decimal | Tag::Big) => "number",
    }
}

/// `cannotCastJsonbValue`.
#[cold]
fn cannot_cast(of: &JsonbRef<'_>, to: &str) -> ExecError {
    let from = match type_of(of) {
        "number" => "numeric",
        other => other,
    };
    ExecError::new(
        SqlState::InvalidParameterValue,
        format!("cannot cast jsonb {from} to type {to}"),
    )
}

#[inline]
fn boolean(j: &[u8]) -> Result<bool> {
    let of = JsonbRef::of(j);
    match of.scalar().map(|i| i.tag) {
        Some(Tag::True) => Ok(true),
        Some(Tag::False) => Ok(false),
        _ => Err(cannot_cast(&of, "boolean")),
    }
}

#[inline]
fn number<'a>(j: &'a [u8], to: &str) -> Result<Number<'a>> {
    let of = JsonbRef::of(j);
    let number = of.scalar().and_then(Item::number);
    number.ok_or_else(|| cannot_cast(&of, to))
}

#[inline]
fn integer(j: &[u8], kind: TypeKind) -> Result<i64> {
    let name = match kind {
        TypeKind::Int2 => "smallint",
        TypeKind::Int4 => "integer",
        _ => "bigint",
    };
    let v = match number(j, name)? {
        Number::Small(n) if n.scale <= 38 => numeric::to_i64(n, name)?,
        // Of a longer number either too much stands before the point, or the
        // digits behind it only round.
        n => match n.decimal() {
            d if d.point > 20 => None,
            d if d.point < 0 => Some(0),
            d => numeric::to_i64(d.leading(), name)?,
        },
    };
    v.filter(|v| ops::int_fits(kind, *v))
        .ok_or_else(|| ops::int_out_of_range(kind))
}

/// A long number as text.
fn printed(n: Number<'_>) -> String {
    let mut text = Vec::with_capacity(n.printed());
    n.print(&mut text);
    String::from_utf8_lossy(&text).into_owned()
}
