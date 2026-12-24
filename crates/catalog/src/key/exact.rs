//! Key columns as a row value has them, for the types whose keys hold their values exactly.

use pscale_exec::Result;
use pscale_exec::types::TypeKind;

use super::{NULL, VALUE, corrupt, take};

/// Whether a key holds the very value of its column, not just one that is equal to it. A type that is not
/// known to be so is not: the value read from a key would be another without anybody noticing.
pub(crate) fn is_exact(kind: TypeKind) -> bool {
    width(kind).is_some() || is_string(kind) || kind == TypeKind::Bytea
}

fn is_string(kind: TypeKind) -> bool {
    matches!(kind, TypeKind::Text | TypeKind::Varchar | TypeKind::Name)
}

/// The bytes of a value in a key, which are as many in a row, for exact types that have a fixed number.
#[inline]
fn width(kind: TypeKind) -> Option<usize> {
    Some(match kind {
        _ if kind.is_oid() => 4,
        TypeKind::Bool | TypeKind::Char => 1,
        TypeKind::Int2 => 2,
        TypeKind::Int4 | TypeKind::Date => 4,
        TypeKind::Int8
        | TypeKind::Time
        | TypeKind::Timestamp
        | TypeKind::TimestampTz
        | TypeKind::Macaddr
        | TypeKind::Macaddr8
        | TypeKind::Money => 8,
        TypeKind::Uuid => 16,
        _ => return None,
    })
}

/// How many bytes the value of the column at the front of `bytes` has after its marker, without what
/// ends it, and what follows the column; `None` for a null.
#[inline]
pub(crate) fn next(kind: TypeKind, bytes: &[u8]) -> Result<(Option<usize>, &[u8])> {
    let rest = match bytes {
        [NULL, rest @ ..] => return Ok((None, rest)),
        [VALUE, rest @ ..] => rest,
        _ => return Err(corrupt()),
    };
    let (len, end) = if let Some(n) = width(kind) {
        (n, 0)
    } else if is_string(kind) {
        (rest.iter().position(|b| *b == 0).ok_or_else(corrupt)?, 1)
    } else if kind == TypeKind::Bytea {
        (bytea(rest)?, 2)
    } else {
        // Never wanted, only passed on the way to a column after it.
        (rest.len() - take(kind, bytes)?.1.len(), 0)
    };
    let rest = rest.get(len + end..).ok_or_else(corrupt)?;
    Ok((Some(len), rest))
}

/// The length of a `bytea` as a key has it, up to its end: `0x00 0x01`.
fn bytea(bytes: &[u8]) -> Result<usize> {
    let mut at = 0;
    loop {
        let zero = bytes.get(at..).and_then(|b| b.iter().position(|b| *b == 0));
        at += zero.ok_or_else(corrupt)?;
        match bytes.get(at + 1) {
            Some(1) => return Ok(at),
            Some(0xFF) => at += 2,
            _ => return Err(corrupt()),
        }
    }
}

/// Appends the value that [`next`] told of, of an exact type, as a row value has it.
#[inline]
pub(crate) fn push(kind: TypeKind, value: &[u8], out: &mut Vec<u8>) -> Result<()> {
    match kind {
        TypeKind::Bool | TypeKind::Char | TypeKind::Uuid => out.extend_from_slice(value),
        TypeKind::Int2 => {
            let v = i16::from_be_bytes(array(value)?) ^ i16::MIN;
            out.extend_from_slice(&v.to_le_bytes());
        }
        TypeKind::Int4 | TypeKind::Date => {
            let v = i32::from_be_bytes(array(value)?) ^ i32::MIN;
            out.extend_from_slice(&v.to_le_bytes());
        }
        _ if kind.is_oid() => {
            out.extend_from_slice(&u32::from_be_bytes(array(value)?).to_le_bytes())
        }
        TypeKind::Bytea => {
            let at = out.len();
            out.extend_from_slice(&[0; 4]);
            // A zero is followed by a byte that says it is not the end.
            let mut escaped = false;
            for &b in value {
                if !escaped {
                    out.push(b);
                }
                escaped = !escaped && b == 0;
            }
            let len = (out.len() - at - 4) as u32;
            out[at..at + 4].copy_from_slice(&len.to_le_bytes());
        }
        k if is_string(k) => {
            // A key is at most 8 KiB.
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value);
        }
        _ => {
            let v = i64::from_be_bytes(array(value)?) ^ i64::MIN;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    Ok(())
}

#[inline]
fn array<const N: usize>(value: &[u8]) -> Result<[u8; N]> {
    value.try_into().map_err(|_| corrupt())
}
