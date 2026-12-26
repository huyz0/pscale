//! Arrays as `array_send` writes them and `array_recv` reads them.

use pscale_exec::scalar::array::Printer;
use pscale_exec::scalar::bits::Bits;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::net::Net;
use pscale_exec::scalar::search;
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::array::{self, ArrayRef, Dim, MAX_DIMS};
use pscale_exec::types::record::RecordRef;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::types::type_name;

use crate::bits;
use crate::error::{Result, fail};
use crate::nets;
use crate::params::{Of, binary};
use crate::rows::{JSONB_VERSION, JSONPATH_VERSION, numeric_send};
use crate::vectors;

/// `getTypeBinaryOutputInfo` for `aclitem`, which has none.
#[cold]
pub(crate) fn no_output<T>() -> Result<T> {
    let e = "no binary output function available for type aclitem";
    fail(b"42883", e)
}

/// `array_send` of an array whose elements are declared `element`; `printer` writes those that
/// are sent as a text far longer than they are.
pub(crate) fn send(
    a: ArrayRef<'_>,
    element: TypeKind,
    printer: &mut Printer<'_>,
    out: &mut Vec<u8>,
) -> Result<()> {
    if element == TypeKind::AclItem {
        return no_output();
    }
    let mut int = |v: i32| out.extend_from_slice(&v.to_be_bytes());
    int(a.ndim() as i32);
    int(i32::from(a.has_nulls()));
    int(element.oid() as i32);
    for d in a.dims() {
        int(d.len);
        int(d.lower);
    }
    for i in 0..a.len() {
        let at = out.len();
        out.extend_from_slice(&(-1i32).to_be_bytes());
        if a.is_null(i) {
            continue;
        }
        if let Some(b) = a.item(i) {
            item_send(element, b, || a.datum(i), printer, out)?;
        }
        let len = (out.len() - at - 4) as i32;
        out[at..at + 4].copy_from_slice(&len.to_be_bytes());
    }
    Ok(())
}

/// `record_send`.
pub(crate) fn send_record(
    r: &RecordRef<'_>,
    printer: &mut Printer<'_>,
    out: &mut Vec<u8>,
) -> Result<()> {
    out.extend_from_slice(&(r.len() as i32).to_be_bytes());
    for (i, (kind, b)) in r.items().enumerate() {
        out.extend_from_slice(&kind.oid().to_be_bytes());
        let at = out.len();
        out.extend_from_slice(&(-1i32).to_be_bytes());
        let Some(b) = b else { continue };
        match kind.element().and_then(|of| Some((of, ArrayRef::new(b)?))) {
            Some((of, array)) => send(array, of, printer, out)?,
            None if kind == TypeKind::AclItem => return no_output(),
            None => item_send(kind, b, || r.datum(i), printer, out)?,
        }
        let len = (out.len() - at - 4) as i32;
        out[at..at + 4].copy_from_slice(&len.to_be_bytes());
    }
    Ok(())
}

/// A value of `kind` that is no array, `b` as an array or a record holds it, which is `value`.
fn item_send(
    kind: TypeKind,
    b: &[u8],
    value: impl Fn() -> Datum,
    printer: &mut Printer<'_>,
    out: &mut Vec<u8>,
) -> Result<()> {
    match kind {
        TypeKind::Jsonb | TypeKind::JsonPath => {
            let end = &mut Vec::new();
            let version = match kind {
                TypeKind::Jsonb => JSONB_VERSION,
                _ => JSONPATH_VERSION,
            };
            printer.documents(kind, [b].into_iter(), &[version], (end, out))?;
        }
        TypeKind::Record => send_record(&RecordRef::of(b), printer, out)?,
        TypeKind::Bytea | TypeKind::Json => out.extend_from_slice(b),
        _ if kind.is_string() => out.extend_from_slice(b),
        _ if let Some(of) = kind.vector_element() => {
            if let Some(vector) = ArrayRef::new(b) {
                send(vector, of, printer, out)?;
            }
        }
        _ => element_send(&value(), out),
    }
    Ok(())
}

/// A value of a type that is not a string.
fn element_send(d: &Datum, out: &mut Vec<u8>) {
    match d {
        Datum::Bool(v) => out.push(u8::from(*v)),
        Datum::Int2(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Int4(v) | Datum::Date(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Int8(v) | Datum::Time(v) | Datum::Timestamp(v) | Datum::TimestampTz(v) => {
            out.extend_from_slice(&v.to_be_bytes());
        }
        Datum::Oid(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Float4(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Float8(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Uuid(v) => out.extend_from_slice(v),
        Datum::TimeTz(v) => {
            out.extend_from_slice(&v.micros.to_be_bytes());
            out.extend_from_slice(&v.zone.to_be_bytes());
        }
        Datum::Interval(v) => {
            out.extend_from_slice(&v.micros.to_be_bytes());
            out.extend_from_slice(&v.days.to_be_bytes());
            out.extend_from_slice(&v.months.to_be_bytes());
        }
        Datum::Numeric(v) => numeric_send(*v, out),
        Datum::Word(kind, v) => nets::send_word(*v, *kind, out),
        Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b) => bits::send(Bits::of(b), out),
        Datum::Packed(TypeKind::Vector, b) => vectors::send(Vector::of(b), out),
        Datum::Packed(kind, b) if search::is(*kind) => search::send(*kind, b, out),
        Datum::Packed(kind, b) => {
            if let Some(net) = Net::unpack(b) {
                nets::send(net, *kind, out);
            }
        }
        _ => {}
    }
}

/// `pq_getmsgint` of four bytes.
fn int(v: &mut &[u8]) -> Result<i32> {
    let Some((b, rest)) = v.split_first_chunk::<4>() else {
        return fail(b"08P01", "insufficient data left in message");
    };
    *v = rest;
    Ok(i32::from_be_bytes(*b))
}

/// `array_recv` of an array of `element`, which is all of `v`.
pub(crate) fn recv(mut v: &[u8], element: TypeKind, of: Of, env: &Env<'_>) -> Result<Datum> {
    let v = &mut v;
    let ndim = int(v)?;
    let Ok(n) = usize::try_from(ndim) else {
        return fail(b"22P03", format!("invalid number of dimensions: {ndim}"));
    };
    if n > MAX_DIMS {
        let most = format!("exceeds the maximum allowed ({MAX_DIMS})");
        let message = format!("number of array dimensions ({n}) {most}");
        return fail(b"54000", message);
    }
    if !matches!(int(v)?, 0 | 1) {
        return fail(b"22P03", "invalid array flags");
    }
    let (given, want) = (int(v)? as u32, element.oid());
    if given != want {
        let message = format!(
            "binary data has array element type {given} ({}) instead of expected {want} ({})",
            type_name(given),
            type_name(want)
        );
        return fail(b"42804", message);
    }
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    for d in &mut dims[..n] {
        *d = Dim {
            len: int(v)?,
            lower: int(v)?,
        };
    }
    // As many elements as it says take four bytes each at least, so none are made for more.
    let bytes = array::build(element, &dims[..n], |i| -> Result<Datum> {
        let len = int(v)?;
        if len == -1 {
            return Ok(Datum::Null);
        }
        let split = usize::try_from(len)
            .ok()
            .and_then(|l| v.split_at_checked(l));
        let Some((item, rest)) = split else {
            return fail(b"22P03", "insufficient data left in message");
        };
        *v = rest;
        binary(item, element, Of::Element(i + 1), env)
    })?;
    match v.is_empty() {
        true => Ok(Datum::Array(bytes)),
        false => of.too_long(),
    }
}
