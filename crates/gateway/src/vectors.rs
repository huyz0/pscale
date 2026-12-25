//! The two forms on the wire of long values: pgvector's `vector`, and `tsvector` and `tsquery`.

use pscale_exec::scalar::array::Printer;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::search;
use pscale_exec::scalar::vector::{Vector, check_dims, check_element};
use pscale_exec::types::{Datum, TypeKind};
use pscale_wire::{PgError, Values};

use crate::error::{Result, fail};
use crate::params::Of;

/// `vector_send`: its dimensions and an unused number of two bytes each, and then its elements.
pub(crate) fn send(v: Vector<'_>, out: &mut Vec<u8>) {
    out.extend_from_slice(&(v.dims() as u16).to_be_bytes());
    out.extend_from_slice(&[0; 2]);
    out.extend(v.elements().flat_map(f32::to_be_bytes));
}

/// `vector_recv`: what [`send`] writes.
pub(crate) fn recv(v: &[u8], of: Of) -> Result<Datum> {
    let short = || fail(b"08P01", "insufficient data left in message");
    let Some((&[a, b, c, d], elements)) = v.split_first_chunk() else {
        return short();
    };
    let (dims, unused) = (i16::from_be_bytes([a, b]), i16::from_be_bytes([c, d]));
    let dims = usize::try_from(dims).unwrap_or(0);
    check_dims(dims)?;
    if unused != 0 {
        let message = format!("expected unused to be 0, not {unused}");
        return Err(PgError::error(*b"22000", message).into());
    }
    let mut bytes = Vec::with_capacity(dims.min(elements.len() / 4) * 4);
    for x in elements.as_chunks().0.iter().take(dims) {
        let x = f32::from_be_bytes(*x);
        check_element(x)?;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    if elements.len() < dims * 4 {
        return short();
    }
    if elements.len() > dims * 4 {
        return of.too_long();
    }
    Ok(Datum::Packed(TypeKind::Vector, bytes.into()))
}

/// `tsvectorrecv` and `tsqueryrecv`.
pub(crate) fn recv_search(v: &[u8], kind: TypeKind, of: Of, env: &Env<'_>) -> Result<Datum> {
    let _held = search::reading(env.budget, v.len())?;
    let mut bytes = Vec::new();
    match search::receive(kind, v, &mut bytes)? {
        0 => Ok(Datum::Packed(kind, bytes.into())),
        _ => of.too_long(),
    }
}

/// The most bytes that the text of an element takes, a comma among them: `-1.17549435e-38,`.
const TEXT: usize = 16;

/// The bytes of a column whose rows' offsets are `at`, of `rows` alone if there are some.
fn size(at: &[u32], rows: Option<&[u32]>) -> usize {
    match rows {
        Some(rows) => rows.iter().map(|&r| row(at, r as usize).len()).sum(),
        None => (at[at.len() - 1] - at[0]) as usize,
    }
}

/// The most bytes that the text of such a column of `vector` takes.
fn longest(at: &[u32], rows: Option<&[u32]>) -> usize {
    size(at, rows) / 4 * TEXT + 2 * rows.map_or(at.len(), <[u32]>::len)
}

fn row(at: &[u32], r: usize) -> std::ops::Range<usize> {
    at[r] as usize..at[r + 1] as usize
}

/// Whether [`column()`] writes values of this kind.
pub(crate) fn is(kind: TypeKind) -> bool {
    kind == TypeKind::Vector || search::is(kind)
}

/// A column of such values as text or in binary, of `rows` alone if there are some.
pub(crate) fn column<'a, 'b>(
    (kind, at, bytes): (TypeKind, &[u32], &[u8]),
    rows: Option<&[u32]>,
    shown: bool,
    (offsets, text, data): (&'a mut Vec<u32>, &'a mut String, &'a mut Vec<u8>),
    mut printer: Printer<'b>,
    held: &mut Vec<Printer<'b>>,
) -> Result<Values<'a>> {
    let (from, is_vector) = ((at, bytes), kind == TypeKind::Vector);
    if !shown {
        match is_vector {
            true => each(from, rows, (offsets, data), |b, out| {
                send(Vector::of(b), out)
            }),
            false => each(from, rows, (offsets, data), |b, out| {
                search::send(kind, b, out)
            }),
        }
        return Ok(Values::Bytea { offsets, data });
    }
    let counted = printer.count(match is_vector {
        true => longest(at, rows),
        false => size(at, rows) * search::TEXT,
    });
    held.push(printer);
    counted?;
    if !is_vector {
        each(from, rows, (offsets, data), |b, out| {
            search::print(kind, b, out)
        });
        return Ok(Values::Text { offsets, data });
    }
    each(from, rows, (offsets, text), |b, out| {
        Vector::of(b).write(out)
    });
    let data = text.as_bytes();
    Ok(Values::Text { offsets, data })
}

/// What values are appended to.
trait Out {
    fn len(&self) -> usize;
}

impl Out for Vec<u8> {
    fn len(&self) -> usize {
        self.len()
    }
}

impl Out for String {
    fn len(&self) -> usize {
        self.len()
    }
}

/// Has `write` append each value of a column to `out`, of `rows` alone if there are some: values are
/// so long that those that are not sent are worth passing over.
fn each<T: Out>(
    (at, data): (&[u32], &[u8]),
    rows: Option<&[u32]>,
    (offsets, out): (&mut Vec<u32>, &mut T),
    write: impl Fn(&[u8], &mut T),
) {
    offsets.push(0);
    let mut rows = rows.map(|rows| rows.iter().copied().peekable());
    for r in 0..at.len() - 1 {
        let sent = match &mut rows {
            Some(rows) => rows.next_if_eq(&(r as u32)).is_some(),
            None => true,
        };
        // A null holds no bytes, and no value is so.
        let bytes = &data[row(at, r)];
        if sent && !bytes.is_empty() {
            write(bytes, out);
        }
        offsets.push(out.len() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column of these rows; one without elements is a null.
    fn of(rows: &[&[f32]]) -> (Vec<u32>, Vec<u8>) {
        let (mut at, mut data) = (vec![0], Vec::new());
        for row in rows {
            data.extend(row.iter().flat_map(|v| v.to_le_bytes()));
            at.push(data.len() as u32);
        }
        (at, data)
    }

    #[test]
    fn only_the_rows_sent_are_written_and_no_text_is_longer_than_counted() {
        let long = [-1.175_494_4e-38; 5];
        let (at, data) = of(&[&[1.0, -2.5], &[], &long, &[-3.402_823_5e38]]);
        let write = |rows: Option<&[u32]>| {
            let (mut offsets, mut out) = (Vec::new(), String::new());
            let to = (&mut offsets, &mut out);
            each((&at, &data), rows, to, |b, out| Vector::of(b).write(out));
            assert!(out.len() <= longest(&at, rows), "{out}");
            let one = |w: &[u32]| out[w[0] as usize..w[1] as usize].to_string();
            offsets.windows(2).map(one).collect::<Vec<_>>()
        };
        let all = write(None);
        assert_eq!(
            (&*all[0], &*all[1], &*all[3]),
            ("[1,-2.5]", "", "[-3.4028235e+38]")
        );
        assert_eq!(write(Some(&[1, 3])), ["", "", "", &all[3]]);
        assert_eq!(write(Some(&[2])), ["", "", &all[2], ""]);
        assert_eq!(write(Some(&[])), [""; 4]);
    }
}
