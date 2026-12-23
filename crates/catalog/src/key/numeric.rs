//! A `numeric` in a key: a class byte, a decimal exponent, and base-100 digits up to a zero byte.

use pscale_exec::Result;
use pscale_exec::types::Numeric;

use super::{corrupt, split, split_at_byte};

/// The classes of a `numeric`, in Postgres's order.
const NEG_INFINITY: u8 = 1;
pub(super) const NEGATIVE: u8 = 2;
pub(super) const ZERO: u8 = 3;
pub(super) const POSITIVE: u8 = 4;
const INFINITY: u8 = 5;
const NAN: u8 = 6;

pub(super) fn push(out: &mut Vec<u8>, v: Numeric) {
    if v.is_special() {
        out.push(match v.mantissa {
            0 => NAN,
            m if m > 0 => INFINITY,
            _ => NEG_INFINITY,
        });
        return;
    }
    let mut digits = v.mantissa.unsigned_abs();
    if digits == 0 {
        out.push(ZERO);
        return;
    }
    let count = digits.ilog10() + 1;
    // The value is 0.d1d2d3… × 10^exponent, d1 not zero.
    let exponent = count as i32 - i32::from(v.scale);
    // Pairs of digits from the first, each plus one so that none is the zero that ends them.
    let mut pairs = [0u8; 20];
    let mut n = count.div_ceil(2) as usize;
    if count % 2 == 1 {
        pairs[n - 1] = (digits % 10) as u8 * 10 + 1;
        digits /= 10;
        fill_pairs(&mut pairs[..n - 1], digits);
    } else {
        fill_pairs(&mut pairs[..n], digits);
    }
    while pairs[n - 1] == 1 {
        n -= 1;
    }
    let from = out.len();
    out.push(POSITIVE);
    // A scale is at most 16,383, a count 39.
    out.extend_from_slice(&((exponent + 0x8000) as u16).to_be_bytes());
    out.extend_from_slice(&pairs[..n]);
    out.push(0);
    if v.mantissa < 0 {
        out[from] = NEGATIVE;
        out[from + 1..].iter_mut().for_each(|b| *b = !*b);
    }
}

/// The base-100 digits of `v`, most significant first, each plus one.
fn fill_pairs(pairs: &mut [u8], mut v: u128) {
    let mut at = pairs.len();
    while v > u128::from(u64::MAX) {
        at -= 1;
        pairs[at] = (v % 100) as u8 + 1;
        v /= 100;
    }
    // Division of 64-bit numbers is many times faster, and nearly every value is one.
    let mut v = v as u64;
    while at > 0 {
        at -= 1;
        pairs[at] = (v % 100) as u8 + 1;
        v /= 100;
    }
}

pub(super) fn take(bytes: &[u8]) -> Result<(Numeric, &[u8])> {
    let ([class], rest) = split::<1>(bytes)?;
    let flip = match class {
        NEG_INFINITY => return Ok((Numeric::NEG_INFINITY, rest)),
        ZERO => return Ok((Numeric::from_i64(0), rest)),
        INFINITY => return Ok((Numeric::INFINITY, rest)),
        NAN => return Ok((Numeric::NAN, rest)),
        POSITIVE => 0,
        NEGATIVE => 0xFF,
        _ => return Err(corrupt()),
    };
    let ([hi, lo], rest) = split::<2>(rest)?;
    let exponent = i32::from(u16::from_be_bytes([hi ^ flip, lo ^ flip])) - 0x8000;
    let (pairs, rest) = split_at_byte(rest, flip)?;
    let mut mantissa = 0u128;
    let mut count = 2 * pairs.len() as i32;
    for p in pairs {
        let pair = u128::from((p ^ flip).checked_sub(1).ok_or_else(corrupt)?);
        // The last pair of 39 digits holds one, and a zero that does not fit beside them.
        (mantissa, count) = match mantissa.checked_mul(100).and_then(|m| m.checked_add(pair)) {
            Some(m) => (m, count),
            None => {
                let m = mantissa.checked_mul(10);
                let m = m.and_then(|m| m.checked_add(pair / 10));
                (m.ok_or_else(corrupt)?, count - 1)
            }
        };
    }
    while mantissa.is_multiple_of(10) && count > exponent {
        mantissa /= 10;
        count -= 1;
    }
    let scale = match u16::try_from(count - exponent) {
        Ok(s) => s,
        Err(_) => {
            // An integer whose trailing zeros were cut.
            let zeros = (exponent - count) as u32;
            let m = 10u128
                .checked_pow(zeros)
                .and_then(|p| mantissa.checked_mul(p));
            mantissa = m.ok_or_else(corrupt)?;
            0
        }
    };
    let mantissa = if flip == 0 {
        i128::try_from(mantissa).map_err(|_| corrupt())?
    } else {
        0i128.checked_sub_unsigned(mantissa).ok_or_else(corrupt)?
    };
    Ok((Numeric { mantissa, scale }, rest))
}
