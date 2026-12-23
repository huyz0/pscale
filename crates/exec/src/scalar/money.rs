//! `money` (`cash.c`): a number of cents, printed as the C locale has it, `$1,234.56`.

use super::numeric;
use super::ops::{division_by_zero, float_arith, int_out_of_range};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::BinaryOp;
use crate::types::{Numeric, TypeKind};

/// `cash_in`.
pub fn parse(s: &[u8]) -> Result<i64> {
    let shown = String::from_utf8_lossy;
    let out_of_range = || {
        ExecError::new(
            SqlState::NumericValueOutOfRange,
            format!("value \"{}\" is out of range for type money", shown(s)),
        )
    };
    let mut b = blanks(s);
    b = blanks(b.strip_prefix(b"$").unwrap_or(b));
    let mut negative = false;
    if let Some((first @ (b'-' | b'(' | b'+'), rest)) = b.split_first() {
        negative = *first != b'+';
        b = rest;
    }
    b = blanks(b);
    b = blanks(b.strip_prefix(b"$").unwrap_or(b));
    // The amount without its sign, and whether it is more than fits.
    let (mut cents, mut over) = (0u64, false);
    let mut push = |digit: u8| {
        over |= cents > u64::MAX / 10 - 1;
        cents = cents.wrapping_mul(10).wrapping_add(digit.into());
    };
    // How many digits there are after the point, once it is seen.
    let mut decimals = None;
    while let [c, rest @ ..] = b {
        match (c, &mut decimals) {
            (b'0'..=b'9', None) => push(c - b'0'),
            (b'0'..=b'9', Some(n)) if *n < 2 => {
                push(c - b'0');
                *n += 1;
            }
            (b'.', None) => decimals = Some(0),
            (b',', _) => {}
            _ => break,
        }
        b = rest;
    }
    (decimals.unwrap_or(0)..2).for_each(|_| push(0));
    // Digits are left only behind two of them after the point.
    cents = cents.wrapping_add(matches!(b.first(), Some(b'5'..=b'9')).into());
    // Below zero there is one more number.
    const LEAST: u64 = i64::MIN.unsigned_abs();
    if over || cents > LEAST {
        return Err(out_of_range());
    }
    for c in skip(b, |c| c.is_ascii_digit()) {
        match c {
            b'-' => negative = true,
            b')' | b'+' | b'$' => {}
            c if is_blank(*c) => {}
            _ => {
                return Err(ExecError::new(
                    SqlState::InvalidTextRepresentation,
                    format!("invalid input syntax for type money: \"{}\"", shown(s)),
                ));
            }
        }
    }
    match negative {
        true => Ok((cents as i64).wrapping_neg()),
        false => i64::try_from(cents).map_err(|_| out_of_range()),
    }
}

/// `isspace` in the C locale.
fn is_blank(c: u8) -> bool {
    matches!(c, b' ' | b'\t'..=b'\r')
}

fn blanks(b: &[u8]) -> &[u8] {
    skip(b, is_blank)
}

/// `b` without the bytes at its beginning that `is` says yes to.
fn skip(b: &[u8], is: impl Fn(u8) -> bool) -> &[u8] {
    let n = b.iter().take_while(|c| is(**c)).count();
    &b[n..]
}

/// `cash_out`.
pub fn write(cents: i64, out: &mut String) {
    // The longest is `-$92,233,720,368,547,758.08`.
    let mut text = [0u8; 28];
    let mut at = text.len() - 3;
    let whole = cents.unsigned_abs();
    let digit = |n: u32| b'0' + (n % 10) as u8;
    let (mut left, few) = (whole / 100, (whole % 100) as u32);
    text[at..].copy_from_slice(&[b'.', digit(few / 10), digit(few)]);
    // Three digits at a time, and those of the first group that there are.
    while left >= 1000 {
        let n = (left % 1000) as u32;
        left /= 1000;
        at -= 4;
        text[at..at + 4].copy_from_slice(&[b',', digit(n / 100), digit(n / 10), digit(n)]);
    }
    let mut n = left as u32;
    loop {
        at -= 1;
        text[at] = digit(n);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    at -= 1;
    text[at] = b'$';
    if cents < 0 {
        at -= 1;
        text[at] = b'-';
    }
    out.push_str(std::str::from_utf8(&text[at..]).unwrap_or_default());
}

/// `cash_words`: in English.
pub fn words(cents: i64, out: &mut String) {
    let from = out.len();
    if cents < 0 {
        out.push_str("minus ");
    }
    let whole = cents.unsigned_abs();
    let dollars = whole / 100;
    let mut unit = 1_000_000_000_000_000;
    for name in [
        " quadrillion ",
        " trillion ",
        " billion ",
        " million ",
        " thousand ",
        "",
    ] {
        let n = dollars / unit % 1000;
        if n > 0 {
            word(n as usize, out);
            out.push_str(name);
        }
        unit /= 1000;
    }
    if dollars == 0 {
        out.push_str("zero");
    }
    out.push_str(if dollars == 1 {
        " dollar and "
    } else {
        " dollars and "
    });
    word((whole % 100) as usize, out);
    out.push_str(if whole % 100 == 1 { " cent" } else { " cents" });
    if let Some(first) = out.get_mut(from..from + 1) {
        first.make_ascii_uppercase();
    }
}

/// `num_word`: a number below a thousand.
fn word(n: usize, out: &mut String) {
    const SMALL: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let (hundreds, rest) = (n / 100, n % 100);
    if hundreds > 0 {
        out.push_str(SMALL[hundreds]);
        out.push_str(" hundred");
    }
    if hundreds > 0 && rest > 0 {
        out.push_str(if rest < 20 { " and " } else { " " });
    }
    match (rest / 10, rest % 10) {
        (0, 0) if hundreds > 0 => {}
        (0 | 1, _) => out.push_str(SMALL[rest]),
        (tens, 0) => out.push_str(TENS[tens]),
        (tens, ones) => {
            out.push_str(TENS[tens]);
            out.push(' ');
            out.push_str(SMALL[ones]);
        }
    }
}

/// `22003`, as the arithmetic of `money` says it.
#[cold]
pub(crate) fn out_of_range() -> ExecError {
    ExecError::new(SqlState::NumericValueOutOfRange, "money out of range")
}

/// 2^63, one more than there is.
const LIMIT: f64 = 9_223_372_036_854_775_808.0;

/// `c * f` or `c / f`, to the nearest cent, of two the even one.
pub(crate) fn float(op: BinaryOp, c: i64, f: f64) -> Result<i64> {
    let v = float_arith(op, c as f64, f)?.round_ties_even();
    match (-LIMIT..LIMIT).contains(&v) {
        true => Ok(v as i64),
        false => Err(out_of_range()),
    }
}

/// `cash_div_int64`.
pub(crate) fn div(c: i64, n: i64) -> Result<i64> {
    match n {
        0 => Err(division_by_zero()),
        n => c.checked_div(n).ok_or_else(out_of_range),
    }
}

/// `cash_numeric`.
pub(crate) fn to_numeric(cents: i64) -> Numeric {
    Numeric {
        mantissa: cents.into(),
        scale: 2,
    }
}

/// `numeric_cash`: to the nearest cent.
pub(crate) fn of_numeric(n: Numeric) -> Result<i64> {
    let too_much = || int_out_of_range(TypeKind::Int8);
    // Without a product where the digits are many.
    let cents = match n.scale.checked_sub(2) {
        Some(scale) if !n.is_special() => Numeric { scale, ..n },
        _ => numeric::mul(n, Numeric::from_i64(100)).map_err(|_| too_much())?,
    };
    numeric::to_i64(cents, "bigint")?.ok_or_else(too_much)
}

/// `int4_cash` and `int8_cash`.
pub(crate) fn of_int(n: i64) -> Result<i64> {
    n.checked_mul(100)
        .ok_or_else(|| int_out_of_range(TypeKind::Int8))
}
