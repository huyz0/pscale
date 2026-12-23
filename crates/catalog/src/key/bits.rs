//! Bit strings in keys.

use pscale_exec::error::Result;
use pscale_exec::scalar::bits::Bits;
use pscale_exec::types::{Datum, TypeKind};

use super::{corrupt, push_bytea, split, take_bytea};

/// Appends what a `bit` or `bit varying` is in a column: its bytes as those of a `bytea`, and then
/// the more the more bits of the last of them it has.
pub(super) fn push(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    let (unused, data) = b.split_last().ok_or_else(corrupt)?;
    push_bytea(out, data);
    out.push(7 - unused);
    Ok(())
}

/// Takes what [`push`] appended from the front of `bytes`.
pub(super) fn take(bytes: &[u8], kind: TypeKind) -> Result<(Datum, &[u8])> {
    let (data, rest) = take_bytea(bytes)?;
    let ([used], rest) = split::<1>(rest)?;
    let mut v = Vec::from(data.bytes().unwrap_or_default());
    v.push(7u8.checked_sub(used).ok_or_else(corrupt)?);
    Bits::checked(&v).ok_or_else(corrupt)?;
    Ok((Datum::Packed(kind, v.into()), rest))
}

#[cfg(test)]
mod tests {
    use super::super::{push as key, take as untake};
    use pscale_exec::types::{Datum, TypeKind};

    #[test]
    fn a_key_that_is_no_bit_string_is_an_error() {
        let read = |b: &[u8]| {
            let mut out = Vec::new();
            key(&mut out, &Datum::Packed(TypeKind::Bit, b.into())).unwrap();
            untake(TypeKind::Bit, &out).map(|(d, rest)| (d, rest.len()))
        };
        let whole = |b: &[u8]| Ok((Datum::Packed(TypeKind::Bit, b.into()), 0));
        assert_eq!(read(&[0]), whole(&[0]));
        assert_eq!(read(&[0xA0, 5]), whole(&[0xA0, 5]));
        assert_eq!(read(&[0, 0xFF, 0]), whole(&[0, 0xFF, 0]));
        // A bit set that is not of the value, and unused ones without a byte.
        assert!(read(&[0xA0, 6]).is_err());
        assert!(read(&[1]).is_err());
        assert!(untake(TypeKind::Varbit, &[1, 0x80, 0, 1, 8]).is_err());
        assert!(untake(TypeKind::Varbit, &[1, 0x80, 0, 1]).is_err());
        assert!(key(&mut Vec::new(), &Datum::Packed(TypeKind::Bit, [].into())).is_err());
    }
}
