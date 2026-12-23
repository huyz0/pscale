//! The binary form of bit strings: `varbit_send` and `varbit_recv`, which `bit` shares.

use pscale_exec::scalar::bits::Bits;
use pscale_exec::scalar::bits_made::Writer;
use pscale_exec::types::{Datum, TypeKind};

use crate::error::{Result, fail};
use crate::params::Of;

/// Appends how many bits there are, and then those, zeros after the last.
pub(crate) fn send(v: Bits<'_>, out: &mut Vec<u8>) {
    out.extend_from_slice(&(v.len() as i32).to_be_bytes());
    out.extend_from_slice(v.data);
}

/// Reads what [`send`] writes; bits after the last are not looked at.
pub(crate) fn recv(v: &[u8], kind: TypeKind, of: Of) -> Result<Datum> {
    const LONGEST: i32 = i32::MAX - 7;
    let Some((n, data)) = v.split_first_chunk::<4>() else {
        return fail(b"08P01", "insufficient data left in message");
    };
    let n = i32::from_be_bytes(*n);
    let Some(n) = usize::try_from(n).ok().filter(|_| n <= LONGEST) else {
        return fail(b"22P03", "invalid length in external bit string");
    };
    if data.len() < n.div_ceil(8) {
        return fail(b"08P01", "insufficient data left in message");
    }
    if data.len() > n.div_ceil(8) {
        return of.too_long();
    }
    let mut b = Vec::with_capacity(data.len() + 1);
    let mut w = Writer::new(&mut b);
    w.bits(data, 0, n);
    w.end();
    Ok(Datum::Packed(kind, b.into()))
}
