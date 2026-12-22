//! `to_char` of each type of number: its digits as the template wants
//! them, which `number_out.rs` lays out.

use std::fmt::Write;

use super::number::{NumberTemplate, Shape};
use super::number_out::lay_out;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::dt_out::push_number;
use crate::scalar::numeric::{self, div_round};
use crate::types::Numeric;

const ROMAN: [[&str; 9]; 3] = [
    ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"],
    ["X", "XX", "XXX", "XL", "L", "LX", "LXX", "LXXX", "XC"],
    ["C", "CC", "CCC", "CD", "D", "DC", "DCC", "DCCC", "CM"],
];

/// `int_to_roman`: fifteen `#` where there is none.
fn roman(v: i64, text: &mut String) {
    if !(1..4000).contains(&v) {
        return text.push_str("###############");
    }
    for _ in 0..v / 1000 {
        text.push('M');
    }
    for (place, digits) in [100, 10, 1].into_iter().zip(ROMAN.iter().rev()) {
        let digit = (v / place % 10) as usize;
        if digit > 0 {
            text.push_str(digits[digit - 1]);
        }
    }
}

/// Lays out what `digits` holds: a number, its sign apart, whose digits
/// before the point are filled with `#` if they are more than the places.
fn finish(
    t: &NumberTemplate,
    shape: Shape,
    sign: u8,
    digits: &mut String,
    out: &mut Vec<u8>,
) -> Result<()> {
    let point = digits.bytes().position(|b| b == b'.');
    let before = point.unwrap_or(digits.len()) as i32;
    if before > shape.before {
        digits.clear();
        hashes(digits, shape);
    }
    let spaces = (shape.before - before).max(0);
    lay_out(t, shape, digits.as_bytes(), sign, spaces, out)
}

fn hashes(text: &mut String, shape: Shape) {
    let mut fill = |n: i32| text.extend(std::iter::repeat_n('#', n as usize));
    fill(shape.before);
    text.push('.');
    text.extend(std::iter::repeat_n('#', shape.after as usize));
}

/// What `EEEE` gives for a value without digits.
fn no_exponent(text: &mut String, shape: Shape) {
    text.push(' ');
    hashes(text, shape);
    text.push_str("####");
}

/// `10^places`, unless it is past what an integer holds.
fn power(places: i32, most: u32) -> Option<i64> {
    let places = u32::try_from(places).ok().filter(|&p| p <= most)?;
    10i64.checked_pow(places)
}

/// A buffer for a number's digits, used again for each.
#[derive(Debug, Default)]
pub(crate) struct Digits(String);

impl Digits {
    fn integer(
        &mut self,
        t: &NumberTemplate,
        mut shape: Shape,
        v: Option<i64>,
        name: &str,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let v = v.ok_or_else(|| {
            ExecError::new(
                SqlState::NumericValueOutOfRange,
                format!("{name} out of range"),
            )
        })?;
        shape.before = shape.before.saturating_add(shape.shifted);
        push_number(&mut self.0, v.unsigned_abs());
        if shape.after > 0 {
            self.0.push('.');
            self.0
                .extend(std::iter::repeat_n('0', shape.after as usize));
        }
        finish(t, shape, if v < 0 { b'-' } else { b'+' }, &mut self.0, out)
    }

    fn unsigned(&self, t: &NumberTemplate, out: &mut Vec<u8>) -> Result<()> {
        lay_out(t, t.shape, self.0.as_bytes(), 0, 0, out)
    }

    /// `int4_to_char`.
    pub(crate) fn int4(&mut self, t: &NumberTemplate, v: i32, out: &mut Vec<u8>) -> Result<()> {
        self.0.clear();
        if t.shape.roman {
            roman(v.into(), &mut self.0);
        } else if t.shape.exponent {
            self.exponent(v.into(), t.shape.after);
        } else {
            let v = match t.shape.shift {
                false => Some(v),
                true => power(t.shape.shifted, 9)
                    .and_then(|p| i32::try_from(p).ok())
                    .and_then(|p| v.checked_mul(p)),
            };
            return self.integer(t, t.shape, v.map(i64::from), "integer", out);
        }
        self.unsigned(t, out)
    }

    /// `int8_to_char`.
    pub(crate) fn int8(&mut self, t: &NumberTemplate, v: i64, out: &mut Vec<u8>) -> Result<()> {
        self.0.clear();
        if t.shape.roman {
            let v = i32::try_from(v).map_err(|_| {
                ExecError::new(SqlState::NumericValueOutOfRange, "integer out of range")
            })?;
            roman(v.into(), &mut self.0);
        } else if t.shape.exponent {
            self.scientific(Numeric::from_i64(v), t.shape)?;
        } else {
            let v = match t.shape.shift {
                false => Some(v),
                true => power(t.shape.shifted, 18).and_then(|p| v.checked_mul(p)),
            };
            return self.integer(t, t.shape, v, "bigint", out);
        }
        self.unsigned(t, out)
    }

    /// `%+.*e` of C, with a space for a plus.
    fn exponent(&mut self, v: f64, digits: i32) {
        let from = self.0.len();
        self.0.push(if v.is_sign_negative() { '-' } else { ' ' });
        let _ = write!(self.0, "{:.*e}", digits as usize, v.abs());
        let Some(at) = self.0[from..].rfind('e').map(|i| from + i) else {
            return;
        };
        let exp: i32 = self.0[at + 1..].parse().unwrap_or(0);
        self.0.truncate(at);
        let _ = write!(self.0, "e{exp:+03}");
    }

    /// `numeric_out_sci`, with a space for a plus: rounded half away from
    /// zero, even to ten.
    fn scientific(&mut self, v: Numeric, shape: Shape) -> Result<()> {
        if v.is_special() {
            no_exponent(&mut self.0, shape);
            return Ok(());
        }
        let after = shape.after as usize;
        let (mut digits, mut exp) = (v.mantissa.unsigned_abs(), 0);
        let mut zeros = after;
        if digits != 0 {
            let more = digits.ilog10() as usize;
            exp = more as i32 - i32::from(v.scale);
            if more > after {
                let by = numeric::pow10((more - after) as u32)?;
                digits = div_round(digits as i128, by).unsigned_abs();
                zeros = 0;
            } else {
                zeros = after - more;
            }
        } else if after > 0 {
            // The one zero is before the point.
            zeros = after;
        }
        self.0.push(if v.mantissa < 0 { '-' } else { ' ' });
        let from = self.0.len();
        let _ = write!(self.0, "{digits}");
        self.0.extend(std::iter::repeat_n('0', zeros));
        if after > 0 {
            let point = self.0.len() - after;
            debug_assert!(point > from, "a digit is before the point");
            self.0.insert(point, '.');
        }
        let _ = write!(self.0, "e{exp:+03}");
        Ok(())
    }

    /// `numeric_to_char`.
    pub(crate) fn numeric(
        &mut self,
        t: &NumberTemplate,
        v: Numeric,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        self.0.clear();
        let mut shape = t.shape;
        if shape.roman {
            let v = numeric::rescale(v, 0)?;
            let v = numeric::to_i64(v, "integer")?.and_then(|v| i32::try_from(v).ok());
            let v = v.ok_or_else(|| {
                ExecError::new(SqlState::NumericValueOutOfRange, "integer out of range")
            })?;
            roman(v.into(), &mut self.0);
            return self.unsigned(t, out);
        }
        if shape.exponent {
            self.scientific(v, shape)?;
            return self.unsigned(t, out);
        }
        let mut v = v;
        if shape.shift {
            shape.before = shape.before.saturating_add(shape.shifted);
            if !v.is_special() {
                v = shifted(v, shape.shifted)?;
            }
        }
        // `numeric_round` gives no more digits (`NUMERIC_MAX_RESULT_SCALE`).
        let after = shape.after.min(2000) as u16;
        if !v.is_special() {
            v = numeric::rescale(v, after.min(v.scale))?;
        }
        let negative = v.mantissa < 0;
        if v.is_special() {
            let _ = write!(self.0, "{v}");
        } else {
            push_decimal(&mut self.0, v);
        }
        if negative && self.0.starts_with('-') {
            self.0.remove(0);
        }
        if !v.is_special() && after > v.scale {
            if v.scale == 0 {
                self.0.push('.');
            }
            self.0
                .extend(std::iter::repeat_n('0', usize::from(after - v.scale)));
        }
        finish(
            t,
            shape,
            if negative { b'-' } else { b'+' },
            &mut self.0,
            out,
        )
    }

    /// `float8_to_char`.
    pub(crate) fn float8(&mut self, t: &NumberTemplate, v: f64, out: &mut Vec<u8>) -> Result<()> {
        let v = match t.shape.shift && !t.shape.roman {
            true => v * 10f64.powf(t.shape.shifted.into()),
            false => v,
        };
        // `DBL_DIG`.
        self.float(t, v, 15, out)
    }

    /// `float4_to_char`.
    pub(crate) fn float4(&mut self, t: &NumberTemplate, v: f32, out: &mut Vec<u8>) -> Result<()> {
        let v = match t.shape.shift && !t.shape.roman {
            true => v * 10f64.powf(t.shape.shifted.into()) as f32,
            false => v,
        };
        // `FLT_DIG`.
        self.float(t, v.into(), 6, out)
    }

    /// A number of at most `precise` digits, unless all of them are before
    /// the point.
    fn float(&mut self, t: &NumberTemplate, v: f64, precise: i32, out: &mut Vec<u8>) -> Result<()> {
        self.0.clear();
        let mut shape = t.shape;
        if shape.roman {
            // Past an `int` there is no Roman number either.
            roman(v.round_ties_even() as i64, &mut self.0);
            return self.unsigned(t, out);
        }
        if shape.exponent {
            match v.is_finite() {
                true => self.exponent(v, shape.after),
                false => no_exponent(&mut self.0, shape),
            }
            return self.unsigned(t, out);
        }
        if shape.shift {
            shape.before = shape.before.saturating_add(shape.shifted);
        }
        let negative = v.is_sign_negative() && !v.is_nan();
        let v = v.abs();
        if !v.is_finite() {
            let text = if v.is_nan() { "NaN" } else { "Infinity" };
            shape.after = shape.after.min((precise - text.len() as i32).max(0));
            self.0.push_str(text);
        } else {
            let whole = v.round_ties_even();
            let before = match whole < 1e15 {
                true => (whole as u64).checked_ilog10().unwrap_or(0) as i32 + 1,
                false => precise,
            };
            shape.after = shape.after.min((precise - before).max(0));
            let _ = write!(self.0, "{:.*}", shape.after as usize, v);
        }
        finish(
            t,
            shape,
            if negative { b'-' } else { b'+' },
            &mut self.0,
            out,
        )
    }
}

/// The digits of `v` without its sign, one before the point at least.
fn push_decimal(text: &mut String, v: Numeric) {
    let digits = v.mantissa.unsigned_abs();
    let scale = usize::from(v.scale);
    match (u64::try_from(digits), 10u64.checked_pow(v.scale.into())) {
        (Ok(digits), Some(one)) => {
            push_number(text, digits / one);
            if scale == 0 {
                return;
            }
            text.push('.');
            let mut rest = digits % one;
            let mut after = [b'0'; 20];
            for b in after[..scale].iter_mut().rev() {
                *b = b'0' + (rest % 10) as u8;
                rest /= 10;
            }
            text.push_str(std::str::from_utf8(&after[..scale]).unwrap_or_default());
        }
        _ => {
            let mantissa = v.mantissa.abs();
            let _ = write!(text, "{}", Numeric { mantissa, ..v });
        }
    }
}

/// `v` times `10^places`.
fn shifted(v: Numeric, places: i32) -> Result<Numeric> {
    let places = places as u32;
    let scale = u32::from(v.scale);
    if v.mantissa == 0 {
        return Ok(Numeric { scale: 0, ..v });
    }
    if places <= scale {
        return Ok(Numeric {
            scale: (scale - places) as u16,
            ..v
        });
    }
    let by = numeric::pow10(places - scale)?;
    let mantissa = v.mantissa.checked_mul(by).ok_or_else(numeric::overflow)?;
    Ok(Numeric { mantissa, scale: 0 })
}
