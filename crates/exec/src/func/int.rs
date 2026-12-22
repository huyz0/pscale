//! `int.c` and `int8.c`: functions on the integers, and their text in
//! bases 2, 8 and 16.

use super::kernel::{Int2, Int4, Int8, Out, Text};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::ops::int_out_of_range;
use crate::types::TypeKind;

table! {
    1398 "abs" (x: Int2) -> Int2 = x.checked_abs().ok_or_else(|| int_out_of_range(TypeKind::Int2));
    1397 "abs" (x: Int4) -> Int4 = x.checked_abs().ok_or_else(|| int_out_of_range(TypeKind::Int4));
    1396 "abs" (x: Int8) -> Int8 = x.checked_abs().ok_or_else(|| int_out_of_range(TypeKind::Int8));
    940 "mod" (a: Int2, b: Int2) -> Int2 = nonzero(b.into()).map(|_| a.wrapping_rem(b));
    941 "mod" (a: Int4, b: Int4) -> Int4 = nonzero(b.into()).map(|_| a.wrapping_rem(b));
    947 "mod" (a: Int8, b: Int8) -> Int8 = nonzero(b).map(|_| a.wrapping_rem(b));
    5044 "gcd" (a: Int4, b: Int4) -> Int4 = small(gcd(a.into(), b.into()));
    5045 "gcd" (a: Int8, b: Int8) -> Int8 = large(gcd(a, b));
    5046 "lcm" (a: Int4, b: Int4) -> Int4 = small(lcm(a.into(), b.into()));
    5047 "lcm" (a: Int8, b: Int8) -> Int8 = large(lcm(a, b));
    2089 "to_hex" (x: Int4) -> Text |out| = digits(u64::from(x as u32), 4, out);
    2090 "to_hex" (x: Int8) -> Text |out| = digits(x as u64, 4, out);
    6332 "to_oct" (x: Int4) -> Text |out| = digits(u64::from(x as u32), 3, out);
    6333 "to_oct" (x: Int8) -> Text |out| = digits(x as u64, 3, out);
    6330 "to_bin" (x: Int4) -> Text |out| = digits(u64::from(x as u32), 1, out);
    6331 "to_bin" (x: Int8) -> Text |out| = digits(x as u64, 1, out);
    // A shift counts by its low bits, as the processors Postgres runs on do.
    1892 "int2and" (a: Int2, b: Int2) -> Int2 = Ok(a & b);
    1893 "int2or" (a: Int2, b: Int2) -> Int2 = Ok(a | b);
    1894 "int2xor" (a: Int2, b: Int2) -> Int2 = Ok(a ^ b);
    1895 "int2not" (a: Int2) -> Int2 = Ok(!a);
    1896 "int2shl" (a: Int2, n: Int4) -> Int2 = Ok(i32::from(a).wrapping_shl(n as u32) as i16);
    1897 "int2shr" (a: Int2, n: Int4) -> Int2 = Ok(i32::from(a).wrapping_shr(n as u32) as i16);
    1898 "int4and" (a: Int4, b: Int4) -> Int4 = Ok(a & b);
    1899 "int4or" (a: Int4, b: Int4) -> Int4 = Ok(a | b);
    1900 "int4xor" (a: Int4, b: Int4) -> Int4 = Ok(a ^ b);
    1901 "int4not" (a: Int4) -> Int4 = Ok(!a);
    1902 "int4shl" (a: Int4, n: Int4) -> Int4 = Ok(a.wrapping_shl(n as u32));
    1903 "int4shr" (a: Int4, n: Int4) -> Int4 = Ok(a.wrapping_shr(n as u32));
    1904 "int8and" (a: Int8, b: Int8) -> Int8 = Ok(a & b);
    1905 "int8or" (a: Int8, b: Int8) -> Int8 = Ok(a | b);
    1906 "int8xor" (a: Int8, b: Int8) -> Int8 = Ok(a ^ b);
    1907 "int8not" (a: Int8) -> Int8 = Ok(!a);
    1908 "int8shl" (a: Int8, n: Int4) -> Int8 = Ok(a.wrapping_shl(n as u32));
    1909 "int8shr" (a: Int8, n: Int4) -> Int8 = Ok(a.wrapping_shr(n as u32));
}

fn nonzero(b: i64) -> Result<()> {
    if b == 0 {
        return Err(ExecError::new(SqlState::DivisionByZero, "division by zero"));
    }
    Ok(())
}

fn small(v: u128) -> Result<i32> {
    i32::try_from(v).map_err(|_| int_out_of_range(TypeKind::Int4))
}

fn large(v: u128) -> Result<i64> {
    i64::try_from(v).map_err(|_| int_out_of_range(TypeKind::Int8))
}

/// Never negative; `gcd(0, 0)` is 0.
fn gcd(a: i64, b: i64) -> u128 {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.into()
}

fn lcm(a: i64, b: i64) -> u128 {
    if a == 0 || b == 0 {
        return 0;
    }
    u128::from(a.unsigned_abs()) / gcd(a, b) * u128::from(b.unsigned_abs())
}

/// `v` in base `2^bits`.
fn digits(x: u64, bits: u32, out: &mut Out<'_>) -> Result<()> {
    let mut text = [0; 64];
    let (mut x, mut at) = (x, text.len());
    loop {
        at -= 1;
        text[at] = b"0123456789abcdef"[(x & ((1 << bits) - 1)) as usize];
        x >>= bits;
        if x == 0 {
            return out.put(&text[at..]);
        }
    }
}
