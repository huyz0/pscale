//! Addresses of networks in keys: their bytes order as they do, and those of a family are made
//! as long as each other with zeros, which are also the host's bits of one that has none.

use pscale_exec::error::Result;
use pscale_exec::scalar::net::Net;
use pscale_exec::types::{Datum, TypeKind};

use super::corrupt;

/// Appends what an `inet` or `cidr` is in a column.
pub(super) fn push(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    let (short, long) = net_sizes(*b.first().ok_or_else(corrupt)?)?;
    debug_assert!(b.len() == short || b.len() == long);
    out.extend_from_slice(b);
    out.resize(out.len() + long - b.len(), 0);
    Ok(())
}

/// Takes what [`push`] appended from the front of `bytes`.
pub(super) fn take(bytes: &[u8], kind: TypeKind) -> Result<(Datum, &[u8])> {
    let (short, long) = net_sizes(*bytes.first().ok_or_else(corrupt)?)?;
    let (v, rest) = bytes.split_at_checked(long).ok_or_else(corrupt)?;
    let host = v[short..].iter().any(|b| *b != 0);
    let v = &v[..if host { long } else { short }];
    Net::checked(v, kind).ok_or_else(corrupt)?;
    Ok((Datum::Packed(kind, v.into()), rest))
}

/// How many bytes an address of this family takes without its host's bits, and with them.
fn net_sizes(family: u8) -> Result<(usize, usize)> {
    match family {
        2 => Ok((6, 10)),
        3 => Ok((18, 34)),
        _ => Err(corrupt()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{push as key, take as untake};
    use pscale_exec::types::{Datum, TypeKind};

    #[test]
    fn a_key_that_is_no_address_is_an_error() {
        let refused = |kind, d: Datum| {
            let mut b = Vec::new();
            key(&mut b, &d).unwrap();
            untake(kind, &b).is_err()
        };
        let net = |b: &[u8]| Datum::Packed(TypeKind::Inet, b.into());
        // An address with bits of its host is an `inet` and no `cidr`.
        let host = net(&[2, 10, 0, 0, 0, 8, 0, 0, 0, 1]);
        assert!(!refused(TypeKind::Inet, host.clone()));
        assert!(refused(TypeKind::Cidr, host));
        assert!(refused(TypeKind::Inet, net(&[2, 10, 0, 0, 0, 33])));
        let mac = |v| Datum::Word(TypeKind::Macaddr, v);
        assert!(!refused(TypeKind::Macaddr, mac((1 << 48) - 1)));
        assert!(refused(TypeKind::Macaddr, mac(1 << 48)));
        assert!(refused(TypeKind::Macaddr, mac(-1)));
        assert!(!refused(TypeKind::Macaddr8, mac(-1)));
        // Cut short, or of no family.
        assert!(untake(TypeKind::Inet, &[1, 2, 10, 0]).is_err());
        assert!(key(&mut Vec::new(), &net(&[4, 0])).is_err());
    }
}
