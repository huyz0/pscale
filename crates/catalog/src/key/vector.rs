//! Vectors in keys.

use pscale_exec::error::Result;
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::Datum;

use super::{MAX, corrupt, float4_bits, float4_of, split};

/// Below every element: `-inf`, which is none, is above it.
const END: [u8; 4] = [0; 4];

/// Appends its elements and the end, so that one that begins with another comes after it.
pub(super) fn push(out: &mut Vec<u8>, b: &[u8]) {
    let each = Vector::of(b).elements().take(MAX / 4);
    out.extend(each.flat_map(|v| float4_bits(v).to_be_bytes()));
    out.extend(END);
}

/// Takes what [`push`] appended from the front of `bytes`.
pub(super) fn take(mut bytes: &[u8]) -> Result<(Datum, &[u8])> {
    let mut v = Vec::new();
    loop {
        let (element, rest) = split::<4>(bytes)?;
        bytes = rest;
        if element == END {
            let v = Vector::checked(&v).ok_or_else(corrupt)?;
            return Ok((v.datum(), bytes));
        }
        v.extend(float4_of(element).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::super::{find, push as key, take as untake};
    use pscale_exec::types::{Datum, TypeKind};

    #[test]
    fn a_key_that_is_no_vector_is_an_error() {
        let v = |of: &[f32]| {
            let bytes = of.iter().flat_map(|v| v.to_le_bytes());
            Datum::Packed(TypeKind::Vector, bytes.collect())
        };
        let mut out = Vec::new();
        key(&mut out, &v(&[-0.0, f32::MIN, 1.5])).unwrap();
        out.push(7);
        let whole = (v(&[0.0, f32::MIN, 1.5]), &[7][..]);
        assert_eq!(untake(TypeKind::Vector, &out), Ok(whole));
        for n in 0..out.len() - 1 {
            assert!(untake(TypeKind::Vector, &out[..n]).is_err(), "{n} bytes");
        }
        for bad in [v(&[]), v(&[f32::NEG_INFINITY]), v(&[1.0, f32::NAN])] {
            let mut out = Vec::new();
            key(&mut out, &bad).unwrap();
            assert!(untake(TypeKind::Vector, &out).is_err(), "{bad:?}");
        }
        // As long as a key may be, and one more.
        let of = |n| v(&vec![0.5; n]);
        let mut out = Vec::new();
        assert!(key(&mut out, &of(2046)).is_ok());
        assert!(key(&mut Vec::new(), &of(2047)).is_err());
        assert_eq!(find(&mut Vec::new(), &[of(2046)]), Ok(true));
        assert_eq!(find(&mut Vec::new(), &[of(16_000)]), Ok(false));
    }
}
