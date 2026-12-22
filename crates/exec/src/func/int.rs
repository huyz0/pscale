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
