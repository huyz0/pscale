//! `to_char` of numbers: a number's digits laid out by a template
//! (`NUM_processor`, `NUM_numpart_to_char`).

use super::number::{Anchor, NumberKey, NumberTemplate, Piece, Shape};
use super::ordinal;
use crate::error::{ExecError, Result, SqlState};

/// `NUMProc`: where in the template and in the number we are.
struct Layout<'a> {
    shape: Shape,
    /// The number in digits, without its sign.
    number: &'a [u8],
    at: usize,
    /// Its sign, `0` where it has none to show.
    sign: u8,
    signed: bool,
    /// How many digit places the template has, less one.
    count: i32,
    /// Whether a digit was the last thing written.
    inside: bool,
    /// The digit place we are at.
    place: i32,
    /// Places before the first digit.
    spaces: i32,
    /// The last digit after the point that `FM` keeps.
    last: Option<usize>,
    /// Whether nothing is left to decide but each digit.
    plain: bool,
    /// The place that a sign or a bracket comes after.
    end: Option<i32>,
    /// The first place that is not blank.
    first: i32,
}

impl Layout<'_> {
    fn new(shape: Shape, number: &[u8], sign: u8, spaces: i32) -> Layout<'_> {
        let mut l = Layout {
            shape,
            number,
            at: 0,
            sign,
            signed: false,
            count: 0,
            inside: false,
            place: 0,
            spaces,
            last: None,
            plain: false,
            end: None,
            first: spaces,
        };
        let s = &mut l.shape;
        s.zero_from = (s.zero_from - 1).max(0);
        if s.roman {
            *s = Shape {
                roman: true,
                fill: s.fill,
                zero_from: s.zero_from,
                zero_to: s.zero_to,
                shifted: s.shifted,
                ..Shape::default()
            };
        }
        if s.plus || s.minus {
            // `MI` and `SG` write it themselves, and `PL` a plus.
            l.signed = s.minus;
        } else {
            if sign != b'-' && s.fill {
                s.brackets = false;
            }
            l.signed = sign == b'+' && s.fill && !s.sign;
            if s.anchor == Anchor::Before && s.before == s.before_sign {
                s.anchor = Anchor::After;
            }
        }
        l.count = s.after + s.before - 1;
        if s.fill && s.point {
            l.last = l.last_relevant();
        }
        if !l.signed && spaces == 0 {
            l.count += 1;
        }
        let s = &l.shape;
        if s.brackets || (s.sign && s.anchor == Anchor::After) {
            l.end = Some(l.count + i32::from(spaces != 0) + i32::from(s.point));
        }
        if s.zero {
            l.first = spaces.min(s.zero_from);
        }
        l
    }

    /// `get_last_relevant_decnum`, but no digit that the template has a
    /// `0` for is dropped.
    fn last_relevant(&self) -> Option<usize> {
        let point = self.number.iter().position(|&b| b == b'.')?;
        let digits = &self.number[point + 1..];
        let kept = digits.iter().rposition(|&b| b != b'0');
        let last = kept.map_or(point, |i| point + 1 + i);
        if self.shape.zero_to <= self.spaces {
            return Some(last);
        }
        let zero = (self.shape.zero_to - self.spaces) as usize;
        Some(last.max(zero.min(self.number.len() - 1)))
    }

    /// The byte we are at, `0` past the end.
    fn byte(&self) -> u8 {
        self.number.get(self.at).copied().unwrap_or(0)
    }

    /// Whether `FM` drops all after the point.
    fn whole(&self) -> bool {
        self.last.is_some_and(|i| self.number.get(i) == Some(&b'.'))
    }

    /// `IS_PREDEC_SPACE`: at a zero before the point that is not written.
    fn unwritten_zero(&self) -> bool {
        !self.shape.zero && self.at == 0 && self.byte() == b'0' && self.shape.after != 0
    }

    fn write_sign(&mut self, out: &mut Vec<u8>) {
        let s = &self.shape;
        let begins = self.place >= self.spaces || (s.zero && s.zero_from == self.place);
        if self.signed || !begins || (self.unwritten_zero() && !self.whole()) {
            return;
        }
        if s.sign {
            if s.anchor != Anchor::Before {
                return;
            }
            out.push(shown(self.sign));
        } else if s.brackets {
            out.push(if self.sign == b'+' { b' ' } else { b'<' });
        } else if self.sign == b'+' {
            if !s.fill {
                out.push(b' ');
            }
        } else if self.sign == b'-' {
            out.push(b'-');
        } else {
            return;
        }
        self.signed = true;
    }

    /// `NUM_numpart_to_char`: one digit or the point; `false` where the
    /// number has no more, which ends the text.
    #[inline(always)]
    fn digit(&mut self, key: NumberKey, out: &mut Vec<u8>) -> bool {
        // Most digits come before the first of the number, or after it with
        // nothing left to decide.
        if self.place < self.first {
            self.inside = false;
            if !self.shape.fill {
                out.push(b' ');
            }
        } else if self.plain
            && self.end.is_none()
            && self.last.is_none_or(|l| self.at <= l)
            && let Some(&byte) = self.number.get(self.at)
        {
            out.push(byte);
            self.inside = byte != b'.';
            self.at += 1;
        } else {
            return self.any_digit(key, out);
        }
        self.place += 1;
        true
    }

    #[inline(never)]
    fn any_digit(&mut self, key: NumberKey, out: &mut Vec<u8>) -> bool {
        self.inside = false;
        self.write_sign(out);
        let s = &self.shape;
        if self.place < self.spaces {
            out.push(b'0');
            self.inside = true;
        } else {
            let byte = self.byte();
            if byte == b'.' {
                if !self.whole() || s.fill {
                    out.push(b'.');
                }
            } else if self.last.is_some_and(|l| self.at > l) && key != NumberKey::Zero {
                // A zero that `FM` drops.
            } else if self.unwritten_zero() {
                if !s.fill {
                    out.push(b' ');
                } else if self.whole() {
                    out.push(b'0');
                }
            } else if byte == 0 {
                return false;
            } else {
                out.push(byte);
                self.inside = true;
            }
            self.at += usize::from(byte != 0);
        }
        let end = match self.last == Some(self.at) {
            true => None,
            false => self.end,
        };
        if Some(self.place + 1) == end {
            if self.signed && s.brackets {
                out.push(if self.sign == b'+' { b' ' } else { b'>' });
            } else if s.sign && s.anchor == Anchor::After {
                out.push(shown(self.sign));
            }
        }
        self.place += 1;
        // Past the first digit, with the sign written.
        self.plain = self.inside && self.at > 0 && self.signed;
        true
    }

    /// `TH`: only of a whole number that is not negative.
    fn ordinal(&self, lower: bool, out: &mut Vec<u8>) -> Result<()> {
        if self.shape.roman || self.shape.point || self.number.first() == Some(&b'#') {
            return Ok(());
        }
        if self.sign == b'-' {
            return Ok(());
        }
        let last = self.number.last().copied().unwrap_or(0);
        if !last.is_ascii_digit() {
            let number = String::from_utf8_lossy(self.number);
            return Err(ExecError::new(
                SqlState::InvalidTextRepresentation,
                format!("\"{number}\" is not a number"),
            ));
        }
        let tens = self.number.iter().rev().nth(1).copied().unwrap_or(b'0');
        out.extend_from_slice(&ordinal(tens, last, !lower));
        Ok(())
    }

    fn roman(&self, lower: bool, out: &mut Vec<u8>) {
        let text = &self.number[self.at..];
        if !self.shape.fill {
            out.resize(out.len() + 15usize.saturating_sub(text.len()), b' ');
        }
        let from = out.len();
        out.extend_from_slice(text);
        if lower {
            out[from..].make_ascii_lowercase();
        }
    }
}

/// The sign that `S` writes.
fn shown(sign: u8) -> u8 {
    if sign == b'-' { b'-' } else { b'+' }
}

/// `NUM_processor` for output: `number` has no sign, and `spaces` places
/// of the template are before it.
pub(super) fn lay_out(
    template: &NumberTemplate,
    shape: Shape,
    number: &[u8],
    sign: u8,
    spaces: i32,
    out: &mut Vec<u8>,
) -> Result<()> {
    if shape.exponent {
        out.extend_from_slice(number);
        return Ok(());
    }
    let mut l = Layout::new(shape, number, sign, spaces);
    // A mark that is a space where it says nothing, or nothing after `FM`.
    let mark = |out: &mut Vec<u8>, l: &Layout<'_>, says: bool, b: u8| {
        if says {
            out.push(b);
        } else if !l.shape.fill {
            out.push(b' ');
        }
    };
    for piece in &template.pieces {
        let (key, lower) = match piece {
            Piece::Key(key, lower) => (*key, *lower),
            Piece::Text(c) => {
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                continue;
            }
        };
        match key {
            NumberKey::Nine | NumberKey::Zero | NumberKey::Point | NumberKey::LocalePoint => {
                if !l.shape.roman && !l.digit(key, out) {
                    return Ok(());
                }
            }
            NumberKey::Comma | NumberKey::Group => mark(out, &l, l.inside, b','),
            // The currency of the `C` locale.
            NumberKey::Symbol => out.push(b' '),
            NumberKey::Roman => l.roman(lower, out),
            NumberKey::Ordinal => l.ordinal(lower, out)?,
            NumberKey::Minus => mark(out, &l, sign == b'-', b'-'),
            NumberKey::Plus => mark(out, &l, sign == b'+', b'+'),
            // A Roman number has no sign: Postgres's text ends here.
            NumberKey::PlusMinus if sign == 0 => return Ok(()),
            NumberKey::PlusMinus => out.push(sign),
            NumberKey::Blank
            | NumberKey::Currency
            | NumberKey::Exponent
            | NumberKey::Fill
            | NumberKey::Brackets
            | NumberKey::Sign
            | NumberKey::Spelled
            | NumberKey::Shift => {}
        }
    }
    Ok(())
}
