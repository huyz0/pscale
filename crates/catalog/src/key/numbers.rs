//! `int2vector` and `oidvector` in keys: the shorter first, as `btoidvectorcmp` has them.

use pscale_exec::error::Result;
use pscale_exec::scalar::regs::vector;
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, TypeKind};

use super::{MAX, corrupt, split};

/// Appends how many numbers there are, and each, four bytes wide.
pub(super) fn push(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    let a = ArrayRef::new(b).ok_or_else(corrupt)?;
    out.extend((a.len() as u32).to_be_bytes());
    for d in a.datums().take(MAX / 4) {
        let v = match d {
            Datum::Int2(v) => (i32::from(v) ^ i32::MIN) as u32,
            Datum::Oid(v) => v,
            _ => return Err(corrupt()),
        };
        out.extend(v.to_be_bytes());
    }
    Ok(())
}

/// Takes what [`push`] appended from the front of `bytes`, a value of `kind`.
pub(super) fn take(bytes: &[u8], kind: TypeKind) -> Result<(Datum, &[u8])> {
    let (n, mut bytes) = split::<4>(bytes)?;
    let mut items = Vec::new();
    for _ in 0..u32::from_be_bytes(n) {
        let (v, rest) = split::<4>(bytes)?;
        bytes = rest;
        let v = u32::from_be_bytes(v);
        items.push(match kind {
            TypeKind::Int2Vector => {
                let v = i16::try_from(v as i32 ^ i32::MIN).map_err(|_| corrupt())?;
                Datum::Int2(v)
            }
            _ => Datum::Oid(v),
        });
    }
    Ok((vector(kind, items)?, bytes))
}

#[cfg(test)]
mod tests {
    use super::super::{push as key, take as untake};
    use super::*;

    #[test]
    fn keys_order_the_shorter_first_and_read_back() {
        let of = |kind, v: &[i64]| {
            let item = |v: &i64| match kind {
                TypeKind::Int2Vector => Datum::Int2(*v as i16),
                _ => Datum::Oid(*v as u32),
            };
            vector(kind, v.iter().map(item).collect()).unwrap()
        };
        let cases: [(TypeKind, &[&[i64]]); 2] = [
            (TypeKind::Int2Vector, &[&[], &[-3], &[5], &[-9, 9], &[0, 0]]),
            (
                TypeKind::OidVector,
                &[&[], &[3], &[1 << 31], &[0, 9], &[1, 0]],
            ),
        ];
        for (kind, sorted) in cases {
            let keys: Vec<Vec<u8>> = sorted
                .iter()
                .map(|v| {
                    let mut out = Vec::new();
                    key(&mut out, &of(kind, v)).unwrap();
                    assert_eq!(untake(kind, &out), Ok((of(kind, v), &[][..])));
                    for n in 0..out.len() {
                        assert!(untake(kind, &out[..n]).is_err());
                    }
                    out
                })
                .collect();
            assert!(keys.is_sorted() && keys.windows(2).all(|w| w[0] != w[1]));
        }
        // A number that is no `smallint`.
        let mut out = Vec::new();
        key(&mut out, &of(TypeKind::OidVector, &[7])).unwrap();
        assert!(untake(TypeKind::Int2Vector, &out).is_err());
    }
}
