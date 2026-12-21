//! Hashing and equality of hash keys (group keys and join keys) under
//! Postgres's rules:
//! nulls form one group, `-0` and `0` are one value and so is every `NaN`
//! (`float8eq`), numerics compare by value (`1.0 = 1.00`), strings
//! bytewise (the `C` collation). Equal keys hash alike.

use crate::batch::{Column, Values};
use crate::scalar::numeric;
use crate::types::Numeric;

const K: u64 = 0x9E37_79B9_7F4A_7C15;
/// What a null key mixes in.
const NULL: u64 = 0x2545_F491_4F6C_DD1D;

#[inline]
fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(K)
}

/// A byte string's hash, eight bytes at a time.
#[inline]
fn bytes(b: &[u8]) -> u64 {
    let mut h = b.len() as u64;
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks {
        let mut w = [0u8; 8];
        w.copy_from_slice(c);
        h = mix(h, u64::from_le_bytes(w));
    }
    let r = chunks.remainder();
    let mut w = [0u8; 8];
    w[..r.len()].copy_from_slice(r);
    mix(h, u64::from_le_bytes(w))
}

/// `-0` as `0`, every `NaN` as one.
#[inline]
fn float(x: f64) -> u64 {
    if x.is_nan() {
        f64::NAN.to_bits()
    } else if x == 0.0 {
        0
    } else {
        x.to_bits()
    }
}

#[inline]
fn num(n: Numeric) -> u64 {
    let n = numeric::normalize(n);
    let m = n.mantissa as u128;
    mix(mix(m as u64, (m >> 64) as u64), u64::from(n.scale))
}

/// Spreads every input bit over the low bits the table indexes by
/// (`mix` multiplies, so a difference in a high byte never reaches the low
/// bits without this): the `murmur3` finalizer.
#[inline]
pub(super) fn finish(h: u64) -> u64 {
    let h = (h ^ (h >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    let h = (h ^ (h >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^ (h >> 33)
}

/// Mixes column `c`'s value at each of `rows` into `hashes` (one per row
/// in `rows`, in order).
pub(super) fn hash_column(c: &Column, rows: &[u32], hashes: &mut [u64]) {
    macro_rules! each {
        ($f:expr) => {
            for (h, &r) in hashes.iter_mut().zip(rows) {
                let r = r as usize;
                *h = mix(*h, if c.is_valid(r) { $f(r) } else { NULL });
            }
        };
    }
    match &c.values {
        Values::Bool(v) => each!(|r: usize| u64::from(v[r])),
        Values::I16(v) => each!(|r: usize| v[r] as u64),
        Values::I32(v) => each!(|r: usize| v[r] as u64),
        Values::I64(v) => each!(|r: usize| v[r] as u64),
        Values::F64(v) => each!(|r: usize| float(v[r])),
        Values::Numeric(v) => each!(|r: usize| num(v[r])),
        Values::Bytes { .. } => each!(|r: usize| bytes(c.values.bytes(r))),
    }
}

/// `h` mixed with a group number, for keys scoped to a group.
#[inline]
pub(super) fn with_group(h: u64, g: u32) -> u64 {
    mix(h, u64::from(g))
}

/// Whether row `i` of `a` and row `j` of `b`, one type, are one group key.
#[inline]
pub(super) fn eq_at(a: &Column, i: usize, b: &Column, j: usize) -> bool {
    match (a.is_valid(i), b.is_valid(j)) {
        (true, true) => {}
        (x, y) => return x == y,
    }
    match (&a.values, &b.values) {
        (Values::Bool(x), Values::Bool(y)) => x[i] == y[j],
        (Values::I16(x), Values::I16(y)) => x[i] == y[j],
        (Values::I32(x), Values::I32(y)) => x[i] == y[j],
        (Values::I64(x), Values::I64(y)) => x[i] == y[j],
        (Values::F64(x), Values::F64(y)) => x[i] == y[j] || (x[i].is_nan() && y[j].is_nan()),
        (Values::Numeric(x), Values::Numeric(y)) => {
            numeric::cmp(x[i], y[j]) == std::cmp::Ordering::Equal
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) => a.values.bytes(i) == b.values.bytes(j),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{bytes, finish, mix};

    /// Keys that differ only in high bytes (`s00000` to `s99999`, the
    /// suite's text column) fill the low bits the table indexes by: without
    /// the finalizer they all landed in a few slots (0.15x Postgres).
    #[test]
    fn low_bits_spread_keys_that_differ_in_high_bytes() {
        let n = 100_000u32;
        let mut seen = vec![false; 1 << 17];
        for i in 0..n {
            let s = format!("s{i:05}");
            seen[(finish(mix(0, bytes(s.as_bytes()))) & ((1 << 17) - 1)) as usize] = true;
        }
        let used = seen.iter().filter(|&&x| x).count();
        // A uniform hash fills 1 - e^(-100000/131072) of the slots, 53%.
        assert!(used > 60_000, "{used} of 131072 slots used");
        let mut ints = vec![false; 1 << 17];
        for i in 0..n {
            ints[(finish(mix(0, u64::from(i) << 40)) & ((1 << 17) - 1)) as usize] = true;
        }
        assert!(ints.iter().filter(|&&x| x).count() > 60_000);
    }
}
