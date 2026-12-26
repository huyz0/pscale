//! Hashing and equality of hash keys (group keys and join keys) under
//! Postgres's rules:
//! nulls form one group, `-0` and `0` are one value and so is every `NaN`
//! (`float8eq`), numerics compare by value (`1.0 = 1.00`), strings
//! bytewise (the `C` collation), `char(n)` without its padding. Equal keys hash alike.

use crate::batch::{Column, Values};
use crate::scalar::numeric;
use crate::scalar::vector::Vector;
use crate::types::array::ArrayRef;
use crate::types::record::RecordRef;
use crate::types::{Numeric, TypeKind, bpchar_trim, jsonb, packed};

const K: u64 = 0x9E37_79B9_7F4A_7C15;
/// What a null key mixes in.
const NULL: u64 = 0x2545_F491_4F6C_DD1D;

#[inline]
fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(K)
}

/// A byte string's hash, eight bytes at a time.
#[inline]
pub(super) fn bytes(b: &[u8]) -> u64 {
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

/// A `jsonb` document's.
fn document(b: &[u8]) -> u64 {
    jsonb::hash(b, mix, bytes)
}

/// A `vector`'s hash, of -0 as of 0.
fn vector(b: &[u8]) -> u64 {
    let each = Vector::of(b).elements();
    // Adding 0 leaves all as they are but -0.
    each.fold(b.len() as u64, |h, v| mix(h, (v + 0.0).to_bits().into()))
}

/// A `tsquery`'s hash, of what counts when two are compared.
fn query(b: &[u8]) -> u64 {
    let mut key = Vec::new();
    pscale_text::query::key(pscale_text::query::Query::new(b), &mut key);
    bytes(&key)
}

/// What hashes a packed value of `kind` whose bytes may differ from those of an equal one.
fn unlike(kind: TypeKind) -> Option<fn(&[u8]) -> u64> {
    Some(match kind {
        TypeKind::Float4 => |b| float(f32::from_le_bytes(packed::le(b)).into()),
        TypeKind::Float8 => |b| float(f64::from_le_bytes(packed::le(b))),
        TypeKind::Numeric => |b| num(packed::numeric(b)),
        TypeKind::Interval => |b| {
            let span = packed::interval(b).span();
            mix(span as u64, (span >> 64) as u64)
        },
        TypeKind::Bpchar => |b| bytes(bpchar_trim(b)),
        TypeKind::Jsonb => document,
        TypeKind::Vector => vector,
        TypeKind::Tsquery => query,
        TypeKind::Record => record,
        TypeKind::Array(_) => array,
        _ => return None,
    })
}

/// An array's hash: of its bytes, where they are equal if it is.
fn array(b: &[u8]) -> u64 {
    let a = ArrayRef::of(b);
    match unlike(a.element()) {
        Some(f) => {
            let items = (0..a.len()).map(|i| a.item(i).map_or(NULL, f));
            items.fold(a.len() as u64, mix)
        }
        None => bytes(b),
    }
}

/// A record's hash, of its fields without their names.
fn record(b: &[u8]) -> u64 {
    let r = RecordRef::of(b);
    let each = r.items().map(|(kind, v)| match v {
        Some(v) => unlike(kind).unwrap_or(bytes)(v),
        None => NULL,
    });
    each.fold(r.len() as u64, mix)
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
        Values::F32(v) => each!(|r: usize| float(v[r].into())),
        Values::U128(v) => each!(|r: usize| mix(v[r] as u64, (v[r] >> 64) as u64)),
        Values::Interval(v) => each!(|r: usize| {
            let span = v[r].span();
            mix(span as u64, (span >> 64) as u64)
        }),
        Values::F64(v) => each!(|r: usize| float(v[r])),
        Values::Numeric(v) => each!(|r: usize| num(v[r])),
        Values::Bytes { .. } if c.ty.kind.is_array() => each!(|r: usize| array(c.values.bytes(r))),
        Values::Bytes { .. } if c.ty.kind == TypeKind::Jsonb => {
            each!(|r: usize| document(c.values.bytes(r)))
        }
        Values::Bytes { .. } if c.ty.kind == TypeKind::Record => {
            each!(|r: usize| record(c.values.bytes(r)))
        }
        Values::Bytes { .. } if c.ty.kind == TypeKind::Vector => {
            each!(|r: usize| vector(c.values.bytes(r)))
        }
        Values::Bytes { .. } if c.ty.kind == TypeKind::Tsquery => {
            each!(|r: usize| query(c.values.bytes(r)))
        }
        Values::Bytes { .. } => each!(|r: usize| bytes(c.key_bytes(r))),
    }
}

/// `h` mixed with a group number, for keys scoped to a group.
#[inline]
pub(super) fn with_group(h: u64, g: u32) -> u64 {
    mix(h, u64::from(g))
}

/// Leaves true in `equal` those pairs of a row of `a` and one of `b`, columns of one type, which
/// are not null and equal, as [`eq_at`] says.
pub(super) fn eq_rows(a: &Column, i: &[u32], b: &Column, j: &[u32], equal: &mut [bool]) {
    for (c, rows) in [(a, i), (b, j)] {
        if let Some(valid) = &c.validity {
            let each = equal.iter_mut().zip(rows);
            each.for_each(|(e, &r)| *e &= valid.get(r as usize));
        }
    }
    let pairs = equal.iter_mut().zip(i.iter().zip(j));
    let pairs = pairs.map(|(e, (&i, &j))| (e, i as usize, j as usize));
    match (&a.values, &b.values) {
        (Values::I32(x), Values::I32(y)) => pairs.for_each(|(e, i, j)| *e &= x[i] == y[j]),
        (Values::I64(x), Values::I64(y)) => pairs.for_each(|(e, i, j)| *e &= x[i] == y[j]),
        (Values::U128(x), Values::U128(y)) => pairs.for_each(|(e, i, j)| *e &= x[i] == y[j]),
        _ => pairs.for_each(|(e, i, j)| *e = *e && eq_at(a, i, b, j)),
    }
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
        (Values::U128(x), Values::U128(y)) => x[i] == y[j],
        (Values::Interval(x), Values::Interval(y)) => x[i].span() == y[j].span(),
        (Values::F32(x), Values::F32(y)) => x[i] == y[j] || (x[i].is_nan() && y[j].is_nan()),
        (Values::F64(x), Values::F64(y)) => x[i] == y[j] || (x[i].is_nan() && y[j].is_nan()),
        (Values::Numeric(x), Values::Numeric(y)) => {
            numeric::cmp(x[i], y[j]) == std::cmp::Ordering::Equal
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) => a.bytes_equal(i, b, j),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{bytes, finish, float, mix, num};
    use crate::types::Numeric;

    /// Slots of a 2^17 table that `keys` fill.
    fn used(keys: impl Iterator<Item = u64>) -> usize {
        let mut seen = vec![false; 1 << 17];
        for h in keys {
            seen[(finish(h) & ((1 << 17) - 1)) as usize] = true;
        }
        seen.iter().filter(|&&x| x).count()
    }

    /// Floats, numerics past 64 bits and two-column keys spread as well
    /// as one integer does (53% of the slots for 100,000 keys).
    #[test]
    fn every_key_kind_spreads_over_the_table() {
        let n = 100_000u64;
        let floats = used((0..n).map(|i| mix(0, float(i as f64 * 0.5))));
        assert!(floats > 60_000, "floats: {floats}");
        let wide = |i: u64| Numeric {
            mantissa: i128::from(i) << 70,
            scale: 0,
        };
        let numerics = used((0..n).map(|i| mix(0, num(wide(i)))));
        assert!(numerics > 60_000, "numerics: {numerics}");
        let pairs = used((0..n).map(|i| mix(mix(0, i / 317), i % 317)));
        assert!(pairs > 60_000, "pairs: {pairs}");
    }

    /// The finalizer avalanches strictly: flipping any one input bit
    /// flips each output bit about half the time.
    #[test]
    fn one_flipped_bit_flips_each_output_bit_half_the_time() {
        let mut x = 0x0123_4567_89AB_CDEFu64;
        let mut flips = vec![[0u32; 64]; 64];
        let inputs = 2_000;
        for _ in 0..inputs {
            x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            for (b, row) in flips.iter_mut().enumerate() {
                let d = finish(x) ^ finish(x ^ (1 << b));
                for (o, f) in row.iter_mut().enumerate() {
                    *f += ((d >> o) & 1) as u32;
                }
            }
        }
        for (b, row) in flips.iter().enumerate() {
            for (o, f) in row.iter().enumerate() {
                let p = f64::from(*f) / f64::from(inputs);
                assert!(
                    (0.4..0.6).contains(&p),
                    "input bit {b}, output bit {o}: {p:.3}"
                );
            }
        }
    }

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
