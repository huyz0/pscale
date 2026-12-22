//! `to_number`: the digits a template finds in a text (`NUM_processor`
//! and `NUM_numpart_from_char`).

use super::number::{Anchor, NumberKey, NumberTemplate, Piece, Shape};
use crate::error::{ExecError, Result};
use crate::scalar::{numeric, numeric_in};
use crate::types::Numeric;

/// The digits read so far.
struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    shape: Shape,
    /// Its digits; `None` past what a `numeric` holds.
    number: Option<i128>,
    /// A space until there is one.
    sign: u8,
    /// Whether the point was read.
    point: bool,
    before: i32,
    after: i32,
}

impl Reader<'_> {
    fn byte(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn is_digit(&self, at: usize) -> bool {
        self.text.get(at).is_some_and(u8::is_ascii_digit)
    }

    /// `pg_mblen` past what this byte begins: past it alone if it is within
    /// a character, where a digit's place can leave us.
    fn skip_char(&mut self) {
        let len = match self.byte() {
            None => 0,
            Some(..0xc0) => 1,
            Some(..0xe0) => 2,
            Some(..0xf0) => 3,
            Some(_) => 4,
        };
        self.at = (self.at + len).min(self.text.len());
    }

    /// `NUM_eat_non_data_chars`: up to `n` characters no number has.
    fn skip(&mut self, n: usize) {
        for _ in 0..n {
            match self.byte() {
                None | Some(b'0'..=b'9' | b'.' | b',' | b'+' | b'-') => return,
                Some(_) => self.skip_char(),
            }
        }
    }

    /// `NUM_numpart_from_char`: leaves the last byte it used to the caller
    /// to pass over.
    fn digit(&mut self, key: NumberKey) {
        if self.byte() == Some(b' ') {
            self.at += 1;
        }
        let Some(b) = self.byte() else { return };
        let digits = matches!(key, NumberKey::Zero | NumberKey::Nine);
        if self.sign == b' ' && digits && self.before + self.after == 0 {
            let before = self.shape.anchor == Anchor::Before && self.shape.sign;
            let bracket = b == b'<' && self.shape.brackets && !before;
            if matches!(b, b'-' | b'+') || bracket {
                self.sign = if b == b'+' { b'+' } else { b'-' };
                self.at += 1;
            }
        }
        let Some(b) = self.byte() else { return };
        let mut read = false;
        if b.is_ascii_digit() {
            if self.point && self.after == self.shape.after {
                return;
            }
            let number = self.number.and_then(|n| n.checked_mul(10));
            self.number = number.and_then(|n| n.checked_add(i128::from(b - b'0')));
            match self.point {
                true => self.after += 1,
                false => self.before += 1,
            }
            read = true;
        } else if self.shape.point && !self.point && b == b'.' {
            self.point = true;
            read = true;
        }
        // A sign after the last digit, whose place the template can only
        // guess.
        if self.sign != b' ' || self.before + self.after == 0 {
            return;
        }
        if self.shape.sign {
            let next = self.at + 1;
            if read
                && next < self.text.len()
                && !self.is_digit(next)
                && let sign @ (b'-' | b'+') = self.text[next]
            {
                self.sign = sign;
                self.at = next;
            }
        } else if !read && (self.shape.plus || self.shape.minus) && matches!(b, b'-' | b'+') {
            self.sign = b;
        }
    }

    /// A sign where the template has one, or a character in its place.
    fn sign(&mut self, takes: &[u8]) {
        match self.byte() {
            Some(b) if takes.contains(&b) => {
                self.sign = b;
                self.at += 1;
            }
            _ => self.skip(1),
        }
    }
}

/// `numeric_to_number`.
pub(crate) fn number(text: &[u8], template: &NumberTemplate) -> Result<Numeric> {
    let shape = template.shape;
    if shape.exponent || shape.roman {
        let what = if shape.exponent { "EEEE" } else { "RN" };
        return Err(ExecError::new(
            crate::error::SqlState::FeatureNotSupported,
            format!("\"{what}\" not supported for input"),
        ));
    }
    let mut r = Reader {
        text,
        at: 0,
        shape,
        number: Some(0),
        sign: b' ',
        point: false,
        before: 0,
        after: 0,
    };
    for piece in &template.pieces {
        if r.at >= text.len() {
            break;
        }
        let key = match piece {
            Piece::Key(key, _) => *key,
            Piece::Text(_) => {
                r.skip_char();
                continue;
            }
        };
        match key {
            NumberKey::Nine | NumberKey::Zero | NumberKey::Point | NumberKey::LocalePoint => {
                r.digit(key);
                r.at += 1;
            }
            NumberKey::Comma | NumberKey::Group => {
                if !shape.fill && r.byte() == Some(b',') {
                    r.at += 1;
                }
            }
            NumberKey::Symbol => r.skip(1),
            NumberKey::Ordinal if shape.point => {}
            NumberKey::Ordinal => r.skip(2),
            NumberKey::Minus => r.sign(b"-"),
            NumberKey::Plus => r.sign(b"+"),
            NumberKey::PlusMinus => r.sign(b"-+"),
            _ => {}
        }
    }
    finish(&r)
}

fn finish(r: &Reader<'_>) -> Result<Numeric> {
    if r.before + r.after == 0 {
        // What `numeric_in` makes of a sign alone.
        return numeric_in::parse(char::from(r.sign).encode_utf8(&mut [0; 4]));
    }
    let digits = r.number.ok_or_else(numeric::overflow)?;
    let v = Numeric {
        mantissa: if r.sign == b'-' { -digits } else { digits },
        scale: numeric::checked_scale(r.after)?,
    };
    // The template says how many digits there may be, though not how many
    // of them were after the point.
    let digits = i64::from(r.shape.before) + i64::from(r.shape.shifted) + i64::from(r.after);
    let v = match i32::try_from(digits) {
        Ok(digits @ ..=38) => numeric::apply_typmod(v, digits, r.after)?,
        _ => v,
    };
    if !r.shape.shift {
        return Ok(v);
    }
    // Times `power(10, -shifted)`, which has sixteen digits more than it
    // needs, but no more than a thousand after the point: it can be zero.
    let scale = r.shape.shifted.saturating_add(16).min(1000);
    let mantissa = match u32::try_from(scale - r.shape.shifted) {
        Ok(digits) => v.mantissa.checked_mul(numeric::pow10(digits)?),
        Err(_) => Some(0),
    };
    Ok(Numeric {
        mantissa: mantissa.ok_or_else(numeric::overflow)?,
        scale: numeric::checked_scale(i32::from(v.scale) + scale)?,
    })
}
