//! The functions of pgvector's `vector.c`, under OIDs of pscale's own (OQ-82).

use std::cell::Cell;

use super::kernel::{Arg, Bool, Float8, Int4, Out, Reader, Strings, Text, fixed};
use super::{Entry, Run, table};
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::numeric;
use crate::scalar::vector::{Last, Vector as Value, check_dims, check_element, check_expected};
use crate::types::array::{ArrayRef, end_plain};
use crate::types::packed::{self, le};
use crate::types::{Datum, TypeKind};

/// `vector` arguments and results.
pub(super) struct Vector;

impl Arg for Vector {
    const KIND: TypeKind = TypeKind::Vector;
    type Ref<'a> = Value<'a>;
    type Rows<'a> = Strings<'a>;
    fn rows(c: &Column) -> Strings<'_> {
        Text::rows(c)
    }
    #[inline]
    fn at<'a: 'a>(rows: Strings<'a>, i: usize) -> Value<'a> {
        Value::of(Text::at(rows, i))
    }
    fn of(d: &Datum) -> Value<'_> {
        Value::of(Text::of(d))
    }
}

/// Arrays of the kinds of numbers that a vector is made of.
macro_rules! array_kind {
    ($name:ident, $element:ident) => {
        #[doc = concat!("Arrays of `", stringify!($element), "`.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$element.array().expect("a kind that has arrays");
            type Ref<'a> = ArrayRef<'a>;
            type Rows<'a> = Strings<'a>;
            fn rows(c: &Column) -> Strings<'_> {
                Text::rows(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: Strings<'a>, i: usize) -> ArrayRef<'a> {
                ArrayRef::of(Text::at(rows, i))
            }
            fn of(d: &Datum) -> ArrayRef<'_> {
                ArrayRef::of(Text::of(d))
            }
        }
    };
}

array_kind!(Int4s, Int4);
array_kind!(Float4s, Float4);
array_kind!(Float8s, Float8);
array_kind!(Nums, Numeric);

table! {
    9010 "vector" (a: Vector, typmod: Int4, _explicit: Bool) -> Vector |out| = { check_expected(typmod, a.dims())?; put(a, out) };
    9011 "array_to_vector" (a: Int4s, typmod: Int4, _explicit: Bool) -> Vector |out| = from_array(a, typmod, out, |b| Ok(i32::from_le_bytes(le(b)) as f32));
    9012 "array_to_vector" (a: Float4s, typmod: Int4, _explicit: Bool) -> Vector |out| = from_array(a, typmod, out, |b| Ok(f32::from_le_bytes(le(b))));
    9013 "array_to_vector" (a: Float8s, typmod: Int4, _explicit: Bool) -> Vector |out| = from_array(a, typmod, out, |b| Ok(f64::from_le_bytes(le(b)) as f32));
    9014 "array_to_vector" (a: Nums, typmod: Int4, _explicit: Bool) -> Vector |out| = from_array(a, typmod, out, |b| numeric::to_f32(packed::numeric(b)));
    9015 "vector_to_float4" (a: Vector, _typmod: Int4, _explicit: Bool) -> Float4s |out| = to_array(a, out);
    9016 "l2_distance" (a: Vector, b: Vector) -> Float8 = a.l2(b);
    9017 "inner_product" (a: Vector, b: Vector) -> Float8 = a.inner(b);
    9019 "l1_distance" (a: Vector, b: Vector) -> Float8 = a.l1(b);
    9020 "vector_dims" (a: Vector) -> Int4 = Ok(a.dims() as i32);
    9021 "vector_norm" (a: Vector) -> Float8 = Ok(a.norm());
    9022 "l2_normalize" (a: Vector) -> Vector |out| = a.normalize(room(a, out)?);
    9023 "subvector" (a: Vector, start: Int4, count: Int4) -> Vector |out| = put(a.part(start, count)?, out);
    9024 "vector_add" (a: Vector, b: Vector) -> Vector |out| = a.add(b, room(a, out)?);
    9025 "vector_sub" (a: Vector, b: Vector) -> Vector |out| = a.sub(b, room(a, out)?);
    9026 "vector_mul" (a: Vector, b: Vector) -> Vector |out| = a.mul(b, room(a, out)?);
    9027 "vector_concat" (a: Vector, b: Vector) -> Vector |out| = a.concat(b, out.spare(4 * (a.dims() + b.dims()))?);
    9028 "vector_lt" (a: Vector, b: Vector) -> Bool = Ok((a < b).into());
    9029 "vector_le" (a: Vector, b: Vector) -> Bool = Ok((a <= b).into());
    9030 "vector_eq" (a: Vector, b: Vector) -> Bool = Ok((a == b).into());
    9031 "vector_ne" (a: Vector, b: Vector) -> Bool = Ok((a != b).into());
    9032 "vector_ge" (a: Vector, b: Vector) -> Bool = Ok((a >= b).into());
    9033 "vector_gt" (a: Vector, b: Vector) -> Bool = Ok((a > b).into());
    9034 "vector_cmp" (a: Vector, b: Vector) -> Int4 = Ok(a.cmp(&b) as i32);
    9035 "vector_l2_squared_distance" (a: Vector, b: Vector) -> Float8 = a.l2_squared(b);
    9036 "vector_negative_inner_product" (a: Vector, b: Vector) -> Float8 = a.inner(b).map(|v| -v);
    9037 "vector_spherical_distance" (a: Vector, b: Vector) -> Float8 = a.spherical(b);
}

/// By hand, to have what is known of a search's vector once for all rows.
pub(super) static COSINE: &[Entry] = &[Entry {
    oid: 9018,
    name: "cosine_distance",
    args: &[TypeKind::Vector, TypeKind::Vector],
    ret: TypeKind::Float8,
    stable: false,
    run: Run::Strict(
        |args, n, sel, _| {
            let (a, b) = (
                Reader::<Vector>::new(&args[0]),
                Reader::<Vector>::new(&args[1]),
            );
            let last = Cell::new(Last::None);
            fixed::<Float8>(args, n, sel, |i| Value::cosines(&last, a.get(i), b.get(i)))
        },
        |args, _| {
            Vector::of(&args[0])
                .cosine(Vector::of(&args[1]))
                .map(Datum::Float8)
        },
    ),
}];

/// The buffer, with room for a value as long as `a`.
#[inline]
fn room<'o>(a: Value<'_>, out: &'o mut Out<'_>) -> Result<&'o mut Vec<u8>> {
    out.spare(4 * a.dims())
}

fn put(a: Value<'_>, out: &mut Out<'_>) -> Result<()> {
    out.put(a.bytes())
}

/// `array_to_vector`: `f` reads an element.
fn from_array(
    a: ArrayRef<'_>,
    typmod: i32,
    out: &mut Out<'_>,
    f: impl Fn(&[u8]) -> Result<f32>,
) -> Result<()> {
    if a.ndim() > 1 {
        let message = "array must be 1-D";
        return Err(ExecError::new(SqlState::DataException, message));
    }
    if (0..a.len()).any(|i| a.is_null(i)) {
        let message = "array must not contain nulls";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    }
    check_dims(a.len())?;
    check_expected(typmod, a.len())?;
    let to = out.spare(4 * a.len())?;
    let from = to.len();
    for i in 0..a.len() {
        to.extend_from_slice(&f(a.raw(i))?.to_le_bytes());
    }
    // Which one is looked for only once all were read, as in pgvector.
    Value::of(&to[from..])
        .elements()
        .try_for_each(check_element)
}

/// `vector_to_float4`.
fn to_array(a: Value<'_>, out: &mut Out<'_>) -> Result<()> {
    let to = out.spare(4 * a.dims() + 16)?;
    to.extend_from_slice(a.bytes());
    end_plain(TypeKind::Float4, a.dims(), to);
    Ok(())
}

/// The function that casts between an array and a vector.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from.element(), from, to, to.element()) {
        (Some(TypeKind::Int4), _, TypeKind::Vector, _) => Some(9011),
        (Some(TypeKind::Float4), _, TypeKind::Vector, _) => Some(9012),
        (Some(TypeKind::Float8), _, TypeKind::Vector, _) => Some(9013),
        (Some(TypeKind::Numeric), _, TypeKind::Vector, _) => Some(9014),
        (_, TypeKind::Vector, _, Some(TypeKind::Float4)) => Some(9015),
        _ => None,
    }
}

/// The function that says whether a value has its type's dimensions.
pub(super) fn length(kind: TypeKind) -> Option<u32> {
    (kind == TypeKind::Vector).then_some(9010)
}
