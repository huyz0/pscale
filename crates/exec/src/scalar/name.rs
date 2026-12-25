//! `name` (`name.c`), a text of at most 63 bytes, and `"char"` (`char.c`), one byte.

use crate::error::{ExecError, Result, SqlState};

/// `NAMEDATALEN - 1`.
pub(crate) const LONGEST: usize = 63;

/// How many bytes of the text `b` a `name` keeps, which are whole characters.
#[inline]
pub fn cut(b: &[u8]) -> usize {
    if b.len() <= LONGEST {
        return b.len();
    }
    let mut n = LONGEST;
    while b[n] & 0xC0 == 0x80 {
        n -= 1;
    }
    n
}

/// `charin` and `text_char`: the first byte of a text, or the one that `\ooo` names.
#[inline]
pub fn parse_char(b: &[u8]) -> u8 {
    match b {
        [b'\\', x @ b'0'..=b'7', y @ b'0'..=b'7', z @ b'0'..=b'7'] => {
            (x - b'0') << 6 | (y - b'0') << 3 | (z - b'0')
        }
        [first, ..] => *first,
        [] => 0,
    }
}

/// `charout` and `char_text`.
pub fn write_char(c: u8, out: &mut String) {
    let octal = |shift: u8| char::from(b'0' + (c >> shift & 7));
    match c {
        0 => {}
        1..=127 => out.push(c.into()),
        _ => out.extend(['\\', octal(6), octal(3), octal(0)]),
    }
}

/// `chartoi4`: the byte as a number with a sign.
pub(crate) fn char_int(c: i64) -> i32 {
    (c as i8).into()
}

/// `i4tochar`.
pub(crate) fn int_char(n: i32) -> Result<i64> {
    match i8::try_from(n) {
        Ok(n) => Ok((n as u8).into()),
        Err(_) => Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "\"char\" out of range",
        )),
    }
}
