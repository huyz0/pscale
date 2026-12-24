//! The binary form of network addresses: `inet_send`, `inet_recv` and those of `macaddr`.

use pscale_exec::scalar::mac;
use pscale_exec::scalar::net::Net;
use pscale_exec::types::{Datum, TypeKind};

use crate::error::{Result, fail};
use crate::params::Of;

/// Appends an `inet`, or a `cidr`: its family, its bits, which of the two it is, and its address.
pub(crate) fn send(net: Net, kind: TypeKind, out: &mut Vec<u8>) {
    let (octets, n) = net.octets();
    let family = if net.v6 { 3 } else { 2 };
    out.extend([family, net.bits, u8::from(kind == TypeKind::Cidr), n as u8]);
    out.extend_from_slice(&octets[..n]);
}

/// Appends a `macaddr`, a `macaddr8`, a `money` or a `"char"`, from the number a column holds.
pub(crate) fn send_word(v: i64, kind: TypeKind, out: &mut Vec<u8>) {
    match kind {
        TypeKind::Macaddr => out.extend_from_slice(&mac::of_key(v).to_be_bytes()[2..]),
        TypeKind::Char => out.push(v as u8),
        _ if kind.is_oid() => out.extend_from_slice(&(v as u32).to_be_bytes()),
        TypeKind::Money => out.extend_from_slice(&v.to_be_bytes()),
        _ => out.extend_from_slice(&mac::of_wide_key(v).to_be_bytes()),
    }
}

/// `inet_recv`, or `cidr_recv`.
pub(crate) fn recv(v: &[u8], kind: TypeKind, of: Of) -> Result<Datum> {
    let bad = |what: &str| {
        fail(
            b"22P03",
            format!("invalid {what} in external \"{}\" value", kind.name()),
        )
    };
    let ended = || fail(b"08P01", "no data left in message");
    let Some((family, v)) = v.split_first() else {
        return ended();
    };
    let v6 = match family {
        2 => false,
        3 => true,
        _ => return bad("address family"),
    };
    let Some((&bits, v)) = v.split_first() else {
        return ended();
    };
    let width = if v6 { 128 } else { 32 };
    if bits > width {
        return bad("bits");
    }
    // Which of the two types it is of is not looked at.
    let v = match v {
        [] | [_] => return ended(),
        [_, n, v @ ..] if *n == width / 8 => v,
        _ => return bad("length"),
    };
    let n = usize::from(width / 8);
    if v.len() < n {
        return ended();
    }
    let mut octets = [0; 16];
    octets[..n].copy_from_slice(&v[..n]);
    let net = Net {
        v6,
        bits,
        addr: u128::from_be_bytes(octets),
    };
    if kind == TypeKind::Cidr && net != net.network() {
        let e = pscale_wire::PgError::error(*b"22P03", "invalid external \"cidr\" value");
        return Err(e.with_detail("Value has bits set to right of mask.").into());
    }
    match v.len() > n {
        true => of.too_long(),
        false => Ok(net.datum(kind)),
    }
}

/// `macaddr_recv`, or `macaddr8_recv`, which takes six bytes too.
pub(crate) fn recv_mac(v: &[u8], kind: TypeKind, of: Of) -> Result<Datum> {
    let n = match kind {
        TypeKind::Macaddr8 if v.len() != 6 => 8,
        _ => 6,
    };
    if v.len() < n {
        return fail(b"08P01", "no data left in message");
    }
    if v.len() > n {
        return of.too_long();
    }
    let v = v.iter().fold(0, |all, b| all << 8 | u64::from(*b));
    Ok(Datum::Word(
        kind,
        match (kind, n) {
            (TypeKind::Macaddr, _) => mac::key(v),
            (_, 6) => mac::wide_key(mac::widen(v)),
            _ => mac::wide_key(v),
        },
    ))
}
